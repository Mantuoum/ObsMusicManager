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

pub mod engine;
pub mod library;
pub mod player;
pub mod playlists;

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::api::{Command, Snapshot};

#[derive(Clone)]
pub struct CoreHandle {
    tx: Sender<Command>,
    snapshot: Arc<Mutex<Arc<Snapshot>>>,
    /// Set to `true` once the engine thread has published its first real snapshot.
    first_snapshot: Arc<(Mutex<bool>, Condvar)>,
}

impl CoreHandle {
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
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
    let first_snapshot = Arc::new((Mutex::new(false), Condvar::new()));
    let snap_for_engine = Arc::clone(&snapshot);
    let first_for_engine = Arc::clone(&first_snapshot);
    std::thread::Builder::new()
        .name("omm-core".into())
        .spawn(move || {
            let mut engine = engine::Engine::bootstrap(config_dir, snap_for_engine, rx);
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
        first_snapshot,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Settings;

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
}
