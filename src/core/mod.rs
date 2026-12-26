//! Core engine: owns library, playlists, playback state and OBS/audio/source wiring.
//!
//! Behaviour contract: `SPEC.md`. The UI only calls `CoreHandle::send` and reads
//! `CoreHandle::snapshot()`; the core publishes a fresh `Arc<Snapshot>` after every
//! change and periodically while playing (progress).
//!
//! Layout:
//! - `library` — pure library/group rules (tracks, local scan/import, durations, groups)
//! - `playlists` — pure playlist rules (scene binding, items, mode change, normalization)
//! - `player` — pure playback logic (shuffle bag, ordered cursor, prev/history,
//!   `on_enter` planning, resume points)
//! - `engine` — the engine thread: commands, internal events, tick, saves, snapshots

pub mod auto_source;
pub mod engine;
pub mod library;
pub mod player;
pub mod playlists;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::api::{Command, Settings, Snapshot};

/// Slot the engine fills with the loaded settings as soon as bootstrap has read and
/// normalized them (before spawning workers or enumerating audio devices), so UI
/// startup can read `start_minimized` and friends without waiting for the first full
/// snapshot.
pub(crate) type StartupSettingsSlot = Arc<(Mutex<Option<Settings>>, Condvar)>;

#[derive(Clone)]
pub struct CoreHandle {
    tx: Sender<Command>,
    snapshot: Arc<Mutex<Arc<Snapshot>>>,
    /// Loaded settings, published early by the engine thread during bootstrap.
    startup_settings: StartupSettingsSlot,
    /// Set to `true` once the engine thread has published its first real snapshot.
    first_snapshot: Arc<(Mutex<bool>, Condvar)>,
    /// Serializes [`Self::shutdown`] calls and remembers a completed handshake so
    /// repeated calls return immediately even if the engine thread is still
    /// finishing its exit.
    shutdown_lock: Arc<Mutex<()>>,
    shutdown_acked: Arc<AtomicBool>,
}

impl CoreHandle {
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }

    /// Ask the engine thread to flush pending debounced saves, stop
    /// playback/preview/workers and exit; blocks until the engine acknowledges or
    /// `timeout` elapses. Idempotent-safe; returns true when acknowledged or the
    /// engine has already stopped, false on timeout.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        let _guard = self
            .shutdown_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.shutdown_acked.load(Ordering::Acquire) {
            return true;
        }
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        if self.tx.send(Command::Shutdown { ack: ack_tx }).is_err() {
            // The engine thread already stopped and dropped its receiver.
            self.shutdown_acked.store(true, Ordering::Release);
            return true;
        }
        match ack_rx.recv_timeout(timeout) {
            Ok(()) => {
                self.shutdown_acked.store(true, Ordering::Release);
                true
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => false,
            // Engine dropped the ack without acknowledging (thread stopped) —
            // treat like an already-stopped engine.
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                self.shutdown_acked.store(true, Ordering::Release);
                true
            }
        }
    }

    /// Latest published snapshot (cheap Arc clone).
    pub fn snapshot(&self) -> Arc<Snapshot> {
        match self.snapshot.lock() {
            Ok(guard) => Arc::clone(&guard),
            Err(poisoned) => Arc::clone(&poisoned.into_inner()),
        }
    }

    /// Wait until the engine thread has published its first real snapshot, or
    /// until `timeout` elapses, then return the latest published snapshot.
    /// Returns immediately if a snapshot has already been published and never
    /// busy-waits (a `Condvar` signaled once after the first `publish()`).
    pub fn wait_for_first_snapshot(&self, timeout: Duration) -> Arc<Snapshot> {
        let started = Instant::now();
        let (lock, cvar) = &*self.first_snapshot;
        let mut published = lock.lock().unwrap_or_else(|p| p.into_inner());
        while !*published {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            let (guard, result) = cvar
                .wait_timeout(published, remaining)
                .unwrap_or_else(|p| p.into_inner());
            published = guard;
            if result.timed_out() {
                break;
            }
        }
        drop(published);
        self.snapshot()
    }

    /// Wait (bounded, never busy-waiting) until the engine thread has loaded and
    /// normalized `settings.json`, then return those settings. Falls back to the
    /// latest snapshot's settings (or defaults) if the engine has not signaled
    /// within `timeout`. Unlike [`Self::wait_for_first_snapshot`] this does not wait
    /// for audio device enumeration, OBS connection or the first snapshot.
    pub fn startup_settings(&self, timeout: Duration) -> Settings {
        let started = Instant::now();
        let (lock, cvar) = &*self.startup_settings;
        let mut slot = lock.lock().unwrap_or_else(|p| p.into_inner());
        while slot.is_none() {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            let (guard, result) = cvar
                .wait_timeout(slot, remaining)
                .unwrap_or_else(|p| p.into_inner());
            slot = guard;
            if result.timed_out() {
                break;
            }
        }
        match slot.clone() {
            Some(settings) => settings,
            None => self.snapshot().settings.clone(),
        }
    }
}

/// Spawn the core engine using the default config directory.
pub fn spawn_core() -> CoreHandle {
    spawn_core_in(crate::storage::config_dir())
}

/// Same as `spawn_core` with an explicit config directory (tests, dev).
///
/// Returns immediately; the engine thread loads persisted state, spawns the audio and
/// OBS workers, selects the output device and connects OBS, then publishes the first
/// real snapshot. Until that first publish the handle's snapshot is
/// `Snapshot::default()`; use [`CoreHandle::wait_for_first_snapshot`] to wait for it.
pub fn spawn_core_in(config_dir: std::path::PathBuf) -> CoreHandle {
    let (tx, rx) = crossbeam_channel::unbounded::<Command>();
    let snapshot: Arc<Mutex<Arc<Snapshot>>> = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
    let startup_settings: StartupSettingsSlot = Arc::new((Mutex::new(None), Condvar::new()));
    let first_snapshot = Arc::new((Mutex::new(false), Condvar::new()));
    let snap_for_engine = Arc::clone(&snapshot);
    let startup_for_engine = Arc::clone(&startup_settings);
    let first_for_engine = Arc::clone(&first_snapshot);
    std::thread::Builder::new()
        .name("omm-core".into())
        .spawn(move || {
            let mut engine =
                engine::Engine::bootstrap(config_dir, snap_for_engine, rx, startup_for_engine);
            engine.publish();
            {
                let (lock, cvar) = &*first_for_engine;
                let mut published = lock.lock().unwrap_or_else(|p| p.into_inner());
                *published = true;
                cvar.notify_all();
            }
            engine.run();
        })
        .expect("failed to spawn the core engine thread");
    CoreHandle {
        tx,
        snapshot,
        startup_settings,
        first_snapshot,
        shutdown_lock: Arc::new(Mutex::new(())),
        shutdown_acked: Arc::new(AtomicBool::new(false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{AudioRoute, Settings};

    #[test]
    fn startup_settings_returns_loaded_settings_promptly() {
        let dir = std::env::temp_dir().join(format!(
            "omm-core-tests-startup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Point OBS at a closed local port so no real OBS instance is contacted.
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let settings = Settings {
            obs_port: closed_port,
            volume: 0.42,
            start_minimized: true,
            audio_route: AudioRoute::Cable,
            ..Settings::default()
        };
        crate::storage::save_settings(&dir, &settings).expect("write test settings");

        let handle = spawn_core_in(dir.clone());
        let started = Instant::now();
        let loaded = handle.startup_settings(Duration::from_secs(2));
        assert_eq!(loaded.obs_port, closed_port);
        assert!((loaded.volume - 0.42).abs() < f32::EPSILON);
        assert!(loaded.start_minimized);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "startup settings are published before the full first snapshot"
        );
        drop(handle);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_for_first_snapshot_returns_the_bootstrapped_snapshot() {
        let dir = std::env::temp_dir().join(format!(
            "omm-core-tests-mod-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Point OBS at a closed local port so no real OBS instance is contacted.
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let settings = Settings {
            obs_port: closed_port,
            volume: 0.42,
            audio_route: AudioRoute::Cable,
            ..Settings::default()
        };
        crate::storage::save_settings(&dir, &settings).expect("write test settings");

        let handle = spawn_core_in(dir.clone());
        let snap = handle.wait_for_first_snapshot(Duration::from_secs(2));
        assert_eq!(snap.settings.obs_port, closed_port);
        assert!((snap.settings.volume - 0.42).abs() < f32::EPSILON);
        assert!(
            snap.logs.iter().any(|l| l.text.starts_with("Loaded ")),
            "first real snapshot includes bootstrap logs"
        );
        assert!(snap.recent_notices.is_empty());
        drop(handle);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shutdown_flushes_pending_settings_and_is_repeatable() {
        let dir = std::env::temp_dir().join(format!(
            "omm-core-tests-shutdown-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Point OBS at a closed local port so no real OBS instance is contacted.
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let settings = Settings {
            obs_port: closed_port,
            volume: 0.3,
            audio_route: AudioRoute::Cable,
            ..Settings::default()
        };
        crate::storage::save_settings(&dir, &settings).expect("write test settings");

        let handle = spawn_core_in(dir.clone());
        let snap = handle.wait_for_first_snapshot(Duration::from_secs(2));
        assert!((snap.settings.volume - 0.3).abs() < f32::EPSILON);

        // Change volume and immediately request shutdown (inside the 500 ms save
        // debounce window): the handshake must flush the pending save before acking.
        let mut updated = snap.settings.clone();
        updated.volume = 0.55;
        handle.send(Command::UpdateSettings(Box::new(updated)));
        assert!(handle.shutdown(Duration::from_secs(2)));
        let saved = crate::storage::load_settings(&dir);
        assert!((saved.volume - 0.55).abs() < f32::EPSILON);

        // A second call after the engine exited returns true promptly.
        let started = Instant::now();
        assert!(
            handle.shutdown(Duration::from_secs(2)),
            "repeated shutdown on a stopped engine reports success"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "repeated shutdown must not wait for the timeout"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
