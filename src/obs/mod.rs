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
//! - `ObsCommand::SetupSource { route }`: route-aware setup. Both routes emit
//!   exactly one `SetupResult { ok, message }` and never delete or modify the other
//!   route's input. The source keeps OBS's default audio tracks; the app never
//!   changes OBS track selection (`SetInputAudioTracks` / `GetInputAudioTracks`
//!   are not called).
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
//! - `ObsCommand::SyncAutoSources { generation, route, target_scenes,
//!   cleanup_scenes, cleanup_sources, excluded_scenes }`: automatic source
//!   management. Emits exactly one `AutoSourcesSynced { generation, route, ok,
//!   changed, added_scenes, removed_scenes, cleanup_failed, message }` (unless
//!   shutting down). The active route's input is resolved with the same rule as
//!   setup (`obs_source_name` + plugin fallback): on the plugin route the exact
//!   derived name wins when it exists, otherwise the alphabetically first existing
//!   plugin-kind input is reused (so a legacy/custom plugin source name stays the
//!   app's source); the cable route stays exact-name only:
//!   - Plugin route needs the plugin kind in `GetInputKindList`; missing plugin or a
//!     wrong-kind collision on the exact derived name -> `ok: false`, `changed: false`,
//!     no modifications and no removal of any cleanup source.
//!   - The input is created when missing (in a target scene only, so excluded
//!     scenes are never touched; nothing is created when `target_scenes` is empty)
//!     or reused; monitor type NONE best effort. With no target scenes and no
//!     existing input the active source is not ensured at all, but pending cleanup
//!     still runs. The source keeps OBS's default audio tracks; the app never
//!     changes OBS track selection.
//!   - Each scene in `target_scenes` (never a scene in `excluded_scenes`) without
//!     any top-level scene item of that exact source gets an enabled
//!     `CreateSceneItem`. Existing items (even disabled) are left untouched;
//!     duplicates are never added; no other scene is touched.
//!   - Excluded-scene cleanup: once the active exact-name input exists (it is
//!     never created just to remove it), every top-level scene item of the active
//!     source is removed from each scene in `excluded_scenes` without deleting
//!     inputs. This works even when `target_scenes` and `cleanup_sources` are
//!     empty. `GetSceneItemList` / `RemoveSceneItem` failures are collected in the
//!     report and make `ok: false` while the remaining scenes are still attempted.
//!   - Cleanup of `cleanup_sources` (exact `{ route, name }` targets, never the
//!     active route+name) runs once the active source is ensured (or when no
//!     target scene needs the active source): each cleanup source's top-level
//!     scene items are removed from `cleanup_scenes` via `GetSceneItemList` +
//!     `RemoveSceneItem` after verifying its kind via `GetInputList`. Inputs are
//!     never deleted; a missing input is a confirmed no-op; a wrong-kind input is
//!     left alone (never adopted/modified). A failure reading `GetInputList` for
//!     cleanup, or a scene read/remove failure, makes the sync `ok: false` with
//!     `cleanup_failed: true` while still reporting what was done; the caller keeps
//!     those cleanup entries for retry. Superseded queued syncs are skipped with a
//!     `changed: false` result for their generation instead of being executed.
//!     Cleanup entries remain exact `{ route, name }` targets (no plugin fallback),
//!     and never touch the resolved active source name.
//!   - Idempotent: an already-satisfied state returns `ok: true, changed: false`
//!     with empty `added_scenes`/`removed_scenes`. `changed` is true iff at least
//!     one scene item was added or removed. `removed_scenes` is deduplicated across
//!     cleanup sources and excluded scenes. Top-level scene items only; scene items
//!     inside OBS groups are out of scope.
//! - `ObsCommand::WatchSource { route }`: while connected, the worker watches that
//!   route's source (resolved the same way as setup/auto-sync/remove: exact derived
//!   name on cable, exact derived name preferred else first sorted plugin-kind input
//!   on the plugin route) and polls input presence every `SOURCE_POLL_INTERVAL`
//!   (1.5 s, constant); top-level scene-item presence is scanned less often (first
//!   poll / route or scene change and every `SOURCE_PRESENCE_SCAN_EVERY`-th poll)
//!   with one bounded overall budget per poll (remaining scene scans abort on the
//!   first timeout/failure). The next poll is scheduled after the current poll
//!   finishes. Emits `SourceObserved { route, source_found, present_scenes,
//!   disabled_scenes }` only when the observed state changes. Polls reuse the last
//!   fetched scene list (no extra `GetSceneList` per poll), skip scene-item queries
//!   when the input is absent, and emit nothing while disconnected (the worker
//!   blocks on its command channel). A `WatchSource` deferred behind an in-flight
//!   request survives a session loss/reconnect and stays the active watch route.
//! - `ObsCommand::RemoveSource { route }`: route-aware cleanup mirroring
//!   `SetupSource`. Emits exactly one `SourceRemoved { ok, changed, message }` and
//!   never deletes OBS inputs. Only top-level scene items are removed; scene items
//!   inside OBS groups are out of scope and left in place. The target input uses
//!   the same resolution as setup/sync/watch, and the message names the actual
//!   resolved input:
//!   - `AudioRoute::Cable`: exact `"<base>"` (blank base -> `"Scene Music"`). No
//!     input with that exact name -> `ok: true, changed: false` no-op. Exact name
//!     present with another kind -> `ok: false` collision (nothing removed).
//!     Otherwise every top-level scene item of that exact source is removed from
//!     every scene (disabled items and duplicates included).
//!   - `AudioRoute::ObsPlugin`: resolve the plugin-kind input
//!     (`obs_music_manager_source`, optional `_v<digits>` suffix) without requiring
//!     `GetInputKindList`: exact derived `"<base> (Direct)"` (blank base ->
//!     `"Scene Music (Direct)"`) preferred, otherwise the alphabetically first
//!     existing plugin-kind input (the same legacy/custom source setup adopts). No
//!     plugin-kind input at all -> `ok: true, changed: false` no-op; a wrong-kind
//!     input with the exact derived name -> `ok: false` collision (nothing removed).
//!     The cable source is left untouched.
//!   - `changed` is true iff at least one scene item was actually removed.
//!     `GetSceneItemList` scene failures and `RemoveSceneItem` item failures are
//!     tracked and reported separately; failures are collected while the remaining
//!     scenes/items are still attempted. After an `ok` removal, any deferred or
//!     already-queued `SyncAutoSources` is skipped (with a `changed: false` result)
//!     so a manual removal is never undone by an older/in-flight auto-sync.
//! - While connected, the worker probes `GetInputKindList` shortly after connect
//!   (after Connected and the initial scene fetch) and then every
//!   `PLUGIN_KIND_POLL_INTERVAL` (2 s) with a bounded per-request timeout, so a
//!   slow server cannot stall commands. It emits `ObsEvent::PluginKindObserved {
//!   available }` only when the observed plugin-kind availability changes (and once
//!   on the first probe of each session). `UnknownRequestType` disables that probe
//!   for the session and emits `available: false` once (when it differs from the
//!   last emitted value); generic failed/timed-out probes are skipped silently and
//!   never end the session.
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

/// One exact source identity that automatic source management still needs to clean
/// up (for example the previous audio route's source, or a renamed source).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupSource {
    pub route: AudioRoute,
    pub name: String,
}

#[derive(Debug)]
pub enum ObsCommand {
    Connect(ObsConfig),
    Disconnect,
    RefreshScenes,
    SetupSource {
        route: AudioRoute,
    },
    /// Remove the app's OBS source for `route` from every scene. The plugin route
    /// resolves the source the same way as setup (exact derived name preferred,
    /// else the alphabetically first existing plugin-kind input); the cable route
    /// matches the exact name from `api::obs_source_name`. Only top-level scene
    /// items of that resolved source are removed (items inside OBS groups are left
    /// in place; inputs are never deleted).
    RemoveSource {
        route: AudioRoute,
    },
    /// Automatic source management (see the module docs for the full contract).
    SyncAutoSources {
        /// Monotonic request generation; echoed in `AutoSourcesSynced` so the
        /// engine can ignore superseded results.
        generation: u64,
        route: AudioRoute,
        /// Scenes that must contain the active route's source (non-excluded scenes
        /// with a playlist that has songs).
        target_scenes: Vec<String>,
        /// Scenes from which pending cleanup sources' scene items are removed.
        cleanup_scenes: Vec<String>,
        /// Exact `{ route, name }` sources to clean up (previous routes / old names);
        /// never the active route+name.
        cleanup_sources: Vec<CleanupSource>,
        /// Scenes never added to; top-level scene items of the resolved active
        /// source are removed from them once the input exists.
        excluded_scenes: Vec<String>,
    },
    /// Watch `route`'s resolved source while connected: emit `SourceObserved` when
    /// its top-level scene presence changes.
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
    /// shutting down). Handled by the engine only when `generation` is still the
    /// newest request; stale/superseded results are ignored. `cleanup_failed` is
    /// true when pending cleanup could not be confirmed (retry on the next trigger).
    /// `changed` is true iff at least one scene item was added or removed.
    AutoSourcesSynced {
        generation: u64,
        route: AudioRoute,
        ok: bool,
        changed: bool,
        added_scenes: Vec<String>,
        removed_scenes: Vec<String>,
        cleanup_failed: bool,
        message: String,
    },
    /// Observed runtime state of the watched active-route source, emitted only when
    /// it changes (presence, disabled scenes) — at most once per source poll.
    SourceObserved {
        route: AudioRoute,
        /// Resolved active input exists with the route's kind (exact name on
        /// cable; exact derived name or first sorted plugin-kind input on plugin).
        source_found: bool,
        /// Scenes (OBS order) with at least one top-level scene item of the source.
        present_scenes: Vec<String>,
        /// Scenes where the source is present but every matching item is disabled.
        disabled_scenes: Vec<String>,
    },
    /// Whether `GetInputKindList` lists the Obs Music Manager direct source plugin
    /// kind. Emitted only when the observed value changes (and once on the first
    /// probe of each session).
    PluginKindObserved {
        available: bool,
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
