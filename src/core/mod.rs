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

use std::sync::{Arc, Mutex};

use crossbeam_channel::Sender;

use crate::api::{Command, Snapshot};

#[derive(Clone)]
pub struct CoreHandle {
    tx: Sender<Command>,
    snapshot: Arc<Mutex<Arc<Snapshot>>>,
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
/// `Snapshot::default()`.
pub fn spawn_core_in(config_dir: std::path::PathBuf) -> CoreHandle {
    let (tx, rx) = crossbeam_channel::unbounded::<Command>();
    let snapshot: Arc<Mutex<Arc<Snapshot>>> = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
    let snap_for_engine = Arc::clone(&snapshot);
    std::thread::Builder::new()
        .name("omm-core".into())
        .spawn(move || {
            let mut engine = engine::Engine::bootstrap(config_dir, snap_for_engine, rx);
            engine.publish();
            engine.run();
        })
        .expect("failed to spawn the core engine thread");
    CoreHandle { tx, snapshot }
}
