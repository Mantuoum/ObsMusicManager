//! Audio output: WASAPI render endpoint + mixer.
//!
//! CONTRACT (owned by the audio worker; see plan.md §3):
//! - The core sends `AudioCommand`s through `AudioHandle::cmd_tx` and drains
//!   `AudioHandle::events`.
//! - One `Play { rx }` starts a voice fed by `StreamMsg`s from a decoder thread.
//!   The mixer consumes chunks at device pace, pushes 48 kHz stereo f32 to the WASAPI
//!   render thread through a ~0.15 s ring, and reports `AudioEvent::TrackEnded` once the
//!   stream ends and its buffered audio has been played (or `Stop` was issued).
//! - `frames_played` counts frames consumed from the current voice since it
//!   became active (reset on `Play` and when a `Transition`'s new voice starts);
//!   `AudioHandle::position_ms()` converts it to milliseconds.
//! - `AudioHandle::current_voice_token` holds the token of the voice currently
//!   owning `frames_played` (`0` when no voice is active/dropped; a loaded voice
//!   held paused keeps its token; during a `Transition` it stays on the fading
//!   voice until the pending stream actually starts).
//! - Nothing is ever buffered beyond the bounded decoder channel + ring.
//!
//! Threading:
//! - `obsmm-mixer` (spawned by [`spawn`]) owns the mixer state, the ring and the
//!   supervision of the render thread. It parks on the command/device channels
//!   while idle and paces 5 ms chunks while a voice is active.
//! - `obsmm-render` (spawned per device open) owns the WASAPI client for one
//!   render endpoint (COM MTA), pulls the ring, resamples to the device mix
//!   rate and converts to the device mix format.
//! - Device enumeration runs on a one-shot `obsmm-devices` COM thread.
//! - State flows only through channels, the ring and atomics; no lock is held
//!   across a COM/device call.
//!
//! Event semantics (what the core can rely on):
//! - `DeviceStarted { name }` arrives after a render stream has been opened and
//!   started (at startup for the Windows default, and after a device switch or a
//!   retry). The last one received names the device currently in use.
//! - Voice tokens: each `Play` or `Transition` command handled by the mixer
//!   assigns a new monotonic token (starting at 1) to the voice request — a
//!   `Transition`'s token belongs to the pending new voice from the moment the
//!   command is handled, while the fading old voice keeps its own token. The
//!   core can mirror the same counter because it sends `Play`/`Transition` in
//!   order over one channel. `TrackEnded { voice_token }` carries the token of
//!   the voice that ended.
//! - `TrackEnded` is emitted exactly once per voice that ended while it existed:
//!   after the decoder's `End` was received and the last buffered samples were
//!   rendered into the ring (the audio itself plays out over the next ~0.15 s),
//!   after a `Stop` fade-out finished, or immediately when a paused voice is
//!   stopped / the device is lost. `Play` replacing an active voice and
//!   `SetDevice` while playing drop the voice without emitting `TrackEnded`.
//!   `Stop` while already idle emits nothing.
//! - On a device failure the mixer emits `DeviceError { message, voice_token }`
//!   and, if a voice was active, `TrackEnded` right after; it then goes idle.
//!   `DeviceError`'s `voice_token` is the most recently requested voice token
//!   at the time the failure is processed (the latest `Play`/`Transition`
//!   handled, including a pending transition target), or `None` if no
//!   `Play`/`Transition` has ever been handled. The following `TrackEnded`
//!   still carries the token of the audible voice that actually ended (so with
//!   a pending transition: `DeviceError` names the pending token and
//!   `TrackEnded` names the old audible token). Render failures are drained
//!   before a queued `Play`/`Transition` is applied, so a `Failed` queued
//!   before a new `Play` tags both events with the old voice's token and the
//!   new token is only assigned when that `Play` runs. The next `Play` or
//!   `SetDevice` retries opening the device.
//! - `SetPaused(true)` gates the output to silence without consuming the voice
//!   or advancing `frames_played`; `Play` keeps the gate as-is, while `Stop`,
//!   a completed voice and `SetDevice` return the mixer to an unpaused idle.
//!   Send `SetPaused(false)` to resume.
//! - The pause gate is an output gain in `0..=1` independent of volume and of
//!   the voice fade-in/out envelopes (`output = voice * volume * envelope *
//!   gate`). `SetPaused(bool)` sets it instantly (gate `0` / `1`) and cancels
//!   any gate fade. `FadePause { duration_ms }` ramps the gate linearly from
//!   its current level to `0` over `N = duration_ms * SAMPLE_RATE / 1000`
//!   frames while still consuming audio, then holds the voice paused (render
//!   silence, no consumption, `frames_played` frozen) without emitting
//!   `TrackEnded`; once the gate reaches `0` (possibly mid-chunk) the rest of
//!   that chunk is silence and the voice is not consumed further.
//!   `duration_ms == 0` behaves like `SetPaused(true)`; with no voice or
//!   already held paused it safely stays held paused. `FadeResume
//!   { duration_ms }` unfreezes the voice and ramps the gate from its current
//!   level (`0` when held paused) up to `1` over `N` frames while consuming
//!   audio normally; `0` behaves like `SetPaused(false)`. Reversing direction
//!   mid-fade (or repeating a same-direction fade) starts linearly from the
//!   current gate level, so the output never jumps. `FadeResume` with no
//!   voice settles the gate to `1` (unpaused); it is a no-op when already at
//!   full gate.
//! - Gate-fade interactions: `Stop` / `FadeOut` cancel any gate-fade intent
//!   (a held pause still ends the voice immediately; otherwise the voice
//!   fades/stops normally and emits `TrackEnded` once). `Play` cancels a gate
//!   fade and starts at gate `1` when unpaused, or keeps gate `0` when held
//!   paused. `Transition` cancels a gate fade (unpaused gate `1`, held paused
//!   gate `0`; a pending voice waits while paused). A natural EOF during a
//!   fade-pause still ends the voice and emits `TrackEnded` once. Every voice
//!   end (`TrackEnded` or silent drop), `SetDevice`, device failure and idle
//!   `Stop`/`FadeOut` reset the gate and pause state so no stale gate dims
//!   future playback. `frames_played` advances only for frames actually
//!   rendered: it advances during the fade to silence, freezes at held pause
//!   and continues from the same frame on resume.
//! - `SetVolume` is clamped to 0..=1 (non-finite values are ignored) and ramps
//!   over one 5 ms chunk.
//! - `FadeOut { duration_ms }` is a customizable `Stop` (`Stop` stays a 10 ms
//!   fade). It fades the active voice out linearly to zero over `duration_ms`
//!   (frames = `duration_ms * SAMPLE_RATE / 1000`; `0` = finish immediately),
//!   then emits `TrackEnded` once and goes idle. While paused the voice is
//!   dropped and `TrackEnded` is emitted immediately (same as `Stop` while
//!   paused). With no active voice it does nothing, emits nothing and clears
//!   the pause gate (same as `Stop` idle). A starved or already-ended stream
//!   finishes promptly instead of hanging the fade. Calling `FadeOut` again
//!   restarts the fade with the new duration from the current fade level.
//! - `Transition { rx, fade_out_ms, fade_in_ms }` replaces the active voice
//!   with `rx` and NEVER emits `TrackEnded` for the old or pending voice. With
//!   an active voice and `fade_out_ms > 0`, the old voice keeps consuming audio
//!   while fading linearly to zero over `fade_out_ms`; when that fade finishes
//!   (or the old stream ends/drops or starves first) the new voice starts
//!   immediately and fades in linearly over `fade_in_ms` (`0` = full level),
//!   then plays normally (natural EOF/Stop rules as usual). With no active
//!   voice or `fade_out_ms == 0`, the old voice (if any) is dropped silently
//!   and the new voice starts at once with its fade-in. `frames_played` keeps
//!   reporting the old voice while it fades, then resets to 0 when the new
//!   voice becomes active. Interactions:
//!   * A second `Transition` while the old voice is fading replaces the
//!     pending stream; the old voice keeps fading (restarted from the current
//!     level with the new `fade_out_ms`) and still never emits `TrackEnded`.
//!   * `Play` cancels the transition: old and pending voices are dropped
//!     silently and the new voice starts with the normal 6 ms fade-in.
//!   * `Stop` / `FadeOut` cancels the pending stream; the audible voice (old
//!     fading, or the new one once started) is stopped/faded normally and
//!     emits `TrackEnded` once.
//!   * `SetPaused(true)` gates output to silence without consuming voices; a
//!     pending transition waits until `SetPaused(false)`.
//!   * `SetDevice` drops old and pending voices silently (no `TrackEnded`);
//!     a device failure (`DeviceError`) ends the audible voice with one
//!     `TrackEnded` and drops the pending stream.

mod format;
mod mixer;
mod plugin_sink;
mod resample;
mod ring;
#[cfg(test)]
mod route_tests;
mod sink;
mod wasapi;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Frames per decoder chunk (interleaved stereo f32: 1024 * 2 samples).
pub const CHUNK_FRAMES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Messages from a decoder thread to the mixer.
#[derive(Debug)]
pub enum StreamMsg {
    /// Interleaved stereo 48 kHz f32 samples (frames = samples.len() / 2).
    Chunk { samples: Vec<f32> },
    /// No more audio will follow (natural EOF or failure).
    End,
}

#[derive(Debug)]
pub enum AudioCommand {
    /// Start (or replace) the single voice fed by `rx`.
    Play {
        rx: Receiver<StreamMsg>,
    },
    /// Fade out and stop the voice; emits `AudioEvent::TrackEnded`.
    Stop,
    /// Freeze/resume consumption of the current voice (silence while paused).
    /// Sets the pause gate instantly (0 / 1) and cancels any gate fade.
    SetPaused(bool),
    /// Fade the output pause gate linearly to silence over `duration_ms`, then
    /// hold the voice paused (silence, no consumption, `frames_played` frozen)
    /// without emitting `TrackEnded`. `duration_ms == 0` behaves like
    /// `SetPaused(true)`. Reverses smoothly from the current gate level.
    FadePause {
        duration_ms: u32,
    },
    /// Unfreeze a paused or fade-pausing voice and ramp the output pause gate
    /// from its current level up to full over `duration_ms`, consuming audio
    /// normally. `duration_ms == 0` behaves like `SetPaused(false)`.
    FadeResume {
        duration_ms: u32,
    },
    SetVolume(f32),
    /// Open the given render endpoint id (None = Windows default). Applies to
    /// subsequent playback; may be called while idle.
    SetDevice(Option<String>),
    /// Switch the output sink route. Same route is a no-op; a real switch stops
    /// and joins the old sink, clears the ring and silently drops active/pending
    /// voices (no `TrackEnded`, no `DeviceError`), then starts the new sink.
    SetRoute(crate::api::AudioRoute),
    /// Fade the active voice out over `duration_ms` (0 = immediate), then emit
    /// `AudioEvent::TrackEnded` once.
    FadeOut {
        duration_ms: u32,
    },
    /// Replace the current voice with `rx`, fading the old voice out over
    /// `fade_out_ms` (0 = immediate replace), then fading the new voice in over
    /// `fade_in_ms`. Never emits `TrackEnded` for the replaced voice.
    Transition {
        rx: Receiver<StreamMsg>,
        fade_out_ms: u32,
        fade_in_ms: u32,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum AudioEvent {
    /// The current voice finished (EOF, error-end, Stop, or device loss).
    /// `voice_token` identifies the voice that ended.
    TrackEnded {
        voice_token: u64,
    },
    DeviceStarted {
        name: String,
    },
    DeviceError {
        message: String,
        /// Most recently requested voice token at the time the failure is
        /// processed (latest `Play`/`Transition` handled, including a pending
        /// transition target); `None` if no voice was ever requested.
        voice_token: Option<u64>,
    },
}

pub struct AudioHandle {
    pub cmd_tx: Sender<AudioCommand>,
    pub frames_played: Arc<AtomicU64>,
    /// Token of the voice the mixer is currently rendering/counting in
    /// `frames_played` (0 when idle; a loaded frozen paused voice keeps its
    /// token). During a `Transition` it stays on the fading audible voice until
    /// the pending stream actually becomes active.
    pub current_voice_token: Arc<AtomicU64>,
    pub events: Receiver<AudioEvent>,
}

impl AudioHandle {
    pub fn send(&self, cmd: AudioCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn position_ms(&self) -> u64 {
        let frames = self.frames_played.load(Ordering::Relaxed);
        frames * 1000 / SAMPLE_RATE as u64
    }
}

/// Spawns the mixer thread on the VB-Cable route (`AudioRoute::Cable`). It
/// immediately opens the Windows default output (emitting `DeviceStarted` or
/// `DeviceError`) and waits for commands. Used by the independent Library preview
/// mixer and the `audio_tone` example, neither of which has an OBS plugin link.
/// Dropping every `AudioHandle` or sending `AudioCommand::Shutdown` stops the
/// threads.
pub fn spawn() -> AudioHandle {
    spawn_mixer(None, crate::api::AudioRoute::Cable)
}

/// Spawns the main mixer thread with the direct OBS plugin link available for
/// `AudioRoute::ObsPlugin`, starting directly on `initial_route` (from the saved
/// settings). On `ObsPlugin` the plugin pump starts without ever opening a cable
/// device; on `Cable` the Windows default output opens immediately, like
/// [`spawn`].
pub fn spawn_with_link(
    link: crate::plugin::LinkHandle,
    initial_route: crate::api::AudioRoute,
) -> AudioHandle {
    spawn_mixer(Some(link), initial_route)
}

fn spawn_mixer(
    link: Option<crate::plugin::LinkHandle>,
    initial_route: crate::api::AudioRoute,
) -> AudioHandle {
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<AudioCommand>();
    let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<AudioEvent>();
    let frames_played = Arc::new(AtomicU64::new(0));
    let current_voice_token = Arc::new(AtomicU64::new(0));
    let thread_frames = Arc::clone(&frames_played);
    let thread_token = Arc::clone(&current_voice_token);
    let thread_events = ev_tx.clone();

    match std::thread::Builder::new()
        .name("obsmm-mixer".into())
        .spawn(move || {
            mixer::run(
                cmd_rx,
                thread_events,
                thread_frames,
                thread_token,
                link,
                initial_route,
            )
        }) {
        Ok(_) => {}
        Err(err) => {
            // Nothing will ever run: report it once instead of failing silently.
            let _ = ev_tx.send(AudioEvent::DeviceError {
                message: format!("Could not start the audio mixer thread: {err}"),
                voice_token: None,
            });
        }
    }

    AudioHandle {
        cmd_tx,
        frames_played,
        current_voice_token,
        events: ev_rx,
    }
}

/// Audio workers opt back out of a reduced process priority so the device
/// stays fed on time. Mirrors SoundDeck.
pub(crate) fn raise_thread_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Enumerate active WASAPI render endpoints.
pub fn list_output_devices() -> Result<Vec<AudioDevice>, String> {
    wasapi::list_output_devices()
}

/// Pick the VB-Cable render endpoint used by the VB-Cable audio route (also the
/// startup fallback when no explicit output device was selected): a "cable"
/// endpoint, preferring one whose name contains "input" (e.g. "CABLE Input
/// (VB-Audio Virtual Cable)").
pub fn find_cable_render_device() -> Option<AudioDevice> {
    let devices = list_output_devices().ok()?;
    pick_cable_device(&devices)
}

/// Find a WASAPI *capture* endpoint by name (for OBS Audio Input Capture on
/// "CABLE Output"). `needle` is matched case-insensitively against the friendly name.
pub fn find_capture_device(needle: &str) -> Option<AudioDevice> {
    let needle = needle.trim();
    if needle.is_empty() {
        return None;
    }
    let devices = wasapi::list_capture_devices().ok()?;
    devices
        .into_iter()
        .find(|device| contains_ignore_case(&device.name, needle))
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Selection rule for the cable endpoint: a name containing "cable"; when
/// several match, the one that also contains "input" wins (VB-Audio exposes a
/// "CABLE Input" render endpoint and the "CABLE Output" capture endpoint).
fn pick_cable_device(devices: &[AudioDevice]) -> Option<AudioDevice> {
    let is_cable = |d: &AudioDevice| contains_ignore_case(&d.name, "cable");
    let is_input = |d: &AudioDevice| contains_ignore_case(&d.name, "input");
    devices
        .iter()
        .find(|d| is_cable(d) && is_input(d))
        .or_else(|| devices.iter().find(|d| is_cable(d)))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str, is_default: bool) -> AudioDevice {
        AudioDevice {
            id: id.into(),
            name: name.into(),
            is_default,
        }
    }

    #[test]
    fn cable_match_is_case_insensitive() {
        assert!(contains_ignore_case(
            "CABLE Input (VB-Audio Virtual Cable)",
            "cable"
        ));
        assert!(contains_ignore_case("cable input", "CABLE"));
        assert!(!contains_ignore_case("Speakers (Realtek Audio)", "cable"));
    }

    #[test]
    fn cable_picker_prefers_a_cable_input_render_endpoint() {
        let devices = vec![
            device("{0}", "Speakers (Realtek(R) Audio)", true),
            device("{1}", "CABLE Input (VB-Audio Virtual Cable)", false),
        ];
        let picked = pick_cable_device(&devices).expect("cable endpoint found");
        assert_eq!(picked.id, "{1}");
    }

    #[test]
    fn cable_picker_prefers_input_over_other_cable_named_endpoints() {
        let devices = vec![
            device("{0}", "CABLE Output (VB-Audio Virtual Cable)", false),
            device("{1}", "CABLE Input (VB-Audio Virtual Cable)", false),
        ];
        assert_eq!(pick_cable_device(&devices).unwrap().id, "{1}");
    }

    #[test]
    fn cable_picker_falls_back_to_any_cable_name_then_none() {
        let devices = vec![
            device("{0}", "Speakers", true),
            device("{1}", "Virtual Cable Render", false),
        ];
        assert_eq!(pick_cable_device(&devices).unwrap().id, "{1}");

        let no_cable = vec![device("{0}", "Speakers", true)];
        assert!(pick_cable_device(&no_cable).is_none());
        assert!(pick_cable_device(&[]).is_none());
    }

    #[test]
    fn empty_capture_needle_finds_nothing() {
        // Must not probe devices for an empty match (contains("") would match anything).
        assert!(find_capture_device("").is_none());
        assert!(find_capture_device("   ").is_none());
    }

    #[test]
    fn position_ms_converts_frames_at_48k() {
        let (tx, _tx_rx) = crossbeam_channel::unbounded::<AudioCommand>();
        let (_ev_tx, ev_rx) = crossbeam_channel::unbounded::<AudioEvent>();
        let frames = Arc::new(AtomicU64::new(0));
        let handle = AudioHandle {
            cmd_tx: tx,
            frames_played: Arc::clone(&frames),
            current_voice_token: Arc::new(AtomicU64::new(0)),
            events: ev_rx,
        };
        assert_eq!(handle.position_ms(), 0);
        frames.store(48_000, Ordering::Relaxed);
        assert_eq!(handle.position_ms(), 1000);
        frames.store(72_000, Ordering::Relaxed);
        assert_eq!(handle.position_ms(), 1500);
    }
}
