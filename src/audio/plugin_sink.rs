//! Direct OBS plugin sink: a pure 48 kHz stereo f32 pump.
//!
//! No COM/WASAPI or device enumeration runs here. A dedicated named thread
//! (`obsmm-plugin-sink`) wakes only while a voice is streaming or the mixer
//! ring still holds tail audio, then ticks on a 100 Hz absolute schedule
//! (10 ms = 480 frames = 960 interleaved samples per packet). Each tick pops
//! exactly one packet from the shared ring (zero-padding short reads), hands it
//! to [`LinkHandle::offer_audio`] and never blocks on pipe I/O: when the link
//! is disconnected or out of credits the packet is simply dropped.
//!
//! While idle (no streaming voice and an empty ring) the pump sends nothing and
//! blocks on a condition variable until the mixer signals a voice or audio.
//! The schedule uses a high-resolution waitable timer (`CreateWaitableTimerExW`
//! with `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`), falling back to a scoped
//! 1 ms timer resolution only if that timer cannot be created. A stall longer
//! than [`MAX_PUMP_LAG`] resyncs the grid instead of bursting to catch up.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
};

use crate::plugin::{LinkHandle, AUDIO_SAMPLES};

use super::ring::Ring;
use super::sink::TimerResolution;
use super::CHANNELS;

/// Device name reported when the plugin pump starts, independent of whether a
/// plugin client is connected.
pub(crate) const DEVICE_NAME: &str = "OBS source plugin (direct)";

/// Frames per 10 ms packet (480) and samples per interleaved stereo packet (960).
pub(crate) const PUMP_FRAMES: usize = AUDIO_SAMPLES / CHANNELS;
pub(crate) const PUMP_SAMPLES: usize = AUDIO_SAMPLES;
pub(crate) const PUMP_PERIOD: Duration = Duration::from_millis(10);
/// If the pump wakes this far past its deadline, the schedule resyncs to now
/// instead of emitting a burst of catch-up packets.
pub(crate) const MAX_PUMP_LAG: Duration = Duration::from_millis(20);

// Packet geometry must match the protocol's 48 kHz / 480-frame / 960-sample layout.
const _: () = assert!(PUMP_FRAMES == 480);
const _: () = assert!(PUMP_SAMPLES == 960);
const _: () = assert!(crate::plugin::SAMPLE_RATE == super::SAMPLE_RATE);

/// Wake/idle coordination shared by the mixer thread and the plugin pump.
pub(crate) struct PumpWake {
    state: Mutex<WakeState>,
    ready: Condvar,
}

struct WakeState {
    streaming: bool,
    stopped: bool,
}

impl PumpWake {
    fn new() -> Self {
        Self {
            state: Mutex::new(WakeState {
                streaming: false,
                stopped: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WakeState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Updates whether the mixer has an active voice on the plugin route.
    /// Wakes the pump when playback starts (and on any change, so an idle pump
    /// re-checks its condition promptly).
    pub(crate) fn set_streaming(&self, streaming: bool) {
        let mut state = self.lock();
        if state.streaming == streaming {
            return;
        }
        state.streaming = streaming;
        self.ready.notify_all();
    }

    /// Wakes an idle pump after the mixer pushed audio into the ring. Locks the
    /// wake mutex so a push racing with the pump's condition check cannot be
    /// missed before it waits.
    pub(crate) fn notify_data(&self) {
        let _state = self.lock();
        self.ready.notify_all();
    }

    pub(crate) fn stop(&self) {
        let mut state = self.lock();
        state.stopped = true;
        self.ready.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    /// True when the pump should tick: a streaming voice exists (even while
    /// paused or temporarily starved) or tail audio remains in the ring.
    fn should_run(&self, ring: &Ring) -> bool {
        let state = self.lock();
        state.streaming || !ring.is_empty()
    }

    /// Blocks until stopped, streaming becomes true, or audio is queued.
    /// Returns `false` when stopped.
    fn wait_idle(&self, ring: &Ring) -> bool {
        let mut state = self.lock();
        loop {
            if state.stopped {
                return false;
            }
            if state.streaming || !ring.is_empty() {
                return true;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

/// One pure pump tick: clear the packet, move up to 480 frames from `ring`
/// (zero-padding a short read at a boundary), then hand the full 960-sample
/// packet to `offer`. The ring advances whether or not the packet is accepted
/// (a disconnected link or zero credits is a drop, never a stall or error).
pub(crate) fn emit_packet(
    ring: &Ring,
    offer: &mut dyn FnMut(&[f32; AUDIO_SAMPLES]) -> bool,
) -> (usize, bool) {
    let mut packet = [0.0f32; AUDIO_SAMPLES];
    let frames = ring.pop_slice(&mut packet);
    let accepted = offer(&packet);
    (frames, accepted)
}

/// The absolute deadline for the next tick. A deadline more than
/// [`MAX_PUMP_LAG`] in the past resyncs to `now` (no burst catch-up).
pub(crate) fn due_deadline(previous: Instant, now: Instant) -> Instant {
    if now > previous + MAX_PUMP_LAG {
        now
    } else {
        previous
    }
}

/// The next absolute-grid deadline after a tick. Missed grid slots are skipped
/// (never burst) so the next packet is always in the future; if the clock moved
/// so far that the grid cannot be recovered cheaply, restart one period from
/// `now`.
pub(crate) fn after_tick(deadline: Instant, now: Instant) -> Instant {
    let mut next = deadline + PUMP_PERIOD;
    if next <= now {
        let period = PUMP_PERIOD.as_nanos();
        let steps = now.duration_since(next).as_nanos() / period + 1;
        let steps = steps.min(u32::MAX as u128) as u32;
        next = PUMP_PERIOD
            .checked_mul(steps)
            .and_then(|extra| next.checked_add(extra))
            .unwrap_or_else(|| now + PUMP_PERIOD);
    }
    next
}

struct WaitableTimer(HANDLE);

impl WaitableTimer {
    fn high_resolution() -> Option<Self> {
        unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
            .map(Self)
        }
    }

    /// Waits at least `duration` on the high-resolution timer, falling back to
    /// a plain sleep if the timer cannot be armed or waited on (never busy-spins).
    fn wait(&self, duration: Duration) {
        let ticks = duration
            .as_nanos()
            .saturating_add(99)
            .checked_div(100)
            .unwrap_or(0)
            .clamp(1, i64::MAX as u128) as i64;
        // Negative due time = relative interval in 100 ns units.
        let due = -ticks;
        let waited = unsafe {
            SetWaitableTimer(self.0, &due, 0, None, None, false).is_ok()
                && WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0
        };
        if !waited {
            thread::sleep(duration);
        }
    }
}

impl Drop for WaitableTimer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// One running plugin pump thread (raises priority, blocks while idle, joined
/// by [`Self::shutdown`]).
pub(crate) struct PluginSink {
    wake: Arc<PumpWake>,
    join: Option<JoinHandle<()>>,
}

impl PluginSink {
    /// Spawns the `obsmm-plugin-sink` thread. The caller emits `DeviceStarted`
    /// once this succeeds; only thread creation itself can fail here.
    pub(crate) fn spawn(ring: Arc<Ring>, link: LinkHandle) -> Result<Self, String> {
        let wake = Arc::new(PumpWake::new());
        let thread_wake = Arc::clone(&wake);
        let join = thread::Builder::new()
            .name("obsmm-plugin-sink".into())
            .spawn(move || {
                super::raise_thread_priority();
                pump_loop(&ring, &link, &thread_wake);
            })
            .map_err(|e| format!("Could not start the OBS plugin audio sink thread: {e}"))?;
        Ok(Self {
            wake,
            join: Some(join),
        })
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.join.as_ref().is_some_and(|join| !join.is_finished())
    }

    /// Tells the pump whether a voice is streaming (or tail audio is pending).
    pub(crate) fn set_streaming(&self, streaming: bool) {
        self.wake.set_streaming(streaming);
    }

    /// Wakes an idle pump when the mixer pushes audio into the ring.
    pub(crate) fn notify_data(&self) {
        self.wake.notify_data();
    }

    /// Wakes the pump if idle, asks it to stop and joins it.
    pub(crate) fn shutdown(&mut self) {
        self.wake.stop();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn pump_loop(ring: &Ring, link: &LinkHandle, wake: &PumpWake) {
    let timer = WaitableTimer::high_resolution();
    // Only fall back to a scoped 1 ms timer resolution when the high-resolution
    // timer is unavailable (Sleep then paces the same absolute grid).
    let _fallback = if timer.is_none() {
        Some(TimerResolution::raise())
    } else {
        None
    };

    let mut next_deadline: Option<Instant> = None;
    loop {
        if wake.is_stopped() {
            break;
        }
        if !wake.should_run(ring) {
            if !wake.wait_idle(ring) {
                break;
            }
            next_deadline = Some(Instant::now());
            continue;
        }

        let now = Instant::now();
        let deadline = match next_deadline {
            Some(previous) => due_deadline(previous, now),
            None => now,
        };
        next_deadline = Some(deadline);
        if deadline > now {
            let wait = deadline - now;
            match &timer {
                Some(timer) => timer.wait(wait),
                None => thread::sleep(wait),
            }
            // Re-check stop and the idle condition before emitting.
            continue;
        }

        // If the stream ended and the tail drained while we waited, idle
        // without emitting an extra all-silence packet.
        if !wake.should_run(ring) {
            next_deadline = None;
            continue;
        }
        let _ = emit_packet(ring, &mut |packet| link.offer_audio(packet));
        next_deadline = Some(after_tick(deadline, Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_ramp(ring: &Ring, frames: usize, start: usize) {
        let mut samples = Vec::with_capacity(frames * CHANNELS);
        for frame in start..start + frames {
            let value = frame as f32;
            samples.push(value);
            samples.push(-value);
        }
        ring.push(&samples);
    }

    fn packet_frames(packet: &[f32; AUDIO_SAMPLES]) -> Vec<(f32, f32)> {
        (0..PUMP_FRAMES)
            .map(|frame| (packet[frame * CHANNELS], packet[frame * CHANNELS + 1]))
            .collect()
    }

    #[test]
    fn packet_constants_match_the_protocol_geometry() {
        assert_eq!(PUMP_FRAMES, 480);
        assert_eq!(PUMP_SAMPLES, 960);
        assert_eq!(PUMP_PERIOD, Duration::from_millis(10));
        assert_eq!(MAX_PUMP_LAG, Duration::from_millis(20));
    }

    #[test]
    fn emit_packet_pops_480_frames_and_zero_pads_short_reads() {
        let ring = Ring::new(7200);
        push_ramp(&ring, 600, 0);

        let mut offered: Vec<[f32; AUDIO_SAMPLES]> = Vec::new();
        let (frames, accepted) = emit_packet(&ring, &mut |packet| {
            offered.push(*packet);
            true
        });

        assert_eq!(frames, 480);
        assert!(accepted);
        let first = packet_frames(&offered[0]);
        assert_eq!(first[0], (0.0, 0.0));
        assert_eq!(first[479], (479.0, -479.0));

        // 120 frames remain: zero-padded to a full 480-frame packet.
        let (frames, accepted) = emit_packet(&ring, &mut |packet| {
            offered.push(*packet);
            true
        });
        assert_eq!(frames, 120);
        assert!(accepted);
        let second = packet_frames(&offered[1]);
        assert_eq!(second[0], (480.0, -480.0));
        assert_eq!(second[119], (599.0, -599.0));
        assert!(second[120..]
            .iter()
            .all(|(left, right)| *left == 0.0 && *right == 0.0));
        assert!(ring.is_empty());

        // Empty ring: a full all-silence packet is still one tick's worth.
        let (frames, accepted) = emit_packet(&ring, &mut |packet| {
            offered.push(*packet);
            true
        });
        assert_eq!(frames, 0);
        assert!(accepted);
        assert!(offered[2].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn dropped_packets_still_pop_their_frames_and_never_stall_the_pump() {
        let ring = Ring::new(7200);
        push_ramp(&ring, 960, 0);

        let mut seen = 0usize;
        let (frames, accepted) = emit_packet(&ring, &mut |packet| {
            assert_eq!(packet[0], 0.0);
            assert_eq!(seen, 0);
            seen += 1;
            false
        });
        assert_eq!((frames, accepted), (480, false));

        let (frames, accepted) = emit_packet(&ring, &mut |packet| {
            assert_eq!(packet[0], 480.0);
            assert_eq!(seen, 1);
            seen += 1;
            true
        });
        assert_eq!((frames, accepted), (480, true));

        let (frames, accepted) = emit_packet(&ring, &mut |packet| {
            assert!(packet.iter().all(|sample| *sample == 0.0));
            assert_eq!(seen, 2);
            seen += 1;
            false
        });
        assert_eq!((frames, accepted), (0, false));
        assert_eq!(seen, 3, "every tick called offer exactly once");
        assert!(ring.is_empty());
    }

    #[test]
    fn schedule_stays_absolute_and_resyncs_only_after_max_lag() {
        let start = Instant::now();
        // On-time / slightly late ticks stay on the original absolute grid.
        assert_eq!(due_deadline(start, start), start);
        assert_eq!(
            due_deadline(start, start + Duration::from_millis(15)),
            start
        );
        assert_eq!(
            after_tick(start, start),
            start + PUMP_PERIOD,
            "on-time tick keeps the absolute 10 ms grid"
        );
        assert_eq!(
            after_tick(start, start + Duration::from_millis(3)),
            start + PUMP_PERIOD,
            "slightly late tick still targets the same grid slot"
        );

        // A tick that wakes past the next slot skips the missed slot instead of
        // bursting another packet immediately.
        let late_tick = start + Duration::from_millis(15);
        assert_eq!(
            after_tick(start, late_tick),
            start + 2 * PUMP_PERIOD,
            "missed grid slot is skipped, next deadline is in the future"
        );
        assert!(after_tick(start, late_tick) > late_tick);

        // More than MAX_PUMP_LAG late: resync to now, then continue from there
        // (one tick for the missed period, not a burst of catch-up ticks).
        let late = start + Duration::from_millis(25);
        let resynced = due_deadline(start, late);
        assert_eq!(resynced, late);
        assert_eq!(after_tick(resynced, late), late + PUMP_PERIOD);
    }

    #[test]
    fn idle_condition_requires_streaming_or_queued_audio() {
        let ring = Ring::new(7200);
        let wake = PumpWake::new();
        assert!(!wake.should_run(&ring), "idle: no voice and empty ring");
        wake.set_streaming(true);
        assert!(
            wake.should_run(&ring),
            "active voice keeps the pump ticking"
        );
        wake.set_streaming(false);
        assert!(!wake.should_run(&ring));

        ring.push(&[0.1, 0.2]);
        assert!(wake.should_run(&ring), "tail audio keeps the pump running");
        ring.clear();
        assert!(!wake.should_run(&ring));
    }

    #[test]
    fn idle_wait_blocks_until_streaming_data_or_stop() {
        let wake = Arc::new(PumpWake::new());
        let ring = Arc::new(Ring::new(7200));

        // Streaming wake.
        let thread_wake = Arc::clone(&wake);
        let thread_ring = Arc::clone(&ring);
        let (tx, rx) = crossbeam_channel::bounded(1);
        let join = thread::spawn(move || {
            let running = thread_wake.wait_idle(&thread_ring);
            let _ = tx.send(running);
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(40)).is_err(),
            "idle wait must block without spinning or returning early"
        );
        wake.set_streaming(true);
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap());
        join.join().unwrap();
        wake.set_streaming(false);

        // Data wake (even though streaming is false: tail drain).
        ring.clear();
        let thread_wake = Arc::clone(&wake);
        let thread_ring = Arc::clone(&ring);
        let (tx, rx) = crossbeam_channel::bounded(1);
        let join = thread::spawn(move || {
            let running = thread_wake.wait_idle(&thread_ring);
            let _ = tx.send(running);
        });
        thread::sleep(Duration::from_millis(10));
        ring.push(&[0.25, -0.25]);
        wake.notify_data();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap());
        join.join().unwrap();

        // Stop wakes an idle wait with `false`.
        ring.clear();
        let thread_wake = Arc::clone(&wake);
        let thread_ring = Arc::clone(&ring);
        let (tx, rx) = crossbeam_channel::bounded(1);
        let join = thread::spawn(move || {
            let running = thread_wake.wait_idle(&thread_ring);
            let _ = tx.send(running);
        });
        thread::sleep(Duration::from_millis(10));
        wake.stop();
        assert!(!rx.recv_timeout(Duration::from_secs(1)).unwrap());
        join.join().unwrap();
    }
}
