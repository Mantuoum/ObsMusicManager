//! obs-websocket v5 client (one background worker thread).
//!
//! CONTRACT (owned by the OBS worker):
//! - `spawn()` starts the worker; commands go through `ObsHandle::cmd_tx`, events come
//!   out of `ObsHandle::events` and are drained by the core.
//! - `ObsCommand::Connect(config)` asks the worker to (re)connect with that config and
//!   keep retrying with backoff until a new Connect / Disconnect / Shutdown.
//! - On connect: query streaming/recording state first and emit Activity with the
//!   real result **before** Connected, so when the core observes Connected the
//!   streaming/recording flags are already accurate (no stale idle guard window).
//!   Then emit Connected (its `version` is the obs-websocket protocol version from
//!   Hello, not the OBS Studio version) and Scenes { scenes, current } from
//!   `GetSceneList` and `GetCurrentProgramScene`. Forward
//!   `CurrentProgramSceneChanged` as CurrentScene. Re-fetch scenes on
//!   `SceneListChanged` / `CurrentSceneCollectionChanged`.
//! - `ObsCommand::SetupSource { route, audio_tracks }`: route-aware setup. Both
//!   routes emit exactly one `SetupResult { ok, message }` and never delete or
//!   modify the other route's input. `SetInputAudioTracks` is applied to the setup
//!   source with `audio_tracks` (all six OBS track keys); a track error makes the
//!   setup result `ok: false` with a clear message.
//!   - `AudioRoute::Cable`: ensure a `wasapi_input_capture` input named
//!     `config.source_name` exists (creating it if needed using `capture_device_id`),
//!     monitor type NONE, and add it as an enabled scene item to every scene (an
//!     existing disabled item is re-enabled with `SetSceneItemEnabled`).
//!   - `AudioRoute::ObsPlugin`: check `GetInputKindList` for the plugin kind
//!     (unversioned `obs_music_manager_source`); if missing, report the actionable
//!     install/restart error and modify nothing. Otherwise reuse an existing plugin
//!     input (prefer `"<cable source name> (Direct)"`, else first sorted by name) or
//!     create it in the current program scene, monitor type NONE best effort, and
//!     cover every scene with an enabled scene item. The cable input and its scene
//!     items are left untouched.
//! - `ObsCommand::SyncAutoSources { route, previous_route, target_scenes,
//!   cleanup_scenes, audio_tracks }`: automatic source management. Emits exactly one
//!   `AutoSourcesSynced { route, ok, changed, added_scenes, removed_scenes, message }`
//!   (unless shutting down). The active route's input is resolved by exact derived
//!   name (`obs_source_name`, never an arbitrary differently named plugin input):
//!   - Plugin route needs the plugin kind in `GetInputKindList`; missing plugin or a
//!     wrong-kind collision on the exact name -> `ok: false`, `changed: false`, no
//!     modifications and no removal of the previous source.
//!   - The input is created when missing (in a target scene only, so excluded
//!     scenes are never touched; nothing is created when `target_scenes` is empty)
//!     or reused; monitor type NONE best effort; `SetInputAudioTracks` is always
//!     applied (a track failure fails the sync before scene items change).
//!   - Each scene in `target_scenes` without any top-level scene item of that exact
//!     source gets an enabled `CreateSceneItem`. Existing items (even disabled) are
//!     left untouched; duplicates are never added; no other scene is touched.
//!   - Only after the new route source is fully ensured/applied (and no scene item
//!     operation failed) and `previous_route` differs from `route`: top-level scene
//!     items of the previous route's exact source (verified by kind via
//!     `GetInputList`) are removed from `cleanup_scenes`; inputs are never deleted;
//!     the previous route's source is never adopted or modified if its kind does
//!     not match or the name is missing.
//!   - Idempotent: an already-satisfied state returns `ok: true, changed: false`
//!     with empty `added_scenes`/`removed_scenes`. `changed` is true iff at least
//!     one scene item was added or removed. Top-level scene items only; scene items
//!     inside OBS groups are out of scope.
//! - `ObsCommand::ApplySourceAudioTracks { route, audio_tracks }`: applies the track
//!   selection (`SetInputAudioTracks`, all six keys) to the active route's existing
//!   source by exact name; emits one `SourceTracksApplied { ok, route, audio_tracks,
//!   message }`. A missing exact-name input is an ok no-op (`ok: true`); a wrong-kind
//!   collision is `ok: false`; a `SetInputAudioTracks` error is `ok: false`.
//! - `ObsCommand::WatchSource { route }`: while connected, the worker watches that
//!   route's exact source every `SOURCE_POLL_INTERVAL` (1.5 s, constant) and emits
//!   `SourceObserved { route, source_found, present_scenes, disabled_scenes,
//!   audio_tracks }` only when the observed state changes (presence of top-level
//!   scene items per scene, all-disabled scenes, tracks from
//!   `GetInputAudioTracks`). Polls reuse the last fetched scene list (no extra
//!   `GetSceneList` per poll), skip scene-item queries when the input is absent, and
//!   emit nothing while disconnected (the worker blocks on its command channel).
//! - `ObsCommand::RemoveSource { route }`: route-aware cleanup mirroring
//!   `SetupSource`. Emits exactly one `SourceRemoved { ok, changed, message }` and
//!   never deletes OBS inputs. Only top-level scene items are removed; scene items
//!   inside OBS groups are out of scope and left in place. Both routes resolve the
//!   target input by exact name via `crate::api::obs_source_name` — no fallback to
//!   another input:
//!   - `AudioRoute::Cable`: target `"<base>"` (blank base -> `"Scene Music"`). No
//!     input with that exact name -> `ok: true, changed: false` no-op. Exact name
//!     present with another kind -> `ok: false` collision (nothing removed).
//!     Otherwise every top-level scene item of that exact source is removed from
//!     every scene (disabled items and duplicates included).
//!   - `AudioRoute::ObsPlugin`: target `"<base> (Direct)"` (blank base ->
//!     `"Scene Music (Direct)"`), matched as a plugin-kind input
//!     (`obs_music_manager_source`, optional `_v<digits>` suffix) without requiring
//!     `GetInputKindList`. Exact-name absence -> `ok: true, changed: false` no-op;
//!     exact name with another kind -> `ok: false` collision (nothing removed). A
//!     differently named plugin input is never adopted or removed. The cable source
//!     is left untouched.
//!   - `changed` is true iff at least one scene item was actually removed.
//!     `GetSceneItemList` scene failures and `RemoveSceneItem` item failures are
//!     tracked and reported separately; failures are collected while the remaining
//!     scenes/items are still attempted.
//! - While connected, the worker polls `GetStreamStatus` / `GetRecordStatus`
//!   (`outputActive`) every 500 ms and emits
//!   `ObsEvent::Activity { streaming, recording }` after the first poll and whenever
//!   either flag changes. A timed-out or failed status poll keeps the last known
//!   value (it never makes a streaming/recording OBS look idle); `UnknownRequestType`
//!   disables that request for the session and counts as `false`. Status failures
//!   never end the session.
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

use crate::api::AudioRoute;

/// Input kind of the direct OBS source plugin (without any `_v<digits>` suffix).
pub(crate) const INPUT_KIND_OBS_PLUGIN: &str = "obs_music_manager_source";

/// Strips a trailing `_v<digits>` version suffix from an OBS input kind:
/// `obs_music_manager_source_v2` -> `obs_music_manager_source`. Anything else is
/// returned unchanged.
pub(crate) fn unversioned_input_kind(kind: &str) -> &str {
    match kind.rsplit_once("_v") {
        Some((base, version))
            if !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()) =>
        {
            base
        }
        _ => kind,
    }
}

/// True when `kind` is the Obs Music Manager plugin input kind, with or without a
/// trailing `_v<digits>` version suffix (`obs_music_manager_source_v2`).
pub(crate) fn is_plugin_input_kind(kind: &str) -> bool {
    unversioned_input_kind(kind) == INPUT_KIND_OBS_PLUGIN
}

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
    SetupSource {
        route: AudioRoute,
        /// OBS audio tracks (`1..=6`) applied to the setup source.
        audio_tracks: Vec<u8>,
    },
    /// Remove the app's OBS source for `route` from every scene. The input must
    /// match the exact name from `api::obs_source_name` for `route`; only
    /// top-level scene items of that exact source are removed (items inside OBS
    /// groups are left in place; inputs are never deleted).
    RemoveSource {
        route: AudioRoute,
    },
    /// Automatic source management (see the module docs for the full contract).
    SyncAutoSources {
        route: AudioRoute,
        /// Route whose source scene items are removed from `cleanup_scenes` once
        /// the new route's source is ensured (only when it differs from `route`).
        previous_route: Option<AudioRoute>,
        /// Scenes that must contain the active route's source (non-excluded scenes
        /// with a playlist that has songs).
        target_scenes: Vec<String>,
        /// Scenes from which the previous route's source items are removed after a
        /// route swap (all current non-excluded scenes).
        cleanup_scenes: Vec<String>,
        /// OBS audio tracks (`1..=6`) applied to the active route's source.
        audio_tracks: Vec<u8>,
    },
    /// Apply the track selection to the active route's existing source (ok no-op when
    /// no source with the exact derived name exists yet).
    ApplySourceAudioTracks {
        route: AudioRoute,
        audio_tracks: Vec<u8>,
    },
    /// Watch `route`'s exact source while connected: emit `SourceObserved` when its
    /// OBS tracks or top-level scene presence change.
    WatchSource {
        route: AudioRoute,
    },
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
    /// Result of `ObsCommand::RemoveSource` (one per command; never emitted when
    /// the worker is shutting down). Shown in `ObsState.setup_message`.
    /// `changed` is true iff at least one scene item was actually removed; no-ops
    /// (`ok: true, changed: false`) must not be presented as a success.
    SourceRemoved {
        ok: bool,
        changed: bool,
        message: String,
    },
    /// Result of `ObsCommand::SyncAutoSources` (one per command unless the worker is
    /// shutting down). Handled quietly (log only) by the engine; manual feedback stays
    /// in `SetupResult`/`SourceRemoved`. `changed` is true iff at least one scene item
    /// was added or removed.
    AutoSourcesSynced {
        route: AudioRoute,
        ok: bool,
        changed: bool,
        added_scenes: Vec<String>,
        removed_scenes: Vec<String>,
        message: String,
    },
    /// Result of `ObsCommand::ApplySourceAudioTracks`. Echoes the requested `route`
    /// and `audio_tracks` so the engine can match it to its in-flight request.
    SourceTracksApplied {
        ok: bool,
        route: AudioRoute,
        audio_tracks: Vec<u8>,
        message: String,
    },
    /// Observed runtime state of the watched active-route source, emitted only when
    /// it changes (presence, disabled scenes, tracks) — at most once per source poll.
    SourceObserved {
        route: AudioRoute,
        /// Exact-name input exists with the route's kind.
        source_found: bool,
        /// Scenes (OBS order) with at least one top-level scene item of the source.
        present_scenes: Vec<String>,
        /// Scenes where the source is present but every matching item is disabled.
        disabled_scenes: Vec<String>,
        /// Tracks OBS reports enabled for the source; `None` when the source is
        /// missing or `GetInputAudioTracks` failed / is unsupported.
        audio_tracks: Option<Vec<u8>>,
    },
    /// OBS streaming/recording state (`GetStreamStatus` / `GetRecordStatus`).
    /// Emitted from the initial query before `Connected` and whenever either flag
    /// changes.
    Activity {
        streaming: bool,
        recording: bool,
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
