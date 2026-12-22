//! obs-websocket v5 client (one background worker thread).
//!
//! CONTRACT (owned by the OBS worker):
//! - `spawn()` starts the worker; commands go through `ObsHandle::cmd_tx`, events come
//!   out of `ObsHandle::events` and are drained by the core.
//! - `ObsCommand::Connect(config)` asks the worker to (re)connect with that config and
//!   keep retrying with backoff until a new Connect / Disconnect / Shutdown.
//! - On connect: emit Connected (its `version` is the obs-websocket protocol version
//!   from Hello, not the OBS Studio version), then Scenes { scenes, current } from
//!   `GetSceneList` and `GetCurrentProgramScene`. Forward `CurrentProgramSceneChanged`
//!   as CurrentScene. Re-fetch scenes on `SceneListChanged` /
//!   `CurrentSceneCollectionChanged`.
//! - `ObsCommand::SetupSource`: ensure a `wasapi_input_capture` input named
//!   `config.source_name` exists (creating it if needed using `capture_device_id`),
//!   monitor type NONE, and add it as an enabled scene item to every scene (an
//!   existing disabled item is re-enabled with `SetSceneItemEnabled`).
//!   Emit SetupResult { ok, message }.
//!
//! Implementation notes:
//! - Hand-rolled protocol (no async runtime): `protocol.rs` holds the pure wire
//!   format + auth maths, `worker.rs` owns the single blocking `tungstenite` socket.
//! - Retries use backoff 0.5 s → 1 → 2 → 4 → 8 s (capped) and reset once a session
//!   has delivered its first scene list. Commands interrupt the backoff wait at once;
//!   while connected they are picked up between 100 ms socket polls.
//! - The password never appears in an event or a log line (only the derived auth
//!   string is sent, inside the Identify frame).

mod protocol;
mod worker;

#[cfg(test)]
mod tests;

use crossbeam_channel::{Receiver, Sender};

#[derive(Clone, Debug, PartialEq)]
pub struct ObsConfig {
    pub host: String,
    pub port: u16,
    pub password: String,
    pub source_name: String,
    /// WASAPI capture endpoint id ("CABLE Output"). None = leave OBS's device as-is.
    pub capture_device_id: Option<String>,
}

#[derive(Debug)]
pub enum ObsCommand {
    Connect(ObsConfig),
    Disconnect,
    RefreshScenes,
    SetupSource,
    Shutdown,
}

#[derive(Debug)]
pub enum ObsEvent {
    Connected {
        version: String,
    },
    Disconnected {
        reason: String,
    },
    Scenes {
        scenes: Vec<String>,
        current: Option<String>,
    },
    CurrentScene {
        scene: String,
    },
    SetupResult {
        ok: bool,
        message: String,
    },
    Log {
        message: String,
    },
}

pub struct ObsHandle {
    pub cmd_tx: Sender<ObsCommand>,
    pub events: Receiver<ObsEvent>,
}

impl ObsHandle {
    pub fn send(&self, cmd: ObsCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

/// Starts the OBS worker thread and returns the command/event endpoints.
pub fn spawn() -> ObsHandle {
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<ObsCommand>();
    let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<ObsEvent>();
    std::thread::Builder::new()
        .name("obs-websocket".to_owned())
        .spawn(move || worker::run(cmd_rx, ev_tx))
        .expect("spawn OBS worker thread");
    ObsHandle {
        cmd_tx,
        events: ev_rx,
    }
}
