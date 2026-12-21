//! Mixer: turns the single streamed voice into 5 ms chunks of 48 kHz stereo
//! `f32`, applies fades and volume, and pushes them into the render ring.
//!
//! Two layers:
//! * [`MixerCore`] is the pure state machine (voice, fade envelopes, volume
//!   ramp, pause gate, `frames_played`, `TrackEnded` emission). It renders into
//!   a caller-provided slice, so every rule is testable without a device.
//! * [`run`] is the mixer thread: it owns the [`MixerCore`], the ring, and the
//!   supervision of the WASAPI render thread. It parks on the command channel
//!   while idle and paces 5 ms chunks while a voice is active.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{select, Receiver, Sender, TryRecvError};

use super::ring::Ring;
use super::wasapi::{self, RenderMsg};
use super::{AudioCommand, AudioEvent, StreamMsg, CHANNELS, SAMPLE_RATE};

/// Mixer render quantum: 5 ms at 48 kHz.
pub(crate) const MIX_CHUNK_FRAMES: usize = 240;
const MIX_CHUNK: Duration = Duration::from_millis(5);
/// Ring capacity between mixer and render thread: 0.15 s.
const RING_FRAMES: usize = (SAMPLE_RATE as usize * 150) / 1000; // 7200 frames = 14400 samples
/// Fade-in on every new voice (6 ms) and fade-out for natural ends and Stop (10 ms).
const FADE_IN_FRAMES: u64 = 288;
const FADE_OUT_FRAMES: u32 = 480;
/// Stream messages inspected while looking for the next whole frame, to bound
/// the work done for a pathological stream of empty chunks.
const MAX_PULLS_PER_FRAME: usize = 16;
/// If wall-clock pacing falls this far behind, the schedule is resynced instead
/// of bursting to catch up.
const MAX_LAG: Duration = Duration::from_millis(60);

// ---------------------------------------------------------------------------
// MixerCore: pure mixer state
// ---------------------------------------------------------------------------

/// One streamed voice: a bounded channel of decoder chunks consumed at device
/// pace, with its own progress counter and fade state.
struct Voice {
    rx: Receiver<StreamMsg>,
    /// Prefetched next message, so `End` is known while the final chunk plays
    /// and the natural fade-out can be applied to that chunk.
    next: Option<StreamMsg>,
    /// Current chunk (interleaved stereo f32). Adopted from the decoder; never
    /// copied.
    chunk: Vec<f32>,
    /// Sample index of the next whole frame in `chunk` (always even).
    pos: usize,
    /// The stream said `End` (or its sender vanished); no more chunks follow.
    ended: bool,
    /// Frames consumed since `Play`; drives the fade-in and `frames_played`.
    frames: u64,
    /// Remaining frames of a Stop fade-out; `None` when not stopping.
    stop_fade: Option<u32>,
}

impl Voice {
    fn new(rx: Receiver<StreamMsg>) -> Self {
        Self {
            rx,
            next: None,
            chunk: Vec::new(),
            pos: 0,
            ended: false,
            frames: 0,
            stop_fade: None,
        }
    }

    /// Moves the next available stream message into `next`.
    fn prefetch(&mut self) {
        if self.next.is_some() || self.ended {
            return;
        }
        match self.rx.try_recv() {
            Ok(msg) => self.next = Some(msg),
            Err(TryRecvError::Empty) => {}
            // The decoder thread dropped its sender without an explicit End:
            // treat it as the end of the stream.
            Err(TryRecvError::Disconnected) => self.ended = true,
        }
    }

    /// Next whole stereo frame, pulling chunks from the channel as needed.
    /// `None` means underrun (channel empty) or end of stream (`self.ended`).
    fn pull_frame(&mut self) -> Option<(f32, f32)> {
        for _ in 0..MAX_PULLS_PER_FRAME {
            if self.pos + CHANNELS <= self.chunk.len() {
                let left = self.chunk[self.pos];
                let right = self.chunk[self.pos + 1];
                self.pos += CHANNELS;
                return Some((left, right));
            }
            // Current chunk exhausted (a truncated trailing sample is dropped).
            self.chunk.clear();
            self.pos = 0;
            if self.ended {
                return None;
            }
            self.prefetch();
            match self.next.take() {
                None => return None, // underrun, or ended via a dropped sender
                Some(StreamMsg::End) => {
                    self.ended = true;
                    return None;
                }
                Some(StreamMsg::Chunk { samples }) => {
                    self.chunk = samples;
                    // Peek one message ahead: if the End is already queued behind
                    // this chunk, the stream is final and the tail fades out.
                    self.prefetch();
                    if matches!(self.next, Some(StreamMsg::End)) {
                        self.next = None;
                        self.ended = true;
                    }
                }
            }
        }
        None
    }

    /// Whole frames still waiting in the current chunk after the consumed ones.
    fn remaining_in_chunk(&self) -> u32 {
        (self.chunk.len().saturating_sub(self.pos) / CHANNELS) as u32
    }

    fn exhausted(&self) -> bool {
        self.ended && self.pos + CHANNELS > self.chunk.len()
    }
}

/// Pure mixer state machine. `render` writes one chunk of interleaved stereo
/// samples and never touches a device, so tests drive it directly.
pub(crate) struct MixerCore {
    voice: Option<Voice>,
    paused: bool,
    gain_target: f32,
    gain_current: f32,
    frames_played: Arc<AtomicU64>,
    events: Sender<AudioEvent>,
}

impl MixerCore {
    pub(crate) fn new(frames_played: Arc<AtomicU64>, events: Sender<AudioEvent>) -> Self {
        Self {
            voice: None,
            paused: false,
            gain_target: 1.0,
            gain_current: 1.0,
            frames_played,
            events,
        }
    }

    /// Starts (or replaces) the voice. The old voice, if any, is dropped without
    /// emitting `TrackEnded`. Returns `true` when an active voice was replaced.
    pub(crate) fn play(&mut self, rx: Receiver<StreamMsg>) -> bool {
        let replaced = self.voice.is_some();
        self.voice = Some(Voice::new(rx));
        self.frames_played.store(0, Ordering::Relaxed);
        self.gain_current = self.gain_target;
        replaced
    }

    /// Fades the voice out briefly, then finishes it (emitting `TrackEnded`
    /// once). While paused the voice is silent, so it is dropped at once.
    /// Calling `stop` with no voice does nothing and emits nothing.
    pub(crate) fn stop(&mut self) {
        if self.voice.is_none() {
            self.paused = false;
            return;
        }
        if self.paused {
            self.end_voice_now();
            return;
        }
        if let Some(voice) = self.voice.as_mut() {
            if voice.stop_fade.is_none() {
                voice.stop_fade = Some(FADE_OUT_FRAMES);
            }
        }
    }

    /// Immediately drops the voice, emitting `TrackEnded` once if one was active.
    /// Used for device failure and Stop-while-paused.
    pub(crate) fn end_voice_now(&mut self) {
        if let Some(voice) = self.voice.take() {
            self.frames_played.store(voice.frames, Ordering::Relaxed);
            let _ = self.events.send(AudioEvent::TrackEnded);
        }
        self.paused = false;
    }

    /// Drops the voice silently (no `TrackEnded`). Used when the device is
    /// switched while playing: the core asked for it and stays idle.
    pub(crate) fn drop_voice(&mut self) {
        self.voice = None;
        self.paused = false;
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        if volume.is_finite() {
            self.gain_target = volume.clamp(0.0, 1.0);
        }
    }

    pub(crate) fn has_voice(&self) -> bool {
        self.voice.is_some()
    }

    /// Renders one chunk of interleaved stereo samples into `out` (len must be
    /// a multiple of `CHANNELS`): silence while idle or paused (the voice is
    /// not consumed while paused), otherwise the scaled voice with fade
    /// envelopes and a one-chunk volume ramp. Emits `TrackEnded` exactly once
    /// when the voice finishes (stream end drained, Stop fade done).
    pub(crate) fn render(&mut self, out: &mut [f32]) {
        let frames = out.len() / CHANNELS;
        let whole = frames * CHANNELS;
        out[..whole].fill(0.0);

        let Some(mut voice) = self.voice.take() else {
            self.gain_current = self.gain_target;
            return;
        };
        if self.paused {
            // Silence, no consumption, no progress.
            self.gain_current = self.gain_target;
            self.voice = Some(voice);
            return;
        }

        let start_gain = self.gain_current;
        let target_gain = self.gain_target;
        let inv_frames = if frames > 0 { 1.0 / frames as f32 } else { 1.0 };

        let mut produced = 0usize;
        let mut finished = false;

        for i in 0..frames {
            // A Stop fade that ran out at the end of the previous frame.
            if voice.stop_fade == Some(0) {
                finished = true;
                break;
            }
            let Some((left, right)) = voice.pull_frame() else {
                // Underrun (not ended) or stream end with no frames left.
                if voice.exhausted() || voice.ended {
                    finished = true;
                }
                break;
            };

            let mut envelope = 1.0f32;
            if voice.frames < FADE_IN_FRAMES {
                envelope *= voice.frames as f32 / FADE_IN_FRAMES as f32;
            }
            if let Some(remaining) = voice.stop_fade {
                envelope *= remaining as f32 / FADE_OUT_FRAMES as f32;
                voice.stop_fade = Some(remaining - 1);
            } else if voice.ended {
                // Natural end: fade the final FADE_OUT_FRAMES of the last chunk
                // so the stream reaches zero without a click.
                let including_current = voice.remaining_in_chunk() + 1;
                if including_current <= FADE_OUT_FRAMES {
                    envelope *= including_current as f32 / FADE_OUT_FRAMES as f32;
                }
            }

            let gain = (start_gain + (target_gain - start_gain) * ((i + 1) as f32 * inv_frames))
                * envelope;
            out[i * CHANNELS] = clip_sample(left * gain);
            out[i * CHANNELS + 1] = clip_sample(right * gain);
            voice.frames += 1;
            produced += 1;
        }

        if voice.stop_fade == Some(0) {
            finished = true;
        }
        if voice.exhausted() || (voice.ended && produced == 0 && frames > 0) {
            finished = true;
        }
        // A Stop fade that cannot advance (starved stream) must not hold the
        // voice forever: finish it now.
        if voice.stop_fade.is_some() && produced == 0 && !self.paused {
            finished = true;
        }

        // The volume ramp completes within one 5 ms chunk.
        self.gain_current = target_gain;
        self.frames_played.store(voice.frames, Ordering::Relaxed);

        if finished {
            let _ = self.events.send(AudioEvent::TrackEnded);
            self.paused = false;
            // `voice` is dropped here, closing the decoder channel.
        } else {
            self.voice = Some(voice);
        }
    }
}

/// Finite signal limited to the canonical range; a non-finite sample (which
/// would poison the device conversion) becomes silence.
fn clip_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Mixer thread: commands, device supervision, pacing
// ---------------------------------------------------------------------------

struct Device {
    generation: u64,
    id: Option<String>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Device {
    fn is_alive(&self) -> bool {
        self.join.as_ref().is_some_and(|join| !join.is_finished())
    }

    /// Asks the render thread to stop and reaps it. The render loop notices the
    /// flag within one device wait slice.
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct MixerThread {
    core: MixerCore,
    ring: Arc<Ring>,
    dev_tx: Sender<RenderMsg>,
    dev_rx: Receiver<RenderMsg>,
    events: Sender<AudioEvent>,
    device: Option<Device>,
    /// The endpoint the core asked for; `None` = Windows default. Retried on Play.
    desired: Option<String>,
    next_generation: u64,
}

enum Wake {
    Cmd(Result<AudioCommand, crossbeam_channel::RecvError>),
    Dev(Result<RenderMsg, crossbeam_channel::RecvError>),
    Timeout,
}

impl MixerThread {
    fn new(
        core: MixerCore,
        events: Sender<AudioEvent>,
        dev_tx: Sender<RenderMsg>,
        dev_rx: Receiver<RenderMsg>,
    ) -> Self {
        let ring = Arc::new(Ring::new(RING_FRAMES));
        let mut mixer = Self {
            core,
            ring,
            dev_tx,
            dev_rx,
            events,
            device: None,
            desired: None,
            next_generation: 0,
        };
        // Open the Windows default output right away so the core learns the
        // device name before anything plays.
        mixer.start_device(None);
        mixer
    }

    fn start_device(&mut self, id: Option<String>) {
        self.next_generation += 1;
        let generation = self.next_generation;
        let stop = Arc::new(AtomicBool::new(false));
        match wasapi::spawn_render(
            id.clone(),
            Arc::clone(&self.ring),
            self.dev_tx.clone(),
            Arc::clone(&stop),
            generation,
        ) {
            Ok(join) => {
                self.device = Some(Device {
                    generation,
                    id,
                    stop,
                    join: Some(join),
                });
            }
            Err(message) => {
                // No thread will report this, so report it here. A voice that
                // was waiting on this open is ended with TrackEnded like any
                // other device failure.
                self.ring.clear();
                let _ = self.events.send(AudioEvent::DeviceError { message });
                if self.core.has_voice() {
                    self.core.end_voice_now();
                }
            }
        }
    }

    fn stop_device(&mut self) {
        if let Some(mut device) = self.device.take() {
            device.shutdown();
        }
    }

    /// Re-opens the desired endpoint if the render thread is gone (failed or
    /// never started). Called on Play so a dead device is retried.
    fn ensure_device(&mut self) {
        let alive = self.device.as_ref().is_some_and(Device::is_alive);
        if alive {
            return;
        }
        if let Some(mut dead) = self.device.take() {
            dead.shutdown();
        }
        self.ring.clear();
        let id = self.desired.clone();
        self.start_device(id);
    }

    /// Handles one message from a render thread. Only messages from the current
    /// device generation count; anything older is a thread we already replaced.
    fn handle_render_msg(&mut self, msg: RenderMsg) {
        let current = self.device.as_ref().map(|device| device.generation);
        match msg {
            RenderMsg::Started { name, generation } => {
                if current == Some(generation) {
                    let _ = self.events.send(AudioEvent::DeviceStarted { name });
                }
            }
            RenderMsg::Failed {
                message,
                generation,
            } => {
                if current == Some(generation) {
                    if let Some(mut device) = self.device.take() {
                        device.shutdown();
                    }
                    self.ring.clear();
                    let _ = self.events.send(AudioEvent::DeviceError { message });
                    // A voice that was playing on the lost endpoint ends now
                    // (exactly one TrackEnded, after the DeviceError).
                    if self.core.has_voice() {
                        self.core.end_voice_now();
                    }
                }
            }
        }
    }

    fn drain_render_msgs(&mut self) {
        while let Ok(msg) = self.dev_rx.try_recv() {
            self.handle_render_msg(msg);
        }
    }

    /// Applies one command. Returns `false` on `Shutdown`.
    fn handle_command(&mut self, cmd: AudioCommand) -> bool {
        match cmd {
            AudioCommand::Play { rx } => {
                self.drain_render_msgs();
                let replaced = self.core.play(rx);
                if replaced {
                    // Drop the replaced voice's queued tail so the new stream
                    // starts at once (after a natural end the ring is left
                    // alone, so the previous track's last frames play out).
                    self.ring.clear();
                }
                // Retry a failed / never-opened device.
                self.ensure_device();
            }
            AudioCommand::Stop => {
                self.core.stop();
            }
            AudioCommand::SetPaused(paused) => {
                self.core.set_paused(paused);
                if paused {
                    // Silence now rather than up to 0.15 s from now.
                    self.ring.clear();
                }
            }
            AudioCommand::SetVolume(volume) => {
                self.core.set_volume(volume);
            }
            AudioCommand::SetDevice(id) => {
                self.drain_render_msgs();
                let alive_same =
                    matches!(&self.device, Some(device) if device.is_alive() && device.id == id);
                // Switching the endpoint stops playback and leaves the mixer idle.
                self.core.drop_voice();
                self.ring.clear();
                self.desired = id.clone();
                if !alive_same {
                    self.stop_device();
                    self.start_device(id);
                }
            }
            AudioCommand::Shutdown => return false,
        }
        true
    }
}

/// Raises the process timer resolution to 1 ms for the lifetime of a guard, so
/// the 5 ms mixer pacing and the render-thread wait stay accurate.
struct TimerResolution;

impl TimerResolution {
    fn raise() -> Self {
        unsafe {
            let _ = windows::Win32::Media::timeBeginPeriod(1);
        }
        Self
    }
}

impl Drop for TimerResolution {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Media::timeEndPeriod(1);
        }
    }
}

/// Entry point of the mixer thread (`obsmm-mixer`).
pub(crate) fn run(
    cmd_rx: Receiver<AudioCommand>,
    events: Sender<AudioEvent>,
    frames_played: Arc<AtomicU64>,
) {
    let _timer = TimerResolution::raise();
    super::raise_thread_priority();

    let (dev_tx, dev_rx) = crossbeam_channel::unbounded::<RenderMsg>();
    let core = MixerCore::new(frames_played, events.clone());
    // `dev_tx` lives in `mt` for the whole loop, so `dev_rx` never disconnects
    // while the thread is alive.
    let mut mt = MixerThread::new(core, events, dev_tx, dev_rx);

    let mut chunk = vec![0.0f32; MIX_CHUNK_FRAMES * CHANNELS];
    let mut next = Instant::now();

    loop {
        mt.drain_render_msgs();

        if !mt.core.has_voice() {
            // Idle: park on the command and device channels (no polling).
            let wake = select! {
                recv(cmd_rx) -> r => Wake::Cmd(r),
                recv(mt.dev_rx) -> r => Wake::Dev(r),
            };
            match wake {
                Wake::Cmd(Ok(cmd)) => {
                    if !mt.handle_command(cmd) {
                        break;
                    }
                }
                // Every AudioHandle was dropped: treat as shutdown.
                Wake::Cmd(Err(_)) => break,
                Wake::Dev(Ok(msg)) => mt.handle_render_msg(msg),
                // Cannot happen while the mixer itself holds a `dev_tx`.
                Wake::Dev(Err(_)) => {}
                // No timeout arm in this select; listed for exhaustiveness.
                Wake::Timeout => {}
            }
            next = Instant::now();
            continue;
        }

        // Active: apply every queued command before rendering the next chunk.
        let mut shutdown = false;
        loop {
            match cmd_rx.try_recv() {
                Ok(cmd) => {
                    if !mt.handle_command(cmd) {
                        shutdown = true;
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
            }
        }
        if shutdown {
            break;
        }
        if !mt.core.has_voice() {
            // A command or device failure ended the voice while draining.
            continue;
        }

        let now = Instant::now();
        if now > next + MAX_LAG {
            // Fell too far behind (system sleep, long stall): resync instead
            // of bursting to catch up.
            next = now;
        }
        if next > now {
            let wait = next - now;
            let wake = select! {
                recv(cmd_rx) -> r => Wake::Cmd(r),
                recv(mt.dev_rx) -> r => Wake::Dev(r),
                default(wait) => Wake::Timeout,
            };
            match wake {
                Wake::Cmd(Ok(cmd)) => {
                    if !mt.handle_command(cmd) {
                        break;
                    }
                    continue;
                }
                Wake::Cmd(Err(_)) => break,
                Wake::Dev(Ok(msg)) => {
                    mt.handle_render_msg(msg);
                    continue;
                }
                Wake::Dev(Err(_)) => {}
                Wake::Timeout => {}
            }
        }

        // One 5 ms chunk: rendered (silence while paused) and pushed to the ring.
        mt.core.render(&mut chunk);
        mt.ring.push(&chunk);
        next += MIX_CHUNK;
    }

    mt.stop_device();
}

// ---------------------------------------------------------------------------
// Tests (device-free: MixerCore, ring and resampler math)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::{bounded, unbounded};

    struct Fixture {
        core: MixerCore,
        frames: Arc<AtomicU64>,
        ev_rx: Receiver<AudioEvent>,
    }

    fn fixture() -> Fixture {
        let (ev_tx, ev_rx) = unbounded();
        let frames = Arc::new(AtomicU64::new(0));
        let core = MixerCore::new(Arc::clone(&frames), ev_tx);
        Fixture {
            core,
            frames,
            ev_rx,
        }
    }

    impl Fixture {
        fn frames(&self) -> u64 {
            self.frames.load(Ordering::Relaxed)
        }

        fn ended_events(&self) -> usize {
            let mut ended = 0;
            while let Ok(event) = self.ev_rx.try_recv() {
                if matches!(event, AudioEvent::TrackEnded) {
                    ended += 1;
                }
            }
            ended
        }

        /// Renders `chunks` mixer chunks, appending every rendered chunk to the sink.
        fn render(&mut self, chunks: usize, sink: &mut Vec<f32>) -> Vec<f32> {
            let mut buf = vec![0.0f32; MIX_CHUNK_FRAMES * CHANNELS];
            let mut last = Vec::new();
            for _ in 0..chunks {
                self.core.render(&mut buf);
                sink.extend_from_slice(&buf);
                last = buf.clone();
            }
            last
        }
    }

    /// Interleaved stereo frames with a constant (left, right) value.
    fn stereo(frames: usize, left: f32, right: f32) -> Vec<f32> {
        let mut samples = Vec::with_capacity(frames * CHANNELS);
        for _ in 0..frames {
            samples.push(left);
            samples.push(right);
        }
        samples
    }

    /// Interleaved stereo frames whose value is `frame_index / 1000` on both
    /// channels, so each frame's absolute source position is identifiable.
    fn ramp(frames: usize) -> Vec<f32> {
        let mut samples = Vec::with_capacity(frames * CHANNELS);
        for i in 0..frames {
            let value = i as f32 / 1000.0;
            samples.push(value);
            samples.push(value);
        }
        samples
    }

    fn chunk_of(frames: usize, left: f32, right: f32) -> StreamMsg {
        StreamMsg::Chunk {
            samples: stereo(frames, left, right),
        }
    }

    #[test]
    fn chunks_are_consumed_into_expected_frames_and_end_fires_once() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        assert!(!fx.core.play(rx), "no voice was active yet");
        tx.send(StreamMsg::Chunk {
            samples: stereo(1024, 0.5, -0.25),
        })
        .unwrap();
        tx.send(StreamMsg::Chunk {
            samples: stereo(500, 0.25, 0.25),
        })
        .unwrap();
        tx.send(StreamMsg::End).unwrap();

        // 1024 + 500 = 1524 frames = 6 full 240-frame chunks + 84 frames.
        let mut sink = Vec::new();
        let first = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 240, "first 240-frame chunk consumed");
        assert_eq!(fx.ended_events(), 0, "end not reached after one chunk");

        fx.render(5, &mut sink);
        assert_eq!(fx.frames(), 1440);
        assert_eq!(fx.ended_events(), 0, "end not reached while samples remain");

        let seventh = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 1524, "every sample of both chunks consumed");
        assert_eq!(fx.ended_events(), 1, "TrackEnded fires exactly once");
        assert!(!fx.core.has_voice(), "voice goes idle after the end");
        // The rest of the finishing chunk is silence.
        assert!(seventh[84 * 2..].iter().all(|s| *s == 0.0));

        // Idle renders are silent and never re-emit TrackEnded.
        let eighth = fx.render(1, &mut sink);
        assert!(eighth.iter().all(|s| *s == 0.0));
        assert_eq!(fx.ended_events(), 0);
        assert_eq!(fx.frames(), 1524, "progress freezes after the end");

        // Interior samples keep left/right and the source values unmodified.
        // Frame 300 sits well past the fade-in and before the final fade.
        assert!((sink[300 * 2] - 0.5).abs() < 1e-6);
        assert!((sink[300 * 2 + 1] + 0.25).abs() < 1e-6);
        // Frame 1030 is the second chunk, before its natural end fade begins
        // (500 frames remain there, so the fade starts 20 frames into it).
        assert!((sink[1030 * 2] - 0.25).abs() < 1e-6);
        // Fade-in starts at zero and ramps up.
        assert_eq!(first[0], 0.0);
        assert!(first[2] > 0.0 && first[2] < first[2 * 100]);
        // Natural end fade: the last frame is almost zero, and the tail decreases.
        let last = 1524 - 1;
        assert!((sink[last * 2] - 0.25 / FADE_OUT_FRAMES as f32).abs() < 1e-6);
        assert!(sink[last * 2].abs() < sink[(last - 1) * 2].abs());
    }

    #[test]
    fn frames_played_resets_on_play() {
        let mut fx = fixture();
        let (tx1, rx1) = bounded(8);
        fx.core.play(rx1);
        tx1.send(chunk_of(1000, 0.5, 0.5)).unwrap();

        let mut sink = Vec::new();
        fx.render(2, &mut sink);
        assert_eq!(fx.frames(), 480);

        let (tx2, rx2) = bounded(8);
        assert!(
            fx.core.play(rx2),
            "playing while a voice was active reports replacement"
        );
        assert_eq!(fx.frames(), 0, "frames_played resets on Play");
        assert_eq!(
            fx.ended_events(),
            0,
            "replacing a voice emits no TrackEnded"
        );
        assert!(
            tx1.send(chunk_of(10, 0.5, 0.5)).is_err(),
            "old voice dropped its receiver"
        );

        tx2.send(chunk_of(600, 0.5, 0.5)).unwrap();
        fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 240, "new voice counts from zero");
    }

    #[test]
    fn paused_consumes_nothing_and_resume_continues() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(StreamMsg::Chunk {
            samples: ramp(1000),
        })
        .unwrap();
        tx.send(StreamMsg::End).unwrap();

        let mut sink = Vec::new();
        fx.render(2, &mut sink);
        assert_eq!(fx.frames(), 480);

        fx.core.set_paused(true);
        let paused = fx.render(3, &mut sink);
        assert!(paused.iter().all(|s| *s == 0.0), "paused output is silence");
        assert_eq!(fx.frames(), 480, "paused does not advance frames_played");
        assert!(fx.core.has_voice(), "paused keeps the voice");
        assert_eq!(fx.ended_events(), 0);

        fx.core.set_paused(false);
        let resumed = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 720, "resume continues from the same frame");
        // Source frame 480 is the next one consumed (ramp value 480/1000).
        assert!((resumed[0] - 480.0 / 1000.0).abs() < 1e-6);
        assert!((resumed[2] - 481.0 / 1000.0).abs() < 1e-6);
    }

    #[test]
    fn stop_fades_out_drops_the_voice_and_emits_track_ended_once() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();

        let mut sink = Vec::new();
        fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 240);

        fx.core.stop();
        // 480-frame fade = two 240-frame chunks, then finish.
        let fade_a = fx.render(1, &mut sink);
        assert_eq!(fx.ended_events(), 0, "fade not done after one chunk");
        assert_eq!(fx.frames(), 480);
        assert!(
            fade_a[0] > 0.0,
            "fade starts from full level (envelope 480/480)"
        );
        assert!(
            fade_a[0] > fade_a[200 * 2],
            "envelope decreases during the fade"
        );

        let fade_b = fx.render(1, &mut sink);
        assert_eq!(
            fx.ended_events(),
            1,
            "TrackEnded fires once the fade drains"
        );
        assert!(!fx.core.has_voice());
        assert_eq!(fx.frames(), 720, "fade frames count as consumed");
        let last = fade_b[(MIX_CHUNK_FRAMES - 1) * 2];
        assert!(
            (last - 0.5 / FADE_OUT_FRAMES as f32).abs() < 1e-5,
            "fade reaches near zero: {last}"
        );

        // Idle afterwards: silence, no repeat events, a second Stop is a no-op.
        let after = fx.render(2, &mut sink);
        assert!(after.iter().all(|s| *s == 0.0));
        fx.core.stop();
        assert_eq!(fx.ended_events(), 0, "Stop while idle emits nothing");
        assert!(
            tx.send(chunk_of(10, 0.5, 0.5)).is_err(),
            "voice receiver was dropped"
        );
    }

    #[test]
    fn stop_while_paused_drops_the_voice_and_emits_track_ended_once() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(2000, 0.5, 0.5)).unwrap();

        let mut sink = Vec::new();
        fx.render(1, &mut sink);
        fx.core.set_paused(true);
        fx.render(2, &mut sink);

        fx.core.stop();
        assert_eq!(fx.ended_events(), 1, "stop while paused ends immediately");
        assert!(!fx.core.has_voice());
        assert_eq!(fx.frames(), 240, "no frames were consumed while paused");

        let after = fx.render(1, &mut sink);
        assert!(after.iter().all(|s| *s == 0.0));
        assert_eq!(fx.ended_events(), 0);

        // Stop cleared the pause gate: the next Play sounds without SetPaused(false).
        let (tx2, rx2) = bounded(8);
        fx.core.play(rx2);
        tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
        let played = fx.render(1, &mut sink);
        assert!(played.iter().any(|s| s.abs() > 0.0));
    }

    #[test]
    fn a_disconnected_channel_counts_as_end() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(100, 0.5, 0.5)).unwrap();
        drop(tx); // decoder thread died without sending End

        let mut sink = Vec::new();
        fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 100);
        assert_eq!(fx.ended_events(), 1);
        assert!(!fx.core.has_voice());
    }

    #[test]
    fn underrun_yields_silence_without_finishing() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(100, 0.5, 0.5)).unwrap();

        let mut sink = Vec::new();
        let first = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 100, "only the available frames are consumed");
        assert!(
            first[100 * 2..].iter().all(|s| *s == 0.0),
            "underrun is silence"
        );
        assert_eq!(fx.ended_events(), 0, "underrun is not an end");
        assert!(fx.core.has_voice());

        let second = fx.render(2, &mut sink);
        assert!(second.iter().all(|s| *s == 0.0));
        assert_eq!(fx.frames(), 100, "no progress while starved");
        assert_eq!(fx.ended_events(), 0);

        // The stream resumes where it left off and then ends normally.
        tx.send(chunk_of(50, 0.5, 0.5)).unwrap();
        tx.send(StreamMsg::End).unwrap();
        let third = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 150);
        assert_eq!(fx.ended_events(), 1);
        assert!(third[0] > 0.0, "buffered frames resume after the underrun");
    }

    #[test]
    fn end_in_the_middle_of_a_chunk_finishes_at_the_last_frame() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(300, 0.5, 0.5)).unwrap();
        tx.send(StreamMsg::End).unwrap();

        let mut sink = Vec::new();
        let first = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 240);
        assert_eq!(fx.ended_events(), 0, "60 frames still queued in the chunk");
        assert!(fx.core.has_voice());
        // Those final 60 frames are in the natural fade window (60 <= 480).
        let tail_value = first[239 * 2];
        assert!(tail_value > 0.0 && tail_value < 0.5);

        let second = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 300);
        assert_eq!(fx.ended_events(), 1);
        assert!(!fx.core.has_voice());
        assert!(second[60 * 2..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn an_empty_final_chunk_still_ends_the_voice() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(StreamMsg::Chunk {
            samples: Vec::new(),
        })
        .unwrap();
        tx.send(StreamMsg::End).unwrap();

        let mut sink = Vec::new();
        let out = fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 0);
        assert_eq!(fx.ended_events(), 1);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn an_odd_chunk_length_keeps_whole_frames_only() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        // 3 samples = one whole frame plus a stray sample.
        tx.send(StreamMsg::Chunk {
            samples: vec![0.25, -0.25, 0.5],
        })
        .unwrap();
        tx.send(StreamMsg::End).unwrap();

        let mut sink = Vec::new();
        fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 1, "one complete frame consumed");
        assert_eq!(fx.ended_events(), 1);
        assert!(!fx.core.has_voice());
    }

    #[test]
    fn volume_ramps_within_a_chunk_and_set_volume_is_live() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(2000, 1.0, 1.0)).unwrap();

        let mut sink = Vec::new();
        let first = fx.render(1, &mut sink);
        // Fade-in done at frame 240? 240 < 288, so frame 239 envelope = 239/288.
        assert!((first[239 * 2] - 239.0 / 288.0).abs() < 1e-5);

        let second = fx.render(1, &mut sink);
        // fade-in is 288 frames, so the 240-frame mark is still ramping.
        assert!((second[0] - 240.0 / 288.0).abs() < 1e-5);
        assert!((second[48 * 2] - 1.0).abs() < 1e-6, "steady at unity gain");

        fx.core.set_volume(0.5);
        let third = fx.render(1, &mut sink);
        // Frame i gain = 1.0 + (-0.5) * (i+1)/240.
        let i = 100usize;
        let want = 1.0 - 0.5 * (i + 1) as f32 / 240.0;
        assert!(
            (third[i * 2] - want).abs() < 1e-6,
            "{} vs {want}",
            third[i * 2]
        );

        let fourth = fx.render(1, &mut sink);
        assert!((fourth[0] - 0.5).abs() < 1e-6, "settles at the new volume");

        // Non-finite volume is ignored; out-of-range values clamp to 0..=1.
        fx.core.set_volume(f32::NAN);
        let fifth = fx.render(1, &mut sink);
        assert!((fifth[0] - 0.5).abs() < 1e-6, "NaN volume ignored");
        fx.core.set_volume(-2.0);
        let sixth = fx.render(1, &mut sink);
        assert!(
            sixth[239 * 2].abs() < 1e-6,
            "negative volume clamps to zero"
        );
        fx.core.set_volume(5.0);
        let seventh = fx.render(1, &mut sink);
        assert!(
            (seventh[239 * 2] - 1.0).abs() < 1e-6,
            "volume clamps to unity"
        );
    }

    #[test]
    fn samples_are_clipped_and_non_finite_samples_become_silence() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        let mut samples = stereo(400, 2.0, -3.0);
        // Frame 320: NaN left, infinity right.
        samples[320 * 2] = f32::NAN;
        samples[320 * 2 + 1] = f32::INFINITY;
        tx.send(StreamMsg::Chunk { samples }).unwrap();

        let mut sink = Vec::new();
        let out = fx.render(2, &mut sink);
        // `out` is the second chunk (voice frames 240..480). Frame 319 is at
        // chunk index 79, past the fade-in and before any end fade: clipped to ±1.
        let frame_319 = 319 - 240;
        assert_eq!(out[frame_319 * 2], 1.0);
        assert_eq!(out[frame_319 * 2 + 1], -1.0);
        // Frame 320: NaN left, infinity right → silence.
        let frame_320 = 320 - 240;
        assert_eq!(out[frame_320 * 2], 0.0);
        assert_eq!(out[frame_320 * 2 + 1], 0.0);
        assert!(out.iter().all(|s| s.is_finite()));
        assert!(sink.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn gapless_play_after_natural_end_keeps_the_new_voice_on_its_own_timeline() {
        let mut fx = fixture();
        let (tx1, rx1) = bounded(8);
        fx.core.play(rx1);
        tx1.send(chunk_of(100, 0.5, 0.5)).unwrap();
        tx1.send(StreamMsg::End).unwrap();

        let mut sink = Vec::new();
        fx.render(1, &mut sink);
        assert_eq!(fx.ended_events(), 1);
        assert!(!fx.core.has_voice());

        let (tx2, rx2) = bounded(8);
        assert!(!fx.core.play(rx2), "idle: nothing replaced");
        assert_eq!(fx.frames(), 0);
        tx2.send(chunk_of(400, 0.25, 0.25)).unwrap();
        let out = fx.render(2, &mut sink);
        assert_eq!(fx.frames(), 400, "only the frames the second voice had");
        assert_eq!(fx.ended_events(), 0, "still playing the second voice");
        // Frame 300 of the second voice sits in the second chunk.
        let frame = 300 - 240;
        assert!((out[frame * 2] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn drop_voice_is_silent_and_emits_nothing() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(500, 0.5, 0.5)).unwrap();
        let mut sink = Vec::new();
        fx.render(1, &mut sink);

        fx.core.drop_voice();
        assert!(!fx.core.has_voice());
        assert_eq!(
            fx.ended_events(),
            0,
            "SetDevice-style drop emits no TrackEnded"
        );
        assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err(), "receiver dropped");

        let out = fx.render(1, &mut sink);
        assert!(out.iter().all(|s| *s == 0.0));
        assert_eq!(fx.frames(), 240, "progress is not reset by a drop");
    }

    #[test]
    fn end_voice_now_emits_track_ended_only_when_a_voice_is_active() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(500, 0.5, 0.5)).unwrap();
        let mut sink = Vec::new();
        fx.render(1, &mut sink);

        fx.core.end_voice_now();
        assert_eq!(fx.ended_events(), 1);
        assert!(!fx.core.has_voice());
        fx.core.end_voice_now();
        assert_eq!(fx.ended_events(), 0, "no voice, no second event");
        assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err());
    }

    #[test]
    fn a_starved_stop_fade_finishes_instead_of_hanging() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(10, 0.5, 0.5)).unwrap();
        let mut sink = Vec::new();
        fx.render(1, &mut sink);
        assert_eq!(fx.frames(), 10);

        // Source starved mid-stream, then Stop: the fade cannot advance, so the
        // voice must still finish with exactly one TrackEnded.
        fx.core.stop();
        fx.render(1, &mut sink);
        assert_eq!(fx.ended_events(), 1);
        assert!(!fx.core.has_voice());
        drop(tx);
    }

    #[test]
    fn fade_in_starts_from_zero_and_reaches_unity() {
        let mut fx = fixture();
        let (tx, rx) = bounded(8);
        fx.core.play(rx);
        tx.send(chunk_of(600, 1.0, 1.0)).unwrap();

        let mut sink = Vec::new();
        fx.render(2, &mut sink);
        assert_eq!(sink[0], 0.0);
        assert!((sink[2] - 1.0 / 288.0).abs() < 1e-6);
        assert!((sink[100 * 2] - 100.0 / 288.0).abs() < 1e-6);
        assert!((sink[287 * 2] - 287.0 / 288.0).abs() < 1e-6);
        assert!((sink[288 * 2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn ring_capacity_and_chunk_constants_match_the_contract() {
        // Guard: the default mixer ring is 0.15 s (7200 frames / 14400 samples).
        assert_eq!(RING_FRAMES, 7200);
        let ring = Ring::new(RING_FRAMES);
        assert_eq!(ring.capacity_frames(), 7200);
        // Sanity on chunk constants: 5 ms at 48 kHz.
        assert_eq!(MIX_CHUNK_FRAMES, (SAMPLE_RATE as usize) / 200);
    }
}
