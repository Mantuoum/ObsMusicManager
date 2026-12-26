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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{select, Receiver, Sender, TryRecvError};

use crate::api::AudioRoute;
use crate::plugin::LinkHandle;

use super::plugin_sink::{self, PluginSink};
use super::ring::Ring;
use super::sink::CableSink;
use super::wasapi::RenderMsg;
use super::{AudioCommand, AudioEvent, StreamMsg, CHANNELS, SAMPLE_RATE};

/// Mixer render quantum: 5 ms at 48 kHz.
pub(crate) const MIX_CHUNK_FRAMES: usize = 240;
const MIX_CHUNK: Duration = Duration::from_millis(5);
/// Ring capacity between mixer and render thread: 0.15 s.
const RING_FRAMES: usize = (SAMPLE_RATE as usize * 150) / 1000; // 7200 frames = 14400 samples
/// Fade-in on every new `Play` voice (6 ms) and fade-out for natural ends and
/// `Stop` (10 ms). `FadeOut`/`Transition` carry their own durations.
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

/// Converts a duration in milliseconds to whole 48 kHz frames (saturating).
fn duration_ms_to_frames(duration_ms: u32) -> u32 {
    let frames = duration_ms as u64 * SAMPLE_RATE as u64 / 1000;
    frames.min(u32::MAX as u64) as u32
}

/// Active linear fade-out envelope on a voice.
#[derive(Clone, Copy)]
struct FadeOut {
    /// Frames still to render at a non-zero envelope (0 = fade complete).
    remaining: u32,
    /// Fade length in frames (denominator; never 0).
    total: u32,
    /// Envelope level where the fade started (1.0 for a fresh fade).
    start: f32,
}

/// One streamed voice: a bounded channel of decoder chunks consumed at device
/// pace, with its own progress counter and fade state.
struct Voice {
    rx: Receiver<StreamMsg>,
    /// Monotonic token of the `Play`/`Transition` request that created this
    /// voice; carried by its `TrackEnded`.
    token: u64,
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
    /// Frames consumed since the voice became active; drives the fade-in and
    /// `frames_played`.
    frames: u64,
    /// Fade-in length in frames (0 = start at full level).
    fade_in: u64,
    /// Active fade-out (Stop, FadeOut or Transition); `None` when not fading.
    fade_out: Option<FadeOut>,
}

impl Voice {
    fn new(rx: Receiver<StreamMsg>, fade_in: u64, token: u64) -> Self {
        Self {
            rx,
            token,
            next: None,
            chunk: Vec::new(),
            pos: 0,
            ended: false,
            frames: 0,
            fade_in,
            fade_out: None,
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

/// Starts (or restarts) a linear fade-out on `voice` over `frames` frames,
/// continuing linearly from the current envelope level if a fade is active.
fn start_fade(voice: &mut Voice, frames: u32) {
    let level = match voice.fade_out {
        Some(fade) => fade.start * fade.remaining as f32 / fade.total as f32,
        None => 1.0,
    };
    voice.fade_out = Some(FadeOut {
        remaining: frames,
        total: frames.max(1),
        start: level,
    });
}

/// Active linear output pause-gate fade (0 = pause, 1 = full level). The gate
/// is independent of the voice fade envelopes and of volume.
#[derive(Clone, Copy)]
struct GateFade {
    /// Frames still to render at a non-target level (0 = fade complete).
    remaining: u32,
    /// Fade length in frames (denominator; never 0).
    total: u32,
    /// Gate level where the fade started.
    start: f32,
    /// Gate level the fade runs toward (0.0 pause, 1.0 resume).
    target: f32,
}

/// Pure mixer state machine. `render` writes one chunk of interleaved stereo
/// samples and never touches a device, so tests drive it directly.
pub(crate) struct MixerCore {
    /// Audible voice (possibly fading out for a transition).
    voice: Option<Voice>,
    /// New voice waiting for the audible voice's transition fade-out to finish.
    /// Only ever present while `voice` is too.
    pending: Option<Voice>,
    paused: bool,
    /// Output pause gate (0.0..=1.0): multiplies every rendered sample,
    /// independent of volume and voice fade envelopes. 0.0 while held paused,
    /// 1.0 when playing normally, intermediate values only while fading.
    gate_current: f32,
    /// Active gate fade toward pause (0.0) or resume (1.0); `None` otherwise.
    gate_fade: Option<GateFade>,
    gain_target: f32,
    gain_current: f32,
    /// Next voice token to assign (incremented on every `Play`/`Transition`).
    next_token: u64,
    /// Token of the most recently requested voice (latest `Play`/`Transition`,
    /// including a pending transition target); `None` until the first request.
    last_requested_token: Option<u64>,
    frames_played: Arc<AtomicU64>,
    /// Token of the voice currently rendered/counted in `frames_played` (0 when
    /// none). Kept in sync with `voice`/pending swaps for the engine position.
    current_voice_token: Arc<AtomicU64>,
    events: Sender<AudioEvent>,
}

impl MixerCore {
    pub(crate) fn new(
        frames_played: Arc<AtomicU64>,
        current_voice_token: Arc<AtomicU64>,
        events: Sender<AudioEvent>,
    ) -> Self {
        Self {
            voice: None,
            pending: None,
            paused: false,
            gate_current: 1.0,
            gate_fade: None,
            gain_target: 1.0,
            gain_current: 1.0,
            next_token: 0,
            last_requested_token: None,
            frames_played,
            current_voice_token,
            events,
        }
    }

    /// Publishes the token of the voice currently owning `frames_played`
    /// (`0` = no active voice).
    fn set_current_token(&self, token: u64) {
        self.current_voice_token.store(token, Ordering::Relaxed);
    }

    /// Assigns the next monotonic voice token and records it as the most
    /// recently requested token (used by `DeviceError`).
    fn next_voice_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        self.last_requested_token = Some(self.next_token);
        self.next_token
    }

    /// Handles a device failure at the `AudioEvent` level: emits
    /// `DeviceError` carrying the most recently requested voice token, then
    /// (when a voice is still around) `TrackEnded` for the audible voice that
    /// ended. A pending transition stream is dropped without a second
    /// `TrackEnded`.
    pub(crate) fn device_error(&mut self, message: String) {
        let voice_token = self.last_requested_token;
        let _ = self.events.send(AudioEvent::DeviceError {
            message,
            voice_token,
        });
        if self.has_voice() {
            self.end_voice_now();
        }
        self.set_current_token(0);
    }

    /// Starts (or replaces) the voice with the normal 6 ms fade-in. Any voice
    /// fading out for a transition and its pending stream are dropped silently
    /// (no `TrackEnded`). Returns `true` when an active voice (or pending
    /// stream) was replaced.
    pub(crate) fn play(&mut self, rx: Receiver<StreamMsg>) -> bool {
        let replaced = self.voice.is_some() || self.pending.is_some();
        let token = self.next_voice_token();
        self.pending = None;
        self.voice = Some(Voice::new(rx, FADE_IN_FRAMES, token));
        self.frames_played.store(0, Ordering::Relaxed);
        self.set_current_token(token);
        self.gain_current = self.gain_target;
        // Cancel any gate fade; an unpaused start is at full level, while a
        // held pause keeps the new voice silent at gate 0.
        self.gate_fade = None;
        self.gate_current = if self.paused { 0.0 } else { 1.0 };
        replaced
    }

    /// Replaces the current voice with `rx` without ever emitting
    /// `TrackEnded` for the old or pending voice. With an audible voice and
    /// `fade_out_ms > 0` the old voice fades out while continuing to consume
    /// audio, and `rx` starts with a linear fade-in of `fade_in_ms` (`0` = full
    /// level) once that fade completes (or the old stream ends/stars first).
    /// With no audible voice or `fade_out_ms == 0` the old voice is dropped at
    /// once and `rx` starts immediately with its fade-in. `frames_played` keeps
    /// reporting the old voice until the swap, then resets to 0 for the new
    /// one. Returns `true` when an audible voice was dropped immediately (so
    /// the caller can flush its queued tail).
    pub(crate) fn transition(
        &mut self,
        rx: Receiver<StreamMsg>,
        fade_out_ms: u32,
        fade_in_ms: u32,
    ) -> bool {
        let token = self.next_voice_token();
        let next = Voice::new(rx, duration_ms_to_frames(fade_in_ms) as u64, token);
        // Cancel any gate fade; a transition leaves an unpaused voice at full
        // gate and a held pause at gate 0 (the pending voice waits).
        self.gate_fade = None;
        self.gate_current = if self.paused { 0.0 } else { 1.0 };
        if self.voice.is_none() || fade_out_ms == 0 {
            let replaced = self.voice.is_some();
            self.pending = None;
            self.voice = Some(next);
            self.frames_played.store(0, Ordering::Relaxed);
            self.set_current_token(token);
            self.gain_current = self.gain_target;
            return replaced;
        }
        let fade_frames = duration_ms_to_frames(fade_out_ms);
        if let Some(voice) = self.voice.as_mut() {
            // A second Transition restarts the fade from the current level.
            start_fade(voice, fade_frames);
        }
        // While the old voice fades, `frames_played` and the current token
        // still belong to that audible voice; the pending token starts only
        // when render swaps it in.
        self.pending = Some(next);
        false
    }

    /// Fades the voice out briefly (10 ms), then finishes it (emitting
    /// `TrackEnded` once). Cancels any pending transition stream. While paused
    /// the voice is silent, so it is dropped at once. Calling `stop` with no
    /// voice does nothing and emits nothing.
    pub(crate) fn stop(&mut self) {
        let was_transition = self.pending.take().is_some();
        if self.voice.is_none() {
            self.paused = false;
            self.gate_current = 1.0;
            self.gate_fade = None;
            self.set_current_token(0);
            return;
        }
        if self.paused {
            self.end_voice_now();
            return;
        }
        // Cancel pause-fade intent; any partially faded gate stays at its
        // current level while the voice fades out, then resets on finish.
        self.gate_fade = None;
        if let Some(voice) = self.voice.as_mut() {
            // A stop fade already in progress is left running (idempotent Stop);
            // a transition fade is converted into the normal stop fade.
            if was_transition || voice.fade_out.is_none() {
                start_fade(voice, FADE_OUT_FRAMES);
            }
        }
    }

    /// Fades the voice out over `duration_ms` (frames = ms * 48 kHz / 1000;
    /// `0` = immediate), then emits `TrackEnded` once and goes idle. Any
    /// pending transition stream is cancelled; the audible voice is the one
    /// stopped. While paused or with `duration_ms == 0` the voice is ended at
    /// once. With no active voice does nothing, emits nothing and clears the
    /// pause gate. Returns `true` when the voice was ended immediately.
    pub(crate) fn fade_out(&mut self, duration_ms: u32) -> bool {
        self.pending = None;
        if self.voice.is_none() {
            self.paused = false;
            self.gate_current = 1.0;
            self.gate_fade = None;
            self.set_current_token(0);
            return false;
        }
        if self.paused {
            self.end_voice_now();
            return true;
        }
        // Cancel pause-fade intent; the voice fade handles the ending.
        self.gate_fade = None;
        let frames = duration_ms_to_frames(duration_ms);
        if frames == 0 {
            self.end_voice_now();
            return true;
        }
        if let Some(voice) = self.voice.as_mut() {
            // Restarts from the current fade level if a fade is active.
            start_fade(voice, frames);
        }
        false
    }

    /// Fades the output gate to silence over `duration_ms`, then holds the
    /// voice paused without emitting `TrackEnded`. `duration_ms == 0` behaves
    /// like `SetPaused(true)`. Safe with no voice or when already held paused.
    pub(crate) fn fade_pause(&mut self, duration_ms: u32) {
        let frames = duration_ms_to_frames(duration_ms);
        if self.paused || !self.has_voice() || frames == 0 {
            // Held pause / idle / instant: behave like `SetPaused(true)`.
            self.paused = true;
            self.gate_current = 0.0;
            self.gate_fade = None;
            return;
        }
        if self.gate_current <= 0.0 {
            // Already silent: hold paused rather than consume at gate 0.
            self.paused = true;
            self.gate_current = 0.0;
            self.gate_fade = None;
            return;
        }
        // Starts (or reverses/restarts) linearly from the current gate level.
        self.start_gate_fade(0.0, frames);
    }

    /// Unfreezes a paused or fade-pausing voice and ramps the output gate from
    /// its current level to full over `duration_ms`, consuming audio normally.
    /// `duration_ms == 0` behaves like `SetPaused(false)`.
    pub(crate) fn fade_resume(&mut self, duration_ms: u32) {
        let frames = duration_ms_to_frames(duration_ms);
        if !self.has_voice() {
            // No voice: settle unpaused at full gate so the next Play sounds.
            self.paused = false;
            self.gate_current = 1.0;
            self.gate_fade = None;
            return;
        }
        self.paused = false;
        if frames == 0 || self.gate_current >= 1.0 {
            self.gate_current = 1.0;
            self.gate_fade = None;
            return;
        }
        // Starts (or reverses/restarts) linearly from the current gate level.
        self.start_gate_fade(1.0, frames);
    }

    /// Starts (or restarts) a linear gate fade from the current gate level to
    /// `target` over `frames` frames. A zero-length or already-there fade
    /// settles the gate to `target` immediately.
    fn start_gate_fade(&mut self, target: f32, frames: u32) {
        let start = self.gate_current.clamp(0.0, 1.0);
        self.gate_current = start;
        if frames == 0 || (target - start).abs() < 1e-9 {
            self.gate_current = target;
            self.gate_fade = None;
            return;
        }
        self.gate_fade = Some(GateFade {
            remaining: frames,
            total: frames,
            start,
            target,
        });
    }

    /// Advances an active gate fade by one rendered frame. Returns `true` when
    /// a fade to silence has just completed (the mixer must then hold paused).
    fn advance_gate(&mut self) -> bool {
        let Some(fade) = self.gate_fade else {
            return false;
        };
        let remaining = fade.remaining.saturating_sub(1);
        if remaining == 0 {
            self.gate_current = fade.target;
            self.gate_fade = None;
            return fade.target <= 0.0;
        }
        let done = (fade.total - remaining) as f32 / fade.total as f32;
        self.gate_current = fade.start + (fade.target - fade.start) * done;
        self.gate_fade = Some(GateFade { remaining, ..fade });
        false
    }

    /// Immediately drops every voice (audible and pending), emitting
    /// `TrackEnded` once if an audible voice was active. Used for device
    /// failure and Stop/FadeOut-while-paused.
    pub(crate) fn end_voice_now(&mut self) {
        self.pending = None;
        if let Some(voice) = self.voice.take() {
            self.frames_played.store(voice.frames, Ordering::Relaxed);
            let _ = self.events.send(AudioEvent::TrackEnded {
                voice_token: voice.token,
            });
        }
        self.set_current_token(0);
        self.paused = false;
        self.gate_current = 1.0;
        self.gate_fade = None;
    }

    /// Drops the audible voice and any pending transition stream silently (no
    /// `TrackEnded`). Used when the device is switched while playing: the core
    /// asked for it and stays idle.
    pub(crate) fn drop_voice(&mut self) {
        self.voice = None;
        self.pending = None;
        self.set_current_token(0);
        self.paused = false;
        self.gate_current = 1.0;
        self.gate_fade = None;
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        // Sets the pause gate instantly and cancels any gate fade.
        self.paused = paused;
        self.gate_current = if paused { 0.0 } else { 1.0 };
        self.gate_fade = None;
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        if volume.is_finite() {
            self.gain_target = volume.clamp(0.0, 1.0);
        }
    }

    pub(crate) fn has_voice(&self) -> bool {
        self.voice.is_some() || self.pending.is_some()
    }

    /// Renders one chunk of interleaved stereo samples into `out` (len must be
    /// a multiple of `CHANNELS`): silence while idle or held paused (voices are
    /// not consumed while paused), otherwise the scaled voice with fade
    /// envelopes, the output pause gate and a one-chunk volume ramp. A pause
    /// gate fade to zero freezes the voice the moment the gate reaches zero
    /// (possibly mid-chunk; the rest of that chunk is silence and the voice is
    /// not consumed further). Emits `TrackEnded` exactly once when a voice
    /// finishes normally (stream end drained, Stop/FadeOut fade done) — never
    /// merely from pausing. A `Transition` swaps from the fading old voice to
    /// the pending new voice (mid-chunk when needed) without emitting
    /// `TrackEnded` for the old one.
    pub(crate) fn render(&mut self, out: &mut [f32]) {
        let frames = out.len() / CHANNELS;
        let whole = frames * CHANNELS;
        out[..whole].fill(0.0);

        if self.paused {
            // Silence, no consumption, no progress. The gate is held at 0 and
            // a pending transition waits.
            self.gain_current = self.gain_target;
            self.gate_current = 0.0;
            self.gate_fade = None;
            return;
        }

        if self.voice.is_none() {
            match self.pending.take() {
                Some(pending) => {
                    // A pending voice with no audible predecessor starts now.
                    self.voice = Some(pending);
                    self.frames_played.store(0, Ordering::Relaxed);
                    if let Some(voice) = &self.voice {
                        self.set_current_token(voice.token);
                    }
                    self.gain_current = self.gain_target;
                    self.gate_current = 1.0;
                    self.gate_fade = None;
                }
                None => {
                    // Idle: settle the gate at full so nothing stays dimmed.
                    self.gain_current = self.gain_target;
                    self.gate_current = 1.0;
                    self.gate_fade = None;
                    return;
                }
            }
        }
        let Some(mut voice) = self.voice.take() else {
            self.gain_current = self.gain_target;
            self.gate_current = 1.0;
            self.gate_fade = None;
            return;
        };

        let start_gain = self.gain_current;
        let target_gain = self.gain_target;
        let inv_frames = if frames > 0 { 1.0 / frames as f32 } else { 1.0 };

        let mut pending = self.pending.take();
        let mut voice_produced = 0usize;
        let mut finished = false;
        let mut gate_hit_zero = false;
        let mut i = 0usize;

        while i < frames {
            // A fade-out that ran out at the end of the previous frame.
            if voice.fade_out.is_some_and(|fade| fade.remaining == 0) {
                if pending.is_some() {
                    // Transition complete: old voice ends silently, new starts now.
                    voice = pending.take().expect("checked pending");
                    voice_produced = 0;
                    self.frames_played.store(0, Ordering::Relaxed);
                    self.set_current_token(voice.token);
                    continue;
                }
                finished = true;
                break;
            }

            let Some((left, right)) = voice.pull_frame() else {
                // Underrun (not ended) or stream end with no frames left.
                if voice.exhausted() || voice.ended {
                    if pending.is_some() {
                        // Old stream ended before its transition fade finished.
                        voice = pending.take().expect("checked pending");
                        voice_produced = 0;
                        self.frames_played.store(0, Ordering::Relaxed);
                        self.set_current_token(voice.token);
                        continue;
                    }
                    finished = true;
                }
                break;
            };

            let mut envelope = 1.0f32;
            if voice.fade_in > 0 && voice.frames < voice.fade_in {
                envelope *= voice.frames as f32 / voice.fade_in as f32;
            }
            if let Some(fade) = voice.fade_out.as_mut() {
                // `remaining > 0` is guaranteed by the loop-top check.
                envelope *= fade.start * fade.remaining as f32 / fade.total as f32;
                fade.remaining -= 1;
            } else if voice.ended {
                // Natural end: fade the final FADE_OUT_FRAMES of the last chunk
                // so the stream reaches zero without a click.
                let including_current = voice.remaining_in_chunk() + 1;
                if including_current <= FADE_OUT_FRAMES {
                    envelope *= including_current as f32 / FADE_OUT_FRAMES as f32;
                }
            }

            let gain = (start_gain + (target_gain - start_gain) * ((i + 1) as f32 * inv_frames))
                * envelope
                * self.gate_current;
            out[i * CHANNELS] = clip_sample(left * gain);
            out[i * CHANNELS + 1] = clip_sample(right * gain);
            voice.frames += 1;
            voice_produced += 1;
            i += 1;
            if self.advance_gate() {
                // The gate reached zero (pause fade complete): the rest of the
                // chunk stays silent, the voice is not consumed further and the
                // mixer holds paused unless the voice finished naturally here.
                gate_hit_zero = true;
                break;
            }
        }

        if gate_hit_zero {
            // Only a natural stream end may finish the voice here; otherwise
            // the voice is frozen mid-fade and resumes on FadeResume/SetPaused.
            if !finished && pending.is_none() && voice.exhausted() {
                finished = true;
            }
        } else {
            // A fade that ran out exactly at the end of the chunk.
            if !finished && voice.fade_out.is_some_and(|fade| fade.remaining == 0) {
                if pending.is_some() {
                    voice = pending.take().expect("checked pending");
                    self.frames_played.store(0, Ordering::Relaxed);
                    self.set_current_token(voice.token);
                } else {
                    finished = true;
                }
            }
            if !finished
                && (voice.exhausted() || (voice.ended && voice_produced == 0 && frames > 0))
            {
                if pending.is_some() {
                    voice = pending.take().expect("checked pending");
                    self.frames_played.store(0, Ordering::Relaxed);
                    self.set_current_token(voice.token);
                } else {
                    finished = true;
                }
            }
            // A fade that cannot advance (starved stream) must not hold the voice
            // forever: finish it now, or release a pending transition.
            if !finished && voice.fade_out.is_some() && voice_produced == 0 {
                if pending.is_some() {
                    voice = pending.take().expect("checked pending");
                    self.frames_played.store(0, Ordering::Relaxed);
                    self.set_current_token(voice.token);
                } else {
                    finished = true;
                }
            }
        }

        // The volume ramp completes within one 5 ms chunk.
        self.gain_current = target_gain;
        self.frames_played.store(voice.frames, Ordering::Relaxed);

        if finished {
            let _ = self.events.send(AudioEvent::TrackEnded {
                voice_token: voice.token,
            });
            self.set_current_token(0);
            self.paused = false;
            self.pending = None;
            // No stale pause gate may dim the next voice.
            self.gate_current = 1.0;
            self.gate_fade = None;
            // `voice` is dropped here, closing the decoder channel.
        } else {
            self.voice = Some(voice);
            self.pending = pending;
            if gate_hit_zero {
                // Gate reached zero: freeze the voice (silence, no consumption,
                // frames_played frozen) until a resume command.
                self.paused = true;
                self.gate_current = 0.0;
                self.gate_fade = None;
            }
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

struct MixerThread {
    core: MixerCore,
    ring: Arc<Ring>,
    dev_tx: Sender<RenderMsg>,
    dev_rx: Receiver<RenderMsg>,
    events: Sender<AudioEvent>,
    /// Active output route (starts on the route given to `spawn_mixer`; `Cable`
    /// for `spawn()`/preview mixers).
    route: AudioRoute,
    /// Plugin link supplied to `spawn_with_link` (None on `spawn`/preview mixers).
    link: Option<LinkHandle>,
    /// Cable WASAPI render thread, present only on the cable route.
    cable: Option<CableSink>,
    /// Plugin pump thread, present only on the plugin route.
    pump: Option<PluginSink>,
    /// The cable endpoint the core asked for; `None` = Windows default. Retried
    /// on Play and applied when switching back from the plugin route.
    desired: Option<String>,
    next_generation: u64,
    /// Last `(streaming, route)` reported to the plugin link, so unchanged
    /// states don't re-lock the link on every chunk.
    last_link_state: Option<(bool, AudioRoute)>,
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
        link: Option<LinkHandle>,
        initial_route: AudioRoute,
    ) -> Self {
        let ring = Arc::new(Ring::new(RING_FRAMES));
        let mut mixer = Self {
            core,
            ring,
            dev_tx,
            dev_rx,
            events,
            route: initial_route,
            link,
            cable: None,
            pump: None,
            desired: None,
            next_generation: 0,
            last_link_state: None,
        };
        // Start the sink of the initial route right away so the core learns the
        // device name before anything plays. A plugin-route start never opens a
        // cable WASAPI device.
        match initial_route {
            AudioRoute::Cable => mixer.start_cable(None),
            AudioRoute::ObsPlugin => mixer.start_pump(),
        }
        mixer.sync_link_state();
        mixer
    }

    /// Spawns the cable WASAPI render thread for `id` (None = Windows default).
    /// A spawn error is reported as a device failure with no thread to do it.
    fn start_cable(&mut self, id: Option<String>) {
        self.next_generation += 1;
        let generation = self.next_generation;
        match CableSink::spawn(id, Arc::clone(&self.ring), self.dev_tx.clone(), generation) {
            Ok(sink) => self.cable = Some(sink),
            Err(message) => {
                // No thread will report this, so report it here. A voice that
                // was waiting on this open is ended with TrackEnded like any
                // other device failure.
                self.ring.clear();
                self.core.device_error(message);
            }
        }
    }

    /// Stops and joins the cable render thread (if any).
    fn stop_cable(&mut self) {
        if let Some(mut cable) = self.cable.take() {
            cable.shutdown();
        }
    }

    /// Spawns the plugin pump thread. Requires the link from `spawn_with_link`;
    /// without one (or if the thread cannot start) reports a device failure and
    /// stays idle on the plugin route.
    fn start_pump(&mut self) {
        let Some(link) = self.link.clone() else {
            self.ring.clear();
            self.core.device_error("OBS plugin link unavailable".into());
            return;
        };
        match PluginSink::spawn(Arc::clone(&self.ring), link) {
            Ok(pump) => {
                pump.set_streaming(self.core.has_voice());
                self.pump = Some(pump);
                let _ = self.events.send(AudioEvent::DeviceStarted {
                    name: plugin_sink::DEVICE_NAME.into(),
                });
            }
            Err(message) => {
                self.ring.clear();
                self.core.device_error(message);
            }
        }
    }

    /// Stops and joins the plugin pump thread (if any).
    fn stop_pump(&mut self) {
        if let Some(mut pump) = self.pump.take() {
            pump.shutdown();
        }
    }

    /// Stops and joins whichever sink is active (both are cleared).
    fn stop_sinks(&mut self) {
        self.stop_cable();
        self.stop_pump();
    }

    /// Reports route/streaming state to the plugin link. On the cable route the
    /// link is always told `(false, Cable)`; on the plugin route streaming
    /// tracks whether a voice is active (held-pause/starved voices count).
    fn sync_link_state(&mut self) {
        let route = self.route;
        let streaming = route == AudioRoute::ObsPlugin && self.core.has_voice();
        if self.last_link_state == Some((streaming, route)) {
            return;
        }
        self.last_link_state = Some((streaming, route));
        if let Some(link) = &self.link {
            link.set_state(streaming, route);
        }
        if route == AudioRoute::ObsPlugin {
            if let Some(pump) = &self.pump {
                pump.set_streaming(streaming);
            }
        }
    }

    /// Wakes an idle plugin pump after the mixer pushed a chunk into the ring.
    fn notify_pump(&self) {
        if let Some(pump) = &self.pump {
            pump.notify_data();
        }
    }

    /// Re-opens the active route's sink if its thread is gone (failed or never
    /// started). Called on Play/Transition so a dead sink is retried.
    fn ensure_device(&mut self) {
        match self.route {
            AudioRoute::Cable => {
                let alive = self.cable.as_ref().is_some_and(CableSink::is_alive);
                if alive {
                    return;
                }
                self.stop_cable();
                self.ring.clear();
                let id = self.desired.clone();
                self.start_cable(id);
            }
            AudioRoute::ObsPlugin => {
                let alive = self.pump.as_ref().is_some_and(PluginSink::is_alive);
                if alive {
                    return;
                }
                self.stop_pump();
                self.ring.clear();
                self.start_pump();
            }
        }
    }

    /// Handles one message from a render thread. Only messages from the current
    /// device generation count; anything older is a thread we already replaced.
    fn handle_render_msg(&mut self, msg: RenderMsg) {
        let current = self.cable.as_ref().map(|cable| cable.generation);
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
                    self.stop_cable();
                    self.ring.clear();
                    // A voice that was playing on the lost endpoint ends now
                    // (DeviceError with the newest requested token, then one
                    // TrackEnded for the audible voice that ended).
                    self.core.device_error(message);
                }
            }
        }
        self.sync_link_state();
    }

    fn drain_render_msgs(&mut self) {
        while let Ok(msg) = self.dev_rx.try_recv() {
            self.handle_render_msg(msg);
        }
    }

    /// Switches output route: stops and joins the old sink first, clears the
    /// ring and silently drops active/pending voices (no TrackEnded, no
    /// DeviceError), then starts the new route's sink.
    fn set_route(&mut self, route: AudioRoute) {
        if self.route == route {
            return;
        }
        self.stop_sinks();
        self.ring.clear();
        self.core.drop_voice();
        self.route = route;
        match route {
            AudioRoute::Cable => {
                let id = self.desired.clone();
                self.start_cable(id);
            }
            AudioRoute::ObsPlugin => self.start_pump(),
        }
        self.sync_link_state();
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
                // Retry a failed / never-opened sink.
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
            AudioCommand::FadePause { duration_ms } => {
                self.core.fade_pause(duration_ms);
                if duration_ms == 0 {
                    // Zero-duration FadePause behaves like SetPaused(true):
                    // silence now rather than up to 0.15 s from now.
                    self.ring.clear();
                }
                // For a real fade do not clear the ring: the gate ramp is
                // rendered into the ring so queued audio plays out smoothly.
            }
            AudioCommand::FadeResume { duration_ms } => {
                // The queued silence plays out, then the gate ramps up.
                self.core.fade_resume(duration_ms);
            }
            AudioCommand::SetVolume(volume) => {
                self.core.set_volume(volume);
            }
            AudioCommand::SetDevice(id) => {
                self.drain_render_msgs();
                if self.route == AudioRoute::ObsPlugin {
                    // Remember the cable endpoint for a later switch back; the
                    // plugin pump keeps running and the voice/ring are untouched.
                    self.desired = id;
                } else {
                    let alive_same = matches!(
                        &self.cable,
                        Some(cable) if cable.is_alive() && cable.id == id
                    );
                    // Switching the endpoint stops playback and leaves the mixer idle.
                    self.core.drop_voice();
                    self.ring.clear();
                    self.desired = id.clone();
                    if !alive_same {
                        self.stop_cable();
                        self.start_cable(id);
                    }
                }
            }
            AudioCommand::SetRoute(route) => {
                self.drain_render_msgs();
                self.set_route(route);
            }
            AudioCommand::FadeOut { duration_ms } => {
                if self.core.fade_out(duration_ms) {
                    // Immediate stop: flush queued audio so it stops now.
                    self.ring.clear();
                }
            }
            AudioCommand::Transition {
                rx,
                fade_out_ms,
                fade_in_ms,
            } => {
                self.drain_render_msgs();
                let dropped_old = self.core.transition(rx, fade_out_ms, fade_in_ms);
                if dropped_old {
                    // Immediate replacement: drop the old voice's queued tail so
                    // the new stream starts at once (like Play replacement).
                    self.ring.clear();
                }
                // Retry a failed / never-opened sink, like Play.
                self.ensure_device();
            }
            AudioCommand::Shutdown => return false,
        }
        self.sync_link_state();
        true
    }
}

/// Entry point of the mixer thread (`obsmm-mixer`).
pub(crate) fn run(
    cmd_rx: Receiver<AudioCommand>,
    events: Sender<AudioEvent>,
    frames_played: Arc<AtomicU64>,
    current_voice_token: Arc<AtomicU64>,
    link: Option<LinkHandle>,
    initial_route: AudioRoute,
) {
    let _timer = super::sink::TimerResolution::raise();
    super::raise_thread_priority();

    let (dev_tx, dev_rx) = crossbeam_channel::unbounded::<RenderMsg>();
    let core = MixerCore::new(frames_played, current_voice_token, events.clone());
    // `dev_tx` lives in `mt` for the whole loop, so `dev_rx` never disconnects
    // while the thread is alive.
    let mut mt = MixerThread::new(core, events, dev_tx, dev_rx, link, initial_route);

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
        mt.notify_pump();
        mt.sync_link_state();
        next += MIX_CHUNK;
    }

    mt.stop_sinks();
}

// ---------------------------------------------------------------------------
// Tests (device-free: MixerCore, ring and resampler math)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
