//! Device-free integration tests for the mixer's sink/route abstraction.
//!
//! The plugin route never touches WASAPI or COM; the cable route is only used
//! with a deliberately missing endpoint id when these tests switch back, so no
//! audio is ever played through a real output device.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};

use crate::api::AudioRoute;
use crate::plugin::{LinkHandle, PluginEvent};

use super::{spawn, spawn_with_link, AudioCommand, AudioEvent, AudioHandle, StreamMsg, CHANNELS};

const PLUGIN_DEVICE_NAME: &str = "OBS source plugin (direct)";
const MISSING_CABLE_ENDPOINT: &str = "omm-test-endpoint-that-does-not-exist";

fn temp_link(tag: &str) -> (LinkHandle, Receiver<PluginEvent>) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let pipe = format!(
        r"\\.\pipe\omm-audio-sink-test-{tag}-{}-{n}",
        std::process::id()
    );
    crate::plugin::spawn_with_config(&pipe, false)
}

fn stereo_chunk(frames: usize) -> StreamMsg {
    let mut samples = vec![0.0f32; frames * CHANNELS];
    for (index, sample) in samples.iter_mut().enumerate() {
        *sample = (index as f32 / 1024.0).sin() * 0.5;
    }
    StreamMsg::Chunk { samples }
}

struct Harness {
    cmd: Sender<AudioCommand>,
    events: Receiver<AudioEvent>,
    frames: Arc<AtomicU64>,
    voice_token: Arc<AtomicU64>,
    link: Option<LinkHandle>,
    _plugin_events: Option<Receiver<PluginEvent>>,
}

impl Harness {
    fn with_link(tag: &str) -> Self {
        Self::with_link_on(tag, AudioRoute::Cable)
    }

    fn with_link_on(tag: &str, initial_route: AudioRoute) -> Self {
        let (link, plugin_events) = temp_link(tag);
        let AudioHandle {
            cmd_tx,
            frames_played,
            current_voice_token,
            events,
        } = spawn_with_link(link.clone(), initial_route);
        Self {
            cmd: cmd_tx,
            events,
            frames: frames_played,
            voice_token: current_voice_token,
            link: Some(link),
            _plugin_events: Some(plugin_events),
        }
    }

    fn without_link() -> Self {
        let AudioHandle {
            cmd_tx,
            frames_played,
            current_voice_token,
            events,
        } = spawn();
        Self {
            cmd: cmd_tx,
            events,
            frames: frames_played,
            voice_token: current_voice_token,
            link: None,
            _plugin_events: None,
        }
    }

    fn send(&self, cmd: AudioCommand) {
        self.cmd.send(cmd).expect("mixer command channel closed");
    }

    fn wait_event(&self, timeout: Duration) -> AudioEvent {
        self.events
            .recv_timeout(timeout)
            .expect("expected an audio event")
    }

    /// Consumes the initial sink result emitted by mixer startup on the Cable route.
    fn wait_initial_device(&self) {
        match self.wait_event(Duration::from_secs(5)) {
            AudioEvent::DeviceStarted { .. } | AudioEvent::DeviceError { .. } => {}
            other => panic!("expected initial cable sink event, got {other:?}"),
        }
    }

    /// Consumes the initial sink result emitted by mixer startup on the plugin
    /// route, asserting the plugin pump started directly.
    fn wait_initial_plugin_device(&self) {
        match self.wait_event(Duration::from_secs(5)) {
            AudioEvent::DeviceStarted { name } => assert_eq!(name, PLUGIN_DEVICE_NAME),
            other => panic!("expected plugin DeviceStarted, got {other:?}"),
        }
    }

    fn expect_quiet(&self, wait: Duration) {
        match self.events.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => panic!("mixer ended unexpectedly"),
            Ok(event) => panic!("unexpected audio event: {event:?}"),
        }
    }

    fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    fn token(&self) -> u64 {
        self.voice_token.load(Ordering::Relaxed)
    }

    fn wait_frames_at_least(&self, min: u64, timeout: Duration) -> u64 {
        let deadline = Instant::now() + timeout;
        loop {
            let frames = self.frames();
            if frames >= min {
                return frames;
            }
            assert!(
                Instant::now() < deadline,
                "mixer did not render enough frames: {frames} < {min}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn switch_to_plugin(&self) {
        self.send(AudioCommand::SetRoute(AudioRoute::ObsPlugin));
        match self.wait_event(Duration::from_secs(3)) {
            AudioEvent::DeviceStarted { name } => assert_eq!(name, PLUGIN_DEVICE_NAME),
            other => panic!("expected plugin DeviceStarted, got {other:?}"),
        }
    }

    /// Sends Shutdown, drops the command sender and waits for the mixer event
    /// receiver to disconnect, which proves the mixer thread exited after
    /// stopping and joining its active sink.
    fn shutdown(self) {
        let Harness {
            cmd, events, link, ..
        } = self;
        let _ = cmd.send(AudioCommand::Shutdown);
        drop(cmd);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("mixer thread did not exit (and join sinks) after Shutdown");
            }
            match events.recv_timeout(remaining) {
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    panic!("mixer thread did not exit (and join sinks) after Shutdown")
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(link) = link {
            link.shutdown();
        }
    }
}

#[test]
fn set_route_plugin_emits_started_and_same_route_is_a_noop() {
    let h = Harness::with_link("plugin-start");
    h.wait_initial_device();

    h.switch_to_plugin();

    // Same route again: no restart, no new DeviceStarted/Error.
    h.send(AudioCommand::SetRoute(AudioRoute::ObsPlugin));
    h.expect_quiet(Duration::from_millis(120));

    // Shutdown while the pump is idle must wake and join it promptly.
    h.shutdown();
}

#[test]
fn set_device_on_plugin_route_keeps_playing_and_switch_back_opens_remembered_endpoint() {
    let h = Harness::with_link("remember-device");
    h.wait_initial_device();
    h.switch_to_plugin();

    // Start a voice on the plugin route (no client is connected, so its
    // packets are dropped by the link, never by the pump).
    let (tx, rx) = bounded(16);
    tx.send(stereo_chunk(4800)).unwrap();
    h.send(AudioCommand::Play { rx });
    let before = h.wait_frames_at_least(240, Duration::from_secs(2));
    assert_eq!(h.token(), 1, "Play publishes its voice token");
    h.expect_quiet(Duration::from_millis(60));

    // Remember a cable endpoint while on the plugin route: no device opens, no
    // events arrive, and the active voice/ring keep running.
    h.send(AudioCommand::SetDevice(Some(MISSING_CABLE_ENDPOINT.into())));
    tx.send(stereo_chunk(2400)).unwrap();
    let after = h.wait_frames_at_least(before + 240, Duration::from_secs(2));
    assert!(after > before);
    assert_eq!(h.token(), 1, "SetDevice on plugin route keeps the voice");
    h.expect_quiet(Duration::from_millis(80));

    // Switching to cable stops/joins the pump and drops the voice silently,
    // then tries to open the remembered (missing) endpoint.
    h.send(AudioCommand::SetRoute(AudioRoute::Cable));
    match h.wait_event(Duration::from_secs(3)) {
        AudioEvent::DeviceError { message, .. } => {
            assert!(
                message.contains("Device unavailable"),
                "expected the remembered endpoint to fail opening: {message}"
            );
            assert!(
                !message.contains("OBS plugin link unavailable"),
                "route switch must not report the plugin link as missing: {message}"
            );
        }
        other => panic!("expected cable open DeviceError, got {other:?}"),
    }
    assert_eq!(h.token(), 0, "route switch cleared the active voice token");
    // The old voice receiver was dropped without a TrackEnded (the first event
    // after the switch was the cable DeviceError, and no TrackEnded followed).
    assert!(
        tx.send(stereo_chunk(240)).is_err(),
        "active voice was not dropped by the route switch"
    );
    h.expect_quiet(Duration::from_millis(80));

    h.shutdown();
}

#[test]
fn plugin_route_without_client_keeps_rendering_without_errors_and_shutdown_joins_pump() {
    let h = Harness::with_link("no-client");
    h.wait_initial_device();
    h.switch_to_plugin();

    let (tx, rx) = bounded(16);
    tx.send(stereo_chunk(24_000)).unwrap();
    h.send(AudioCommand::Play { rx });
    let first = h.wait_frames_at_least(480, Duration::from_secs(2));
    assert_eq!(h.token(), 1);

    // Link loss / no client never emits DeviceError or TrackEnded and never
    // stops the mixer from consuming the voice.
    h.expect_quiet(Duration::from_millis(120));
    let second = h.wait_frames_at_least(first + 240, Duration::from_secs(2));
    assert!(second > first, "mixer kept rendering with the link idle");

    // Shutdown while the pump is actively ticking still joins it.
    h.shutdown();
    assert!(tx.send(stereo_chunk(240)).is_err());
}

#[test]
fn initial_plugin_route_starts_plugin_sink_directly_without_opening_cable() {
    let h = Harness::with_link_on("plugin-initial", AudioRoute::ObsPlugin);
    h.wait_initial_plugin_device();

    // No cable device was opened (a cable failure would have arrived instead of
    // the plugin DeviceStarted). A voice renders on the plugin route with no
    // client connected and emits no errors.
    let (tx, rx) = bounded(16);
    tx.send(stereo_chunk(4800)).unwrap();
    h.send(AudioCommand::Play { rx });
    let first = h.wait_frames_at_least(240, Duration::from_secs(2));
    assert_eq!(h.token(), 1, "Play publishes its voice token");
    h.expect_quiet(Duration::from_millis(100));
    let second = h.wait_frames_at_least(first + 240, Duration::from_secs(2));
    assert!(second > first);

    // Same route is a no-op; switching to cable drops the voice and opens cable.
    h.send(AudioCommand::SetDevice(Some(MISSING_CABLE_ENDPOINT.into())));
    h.send(AudioCommand::SetRoute(AudioRoute::Cable));
    match h.wait_event(Duration::from_secs(3)) {
        AudioEvent::DeviceError { message, .. } => {
            assert!(message.contains("Device unavailable"), "message: {message}");
        }
        other => panic!("expected cable open DeviceError, got {other:?}"),
    }
    assert_eq!(h.token(), 0);
    h.shutdown();
}

#[test]
fn spawn_without_link_still_starts_on_cable() {
    // Library preview / examples use `spawn()` and must stay on the cable path.
    let h = Harness::without_link();
    h.wait_initial_device();
    h.send(AudioCommand::SetRoute(AudioRoute::ObsPlugin));
    match h.wait_event(Duration::from_secs(3)) {
        AudioEvent::DeviceError { message, .. } => {
            assert_eq!(message, "OBS plugin link unavailable");
        }
        other => panic!("expected DeviceError for missing link, got {other:?}"),
    }
    h.shutdown();
}

#[test]
fn set_route_plugin_without_link_reports_link_unavailable_and_stays_idle() {
    let h = Harness::without_link();
    h.wait_initial_device();

    h.send(AudioCommand::SetRoute(AudioRoute::ObsPlugin));
    match h.wait_event(Duration::from_secs(3)) {
        AudioEvent::DeviceError {
            message,
            voice_token,
        } => {
            assert_eq!(message, "OBS plugin link unavailable");
            assert_eq!(voice_token, None, "no voice was ever requested");
        }
        other => panic!("expected DeviceError for missing link, got {other:?}"),
    }

    // Same route is a no-op even though the pump never started.
    h.send(AudioCommand::SetRoute(AudioRoute::ObsPlugin));
    h.expect_quiet(Duration::from_millis(120));

    h.shutdown();
}
