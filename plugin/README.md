# Obs Music Manager OBS plugin

An OBS Studio 33+ audio-only source plugin for **direct** audio from Obs Music Manager
into OBS, without VB-Audio Virtual Cable. It is a separate **GPL-2.0-or-later**
component in `plugin/` (not linked into the MIT app); spec: `docs/BACKLOG.md` §5.

F-01 Phases 1–4 landed on 2026-12-23: the app sends its playback through the named pipe
(`src/plugin/`, `PluginSink`) and manages install/upgrade/uninstall from Settings → OBS.
Since 2026-12-26 (schema v8) the **OBS plugin (direct) route is the default on fresh
installs**; pre-v7 settings files without `audio_route` migrate to VB-Cable (`cable`),
explicit v7+ values stay. Current schema is **v9** (v8's audio-track field was removed in
v9). VB-Cable remains an optional route; preview/tone mixers stay on Cable and
`Snapshot::demo()` is pinned to Cable.

## How the app uses it

- **Route:** `settings.audio_route` (`obs_plugin` default on fresh installs / `cable` when
  migrated or chosen; schema v9). Settings → OBS is the blended guided tab (checklist +
  wizard + large route tiles + Done summary/Manage & details) with route tiles **OBS plugin
  (direct)** (default) and **VB-Cable (optional)**, plus the plugin link handshake
  status/stats. Switching routes
  while playing restarts the active voice at its crossfade-safe position on the new sink,
  keeping playlist cursor/mode/paused state (no `TrackEnded`, no crossfade). Pausing during an
  in-flight crossfade drops the pending swap and starts a fresh paused voice of the incoming
  track at its base offset, so pause/unpause position is correct even with pause fade off.
  Position uses voice-token truth: mixer `AudioHandle.current_voice_token` publishes the
  token of the voice owning `frames_played` (`Play` sets new token incl. paused load;
  `Transition` keeps old token during fade then switches at actual swap; drop/stop/end/device
  error clears to 0; paused retains token); engine `swap_pending_for(cur)` = mixer token !=
  current voice token, elapsed 0 while differing else `frames_ms()` (wall-clock deadline
  heuristic removed), so pausing just after swap keeps real base+frames. Changing the
  cable-only output device while on the plugin route only remembers the endpoint and does not
  restart/interrupt the active plugin voice. The app never falls back automatically to cable
  or speakers; a lost plugin link never stops playback. On the plugin route the main screen
  shows a compact transport chip only for non-Connected links (`Plugin link: waiting` /
  `incompatible` / `error`; no no-audio-flow/idle arm — `stats.streaming` is app-state echo)
  with hit height ≥24 px (`Heights::BUTTON_SM` 26 px), detail + single click instruction in
  its tooltip, click → Settings → OBS; the status-bar audio indicator/text reflects plugin
  link state. During active plugin-route playback the engine posts one Warning notice per
  Connected→unhealthy drop (`OBS plugin link lost — OBS is not receiving audio` or
  incompatible/error variants with detail) and also when switching the route onto the plugin
  while a voice is active and the link is already unhealthy; Info `OBS plugin reconnected —
  OBS is receiving audio` on reconnect; same-route/idle/cable emits none.
- **Pipe server:** the app listens for its whole lifetime on
  `\\.\pipe\obs-music-manager-audio-v1` (`src/plugin/server.rs`, protocol v1, current-user
  ACL, one active client); `PluginSink` pumps 48 kHz stereo f32 480-frame packets (100 Hz)
  through `LinkHandle::offer_audio` with bounded credits. If server pipe creation/thread spawn
  fails the link degrades to an `Error` view with a safe no-op handle (no panic);
  rejected-handshake states (`Incompatible`/`Error`/identity rejection) return to `Listening`
  only after a quiet period with no rejected handshake (default 1.5 s,
  `ServerConfig::reject_quiet_period`) since the last rejection, so a plugin retrying every
  1 s keeps the actionable view sticky without `Listening` flicker/log spam (a valid
  handshake overrides during the hold).
- **Source setup:** Settings → OBS → **Set up OBS source** (manual; the source keeps
  OBS's default audio tracks — the app never calls `SetInputAudioTracks` /
  `GetInputAudioTracks`) on the plugin route checks `GetInputKindList` for source kind
  `obs_music_manager_source` and uses the **unified plugin-route source resolution**
  (shared by `SetupSource`, `RemoveSource`, `SyncAutoSources` and
  `WatchSource`/presence): if a plugin-kind input with the exact derived name
  `"<cable source name> (Direct)"` (default **Scene Music (Direct)**, via
  `api::obs_source_name`) exists it wins; a wrong-kind input with that exact name is still
  a collision/failure; otherwise the alphabetically first existing plugin-kind input is
  reused (so legacy/custom names such as `Obs Music Manager (Direct)` work consistently
  across setup, auto-sync, presence and remove). If none exists, `CreateInput` uses the
  derived name. **Cable route stays exact-name only.** The source is added as an
  enabled scene item in every scene with monitoring NONE best effort; the VB-Cable input
  is never modified or removed. **Remove source from all scenes** (`Command::RemoveObsSource
  { route }` → `ObsCommand::RemoveSource { route }` →
  `ObsEvent::SourceRemoved { ok, changed, message }`) uses the same route resolution,
  names the actual resolved input in its message, and works on
  top-level scene items of that resolved source in all scenes (disabled/duplicates
  included), never deletes inputs, leaves items inside OBS groups; missing input is an ok
  no-op (`changed: false`, Info notice), wrong-kind exact derived name collision fails,
  success (`changed: true`) is a Success notice, failure Warning;
  `obs.setup_message`/`setup_ok` updated and UI confirms first. Pending exact
  `CleanupSource { route, name }` entries keep no plugin fallback and never touch the
  resolved active source. After an `ok` `RemoveSource` the worker drains queued commands
  into deferred and skips/drops any queued `SyncAutoSources`, emitting one `AutoSourcesSynced
  { ok: true, changed: false, skipped... }` per dropped sync, and the engine's
  `Command::RemoveObsSource` handler calls `invalidate_sync_requests()` immediately so an
  in-flight sync cannot optimistically rewrite presence; a manual removal is never re-added
  by older/in-flight auto-sync. `WatchSource` caches the resolved input name and forces a
  fresh presence scan if it changes. Tests cover legacy plugin-name remove/watch/auto-sync,
  exact-name precedence, wrong-kind derived collision sync, queued sync races around
  removal and engine invalidation. A successful removal sets runtime `auto_source_suppressed`
  (automatic
  placement/cleanup paused until explicit Set up OBS source / successful setup, route
  change, auto-management toggle, or disconnect/reconnect; the confirm dialog notes the
  pause when automatic management is on); auto only starts playback when it added the
  source to the live scene while Stopped, never after manual Stop. Undo/resume with Set
  up OBS source.
- **Periodic health detection (detect & guide only):** the installer worker
  (`omm-plugin-install`) idle health poll runs every 2 s (`HEALTH_POLL_MS = 2000`):
  while OBS is closed only a cheap OBS-process check runs (no discovery/filesystem/plugin
  probes); on OBS open/close transitions it rescans discovery; while OBS is running it
  rebuilds the plugin view cheaply from target DLL presence and emits a `View` only when
  changed. A health tick never stages/applies plugin changes, writes, logs, notices,
  elevates or restarts anything, but it keeps running read-only checks while a pending
  action is blocked on `NeedsElevation` (skipped only on shutdown/before the first scan);
  `rescan()` updates `obs_running_last` so an engine-triggered `Scan` does not cause an
  extra discovery pass on the next health tick. The OBS worker probes `GetInputKindList` right after
  connect and every 2 s while connected (`PLUGIN_KIND_POLL_INTERVAL`, bounded per-request
  timeout), emitting `PluginKindObserved { available }` only on change/first probe;
  `UnknownRequestType` disables the probe for the session and emits `false` once; generic
  failures/timeouts are silent. `ObsState.plugin_kind_available: Option<bool>` is
  runtime-only (`None` unknown/disconnected, `Some(true)` OBS lists the plugin kind,
  `Some(false)` connected but not listed) and cleared on disconnect. The engine handles
  changes (retries auto-sync because it is part of plugin readiness, pinned out of the
  signature while the link is Connected), sends read-only `InstallCommand::Scan` on
  connect/disconnect only for a real transition (`was_connected || reason_changed`; repeated
  identical `Disconnected` backoff retries do not rescan) and skips publishing
  duplicate/unchanged `View` events. UI plugin details/wizard/checklist/Done use one
  coherent health summary combining files, OBS loaded detection and pipe communication
  (`Files: …`, `OBS: plugin loaded` / `plugin not loaded` / `checking…` / `connect to
  check`, `Source: connected` / `Source: waiting for a source` / older plugin etc.); status
  `Loaded in OBS — waiting for a source`. **Lean hierarchy:** wizard Step 3 (`plugin_step`)
  and the Plugin details card keep the primary status row, primary action and essential
  error/warning detail + callouts/notes visible, while secondary content — health chips,
  bundled version meta, non-error link detail, Target folders / OBS installations tabs,
  folder picker and the Uninstall action (`obs-plugin-uninstall-row`) — sits behind a
  collapsed-by-default `Show details` / `Hide details` toggle (`obs-plugin-details-toggle`,
  shared `AppState.obs_install_details_open`; demo `demo-wizard-install-details`).
  Error/warn link detail stays visible outside the toggle; tiny/redundant labels ("Install
  details" heading, "Uninstall removes the plugin files from OBS.", header bundled meta)
  were removed. The Done summary card is lean too: badge + title `You're all set up`
  (`obs-done-title`) + `Edit setup` only (route subtitle and setup result callout removed
  from the Done card; wizard Source step still shows `obs-setup-message`). The
  setup-progress plugin step completes from a healthy current
  handshake with ready files OR OBS reporting the plugin kind loaded with ready files
  (Current/NewerCompatible/NoHandshake, no unhealthy handshake), so setup can advance before
  a source creates the pipe handshake. A healthy current handshake with no pending action
  overrides lagging installer discovery (`Missing`/`NoHandshake`/`Outdated`): plugin step
  done, Done tile pill `Connected` (Ok), Continue unblocked, while the Files chip remains
  `Files: installed` (`plugin_files_chip` behavior preserved); unhealthy/outdated/
  incompatible/error/working/pending states keep their own status, and an older handshake
  still needs the plugin update. The `NoHandshake` button label is `Reinstall plugin` (not
  `Install plugin`) and non-primary when not actionable; incompatible guidance is `Update
  the app, or uninstall and reinstall the plugin` (helper/tooltip aligned).
- **Automatic source management & exclusions (schema v9):** `auto_manage_obs_source`
  (default on; separate switch-only Automatic source management card
  `obs-auto-source-card`/`obs-auto-source-manage`) + `source_excluded_scenes` (separate
  Scene exclusions card `obs-scene-exclusions-card`, **collapsed by default** behind an
  accessible header toggle `obs-scene-exclusions-toggle` (`role=button`, Enter/Space)
  showing title + exclusion summary count; expanded rows have status badges and **Include
  switches** `obs-source-exclude-*` role=switch (checked/on by default = scene included,
  off = excluded; visible `Included`/`Excluded`, accessible label `Include <scene>`;
  persisted `source_excluded_scenes` still stores excluded names, empty = none excluded;
  demo `demo-source-exclusions-collapsed`, existing OBS demos expand it explicitly), summary
  separating stale saved exclusions from
  OBS totals e.g. `1 of 4 scenes excluded · 1 not in OBS` and stale-only `1 saved exclusion
  not in OBS` / `2 saved exclusions not in OBS`, offline/stale handling; Library "Add to…"
  placeholder is `No visible scene playlists` when playlists exist but all are excluded,
  still `No playlists yet` when none). Audio tracks
  were removed in schema v9: `obs_source_audio_tracks` no longer exists (older v8 files
  carrying it load cleanly and the unknown field is dropped on next save); the app never
  calls `SetInputAudioTracks`/`GetInputAudioTracks` and the source keeps OBS defaults.
  Only non-excluded scenes whose playlist has songs are managed; automatic placement adds
  the source as soon as a playlist gets music and **keeps an existing placed source** when
  the playlist later becomes empty (it does not remove the active source from non-excluded
  scenes). Excluded scenes are never auto-changed/cleaned on route change/auto-started;
  they are hidden from the Scenes panel, Scene Playlist selection/panel and Library
  "Add to…" menu, play silent in the engine when OBS switches to them (save old position,
  fade/stop old voice with scene-transition semantics, clear playback bindings/active
  runtime, keep `live_scene` internally, never start the excluded playlist; while the live
  scene is excluded `live_playlist_id()` is `None`, so transport commands/media keys/tray/
  shortcuts cannot activate or retain its playlist and `Stop` leaves `playback.scene` unset;
  un-excluding the live scene reactivates per `on_enter`; unrelated settings edits do not
  reactivate), and the app's active resolved source is removed from them via
  `SyncAutoSources.excluded_scenes` (filtered to current OBS scenes in OBS order; stale
  names never sent) without creating/deleting inputs (failures collected as `ok: false`
  and set `cleanup_failed: true`). On natural triggers the engine sends
  `ObsCommand::SyncAutoSources { generation, route, target_scenes, cleanup_scenes,
  cleanup_sources, excluded_scenes }` (deduped by signature incl. filtered exclusions and
  plugin readiness/`plugin_kind_available`; on the plugin route sync waits for the first
  `PluginKindObserved` or Connected handshake, whichever comes first, and pins the kind
  component out of the signature while the link is Connected, so initial connect sends one
  sync; monotonic generation; stale `AutoSourcesSynced` ignored and superseded queued syncs
  skipped by the worker). On success all scenes in the sent request's `target_scenes` are
  optimistically marked present (not just `added_scenes`; disabled items keep their flag)
  to avoid a redundant poll-triggered third sync on reconnects/satisfied layouts; auto-start
  still uses only genuinely `added_scenes` and poll-reported missing scenes still resend.
  While auto management is ON the full sync carries the excluded list; while OFF
  and exclusions exist the engine sends a cleanup-only sync (empty target/cleanup/cleanup
  sources + excluded list) so exclusion still removes the active source without placing
  it anywhere; with OFF and no exclusions it sends nothing. Pending cleanup keeps exact
  `CleanupSource { route, name }` entries (bounded 8, deduped, never active route+name; no
  plugin fallback and never touching the resolved active source):
  route changes and `obs_source_name` renames queue old exact names for both routes, rapid
  changes accumulate, returning to a route cancels its pending cleanup; cleanup runs once
  the active source is ensured or no longer needed (runs even with empty targets without
  creating inputs), verifies kind via `GetInputList`, never deletes inputs, missing input
  is confirmed no-op, wrong-kind left alone; cleanup failures (including excluded-scene
  cleanup failures) return `ok: false` with `cleanup_failed: true`, keep pending cleanup
  entries, clear the signature, dedupe repeated identical warn logs, keep the deduped warning/error, and arm
  an automatic retry after ~3 s (`AUTO_SYNC_CLEANUP_RETRY`, cleared on success/route/name
  change/disconnect/suppression/invalidation). Limitation: stale inactive-route/
  old-name items in scenes excluded at cleanup time (or appearing later) are not
  retroactively cleaned after confirmation (excluded cleanup applies the active resolved
  source to current OBS excluded scenes). With the plugin route the worker requires the
  plugin kind in `GetInputKindList` (missing plugin or wrong-kind collision on the exact
  derived name → `ok: false`, no modifications and no cleanup) and uses the unified
  resolution: exact derived name wins when present, else reuses the alphabetically first
  existing plugin-kind input; creates the derived-name input only in a target scene when
  none exists (nothing when `target_scenes` is empty); cable remains exact-name only. Sets
  monitor NONE best effort, adds an enabled top-level scene item only where missing
  (existing/disabled items left alone — never re-enables — never duplicates). Emits
  `AutoSourcesSynced { generation, route, ok, changed, added_scenes, removed_scenes,
  cleanup_failed, message }` (log only). Auto-sync failure sets runtime
  `ObsState.auto_source_error` and posts one deduped Warning per distinct message (cleared
  on success, auto off/toggle, route change, reconnect, successful setup); auto-start runs
  only when the source was added to the live scene while playback is `Stopped` (not
  `Paused`), the playlist is non-empty/not paused, the scene is not excluded, and not
  after a manual Stop (`manual_stopped`). A successful manual Remove sets
  `auto_source_suppressed = true` (pauses automatic placement/cleanup until Setup click /
  successful setup, route change, auto-management toggle, or disconnect/reconnect; card
  shows paused hint; confirm dialog notes it). After an `ok` manual `RemoveSource` the
  worker drains queued commands into deferred and skips/drops queued `SyncAutoSources`
  (one `AutoSourcesSynced { ok: true, changed: false, skipped... }` per dropped sync), and
  engine `Command::RemoveObsSource` calls `invalidate_sync_requests()` immediately so
  in-flight sync cannot rewrite presence. `WatchSource` uses the route resolution, caches
  the resolved input name and forces a fresh presence scan if it changes; it polls while
  connected (1.5 s
  input presence; scene-item presence scan on first poll / route or scene change / every
  4th poll ≈ 6 s; 2 s overall poll budget aborting remaining scans on first failure;
  750 ms per request; cached scene list; no polling disconnected; survives reconnect and
  re-sent on `Connected`) and emits `SourceObserved { route, source_found,
  present_scenes, disabled_scenes }` on change; engine updates runtime-only
  `ObsState.source_presence` and clears excluded scenes reported removed. Top-level scene
  items only; OBS group children are not seen or changed.
  `SetupResult` goes through the engine notice/toast path (Success on ok, Warning on
  failure) in addition to `obs.setup_message`/log; Settings → OBS shows `obs.setup_message`
  in the source/setup area and disables **Set up OBS source** while OBS is offline
  (`OBS is offline — reconnect first`), and Done derives from live presence (plus
  successful manual setup) so it persists across restart/reconnect. `obs.setup_message` is
  cleared on route change, OBS disconnect and fresh connect/session (SetupResult notices
  remain Success/Warning).
- **Version & compatibility:** app and plugin are **version 0.1.0, protocol 1**. The plugin's
  spoken `HELLO` version is the version truth; there are no SHA-256/manifest/hash checks.
  Equal version = current; older spoken version/protocol = outdated (AUDIO refused); newer
  protocol-1 plugin = compatible and kept (never downgraded); other protocol = incompatible
  (AUDIO refused, app update advised). UI messages: protocol mismatch `Plugin protocol {p}
  is incompatible — update Obs Music Manager.` (or `Plugin protocol unknown is incompatible
  — update Obs Music Manager.`); unrecognised/empty protocol-1 version `Plugin reports an
  unrecognised version — reinstall or update the plugin.` UI reuses
  `crate::plugin::PROTOCOL_VERSION` and `compare_spoken_version`.
- **Manual trigger only (no auto-install/auto-upgrade):** discovery, install, upgrade and
  uninstall start only from a click in Settings → OBS:
  - **Install plugin / Update plugin / Reinstall plugin** (label follows state; `NoHandshake` shows **Reinstall plugin**, non-primary when not actionable; incompatible guidance is `Update the app, or uninstall and reinstall the plugin`) — discovery (running OBS, registry, default
    `%ProgramFiles%\obs-studio`, saved folder), validate OBS 33+ and bundled payload, clean
    legacy owned copies, stage/apply/rollback. With OBS running connected and idle it may
    gracefully close (WM_CLOSE, wait ≤15 s; never force-killed) and relaunch OBS; while OBS is
    streaming/recording the update is deferred until an explicit **Restart OBS now** click.
  - **Choose OBS folder…** — pick a portable/custom OBS folder (validated; persisted as
    `settings.obs_install_path`). An invalid/rejected folder stays visible in
    `selected_obs_path` with `state = Error` and `detail = "Invalid OBS folder: <path> —
    <reason>"` across scans/context until changed or cleared; the UI marks it `(not valid)`
    and offers **Use automatic discovery** (`SetObsInstallPath(None)`). A valid/cleared folder
    resets automatic-apply blocking. In the invalid state Install is disabled with
    use-automatic/choose-valid guidance; an explicit Install plugin / Update plugin click after clearing uses the
    discovered/previous valid target (clears the stale path-error override and does not keep
    showing `Invalid OBS folder`).
  - **Uninstall plugin** — asks for confirmation; removes only owned plugin files, staging
    and legacy copies; OBS scenes/sources/config are untouched. The regular ProgramData
    target is always included in `PluginInstallView.targets` when its DLL exists (even with
    no supported OBS discovered), so leftover ProgramData files can be cleaned up and
    Uninstall is enabled for a present target even with an empty OBS list.
  Nothing installs or upgrades because OBS is detected, the app starts, the route changes or
  an old handshake appears. Staged/deferred actions are recorded in
  `<config>/plugin-pending.json` (`{ "action": "install"|"upgrade"|"uninstall", "version":
  "0.1.0" }`, written atomically; `version` is required and must equal `0.1.0`; a corrupt,
  version-mismatched or unknown-action marker is ignored, removed once and logged; scheduling
  a pending Uninstall clears staging so a superseded install cannot apply later). At app
  startup, when OBS exits, or via **Restart OBS now** the worker only auto-applies the action
  recorded in that marker, and only directly **when no elevation is needed** (staged
  install/upgrade, or pending uninstall cleanup — even when no supported OBS install is
  found); it never triggers a UAC prompt automatically — if access is denied the pending
  state, marker and staging stay in place with `NeedsElevation` until you click **Install /
  Upgrade plugin for OBS** or **Restart OBS now**. `NeedsElevation` guidance is action-aware:
  pending Uninstall → **Uninstall plugin** (or **Restart OBS now** if enabled); pending
  Install/Upgrade → Install/Upgrade wording; pending None → generic retry the action you
  clicked (never auto-finishes). **Restart OBS now** is enabled for a pending action even
  while OBS is offline (worker applies/completes the pending change, elevation if needed),
  blocked while `Working` or while OBS is connected and streaming/recording, and hidden while
  `Working` (including `Working`+pending). Duplicate queued explicit action commands
  (Install/Upgrade/Restart/Uninstall) are coalesced after an explicit action (no double OBS
  close/relaunch or spurious toasts). There is no `plugin_auto_install` setting.
  A files-present install awaiting the handshake shows the exact detail `Plugin files are
  installed — click Set up OBS source to add it (or restart OBS to load the plugin).`
  (NoHandshake suppresses the inline note; link/detail already guide to Set up OBS source.)
- **Install locations:**
  - Regular OBS 33+: `C:\ProgramData\obs-studio\plugins\obs-music-manager\`
    (`obs-music-manager.dll`, `LICENSE`, `README.txt`).
  - Portable OBS: `<OBS folder>\plugins\obs-music-manager\`.
  - Staging: `config/plugin-staging/0.1.0/`; backups during apply/upgrade:
    `config/plugin-backup/`; pending-action marker `config/plugin-pending.json`; helper log
    `config/plugin-helper.log`; staging, backups, marker and log are app-owned runtime data
    under the app's config dir.
  - Legacy owned locations (`<OBS folder>\obs-plugins\64bit\obs-music-manager.dll`,
    `<OBS folder>\data\obs-plugins\obs-music-manager\`, and the OBS 28–33 legacy ProgramData
    paths) are cleaned only by exact owned names.
- **UAC helper:** writing into ProgramData/Program Files may launch the app elevated as
  `obs-music-manager.exe --plugin-helper <install|upgrade|uninstall> <obs-folder> <payload-dir>
  [config-dir]`, dispatched at the very start of `main` before core/UI/single-instance. The app
  always passes its config dir as the optional 4th argument so the elevated helper's log,
  backups and staging validation use the app's config dir even when `OMM_CONFIG_DIR` is
  custom; a relative `OMM_CONFIG_DIR` (and helper default config dir) is absolutized/
  normalized so the elevated helper gets an absolute path; the manual 3-argument form still
  works using the default config dir. The config dir
  is validated (absolute, no `..`, no reparse) like the other paths. The helper re-validates
  the fixed operation, OBS 33+ folder, payload folder and allowed targets itself (no hash
  checks). Windows argument quoting doubles trailing backslashes in paths/roots (e.g. config
  dir `C:\cfg\`). Elevated `uninstall` ignores and does not require the bundled payload folder
  (root/target/reparse validation is kept). Only a cancelled UAC prompt is `NeedsElevation`;
  helper validation or I/O failures surface as `Error` with the helper log path
  (`config/plugin-helper.log`).
- **Payload:** the app release zip ships the payload in a `plugin\` folder beside the exe
  containing exactly `obs-music-manager.dll`, `LICENSE` and `README.txt` (golden copy:
  `plugin/README.md` → `plugin\README.txt`). The app refuses extra/missing/empty files.

## Release payload layouts

- App release zip `obs-music-manager-<version>-windows-x64.zip`:
  - `obs-music-manager.exe`
  - `README.md`
  - `THIRD_PARTY_NOTICES.md`
  - `plugin\obs-music-manager.dll`
  - `plugin\LICENSE`
  - `plugin\README.txt`
- Standalone plugin zip `obs-music-manager-plugin-<version>.zip`:
  - `obs-music-manager\obs-music-manager.dll`
  - `obs-music-manager\LICENSE`
  - `obs-music-manager\README.txt`

  Extract that zip into `C:\ProgramData\obs-studio\plugins\` (regular OBS) or
  `<OBS folder>\plugins\` (portable OBS) to get the installed layout above. The release
  workflow builds the DLL, runs CTest and creates both assets;
  `scripts\package-release.ps1` does the packaging (also runnable locally).

## Plugin behavior (Phase 0 core, still current)

- Registers the audio-only input source **Obs Music Manager (Direct)**
  (id `obs_music_manager_source`).
- Connects as a named-pipe client to `\\.\pipe\obs-music-manager-audio-v1`.
- Speaks protocol v1: `HELLO` (its own `plugin_version` `0.1.0` and `protocol 1`), `STATE`,
  `AUDIO`, `CREDIT`, `STATUS`, `PING`/`PONG`.
- `AUDIO` payload is **3860 bytes** (20-byte header + 960 f32 interleaved stereo samples =
  480 frames, 10 ms). The plugin buffers packets into an 8-packet ring and outputs 48 kHz
  stereo f32 **planar** audio to OBS at a 100 Hz grid via `obs_source_output_audio`. Prefill
  is 2 packets (20 ms); underrun outputs silence.
- Playout timestamps come from a resynchronizable 100 Hz `next_tick` clock fed by a fresh
  monotonic reading after each wait: a stall over 20 ms resyncs the grid to real time so
  later timestamps do not lag permanently. The playout wait uses a high-resolution
  waitable timer (with a documented coarse-sleep fallback) instead of a busy-wait loop.
- Pipe handles are closed only after all threads release the connection: writer failures
  and teardown cancel pending overlapped I/O without closing a handle under a pending
  read, then stop signals + thread joins finish before the handle closes.
- Reconnects every 500 ms / 1 s when the app/pipe is absent.
- Shows version, connection, buffer, underrun/overflow status in source Properties.
- Uses overlapped Windows named-pipe I/O so reading and writing run concurrently.
- Logs connect/disconnect transitions, mismatches and protocol errors via `blog` (once per
  reason; never logs audio samples). Refuses/warns on OBS major < 33.

`plugin-tone.exe` remains a Phase 0 host-side test client (no OBS headers): it opens the
named-pipe server, performs the app side of the handshake (sends app `HELLO` first, then
requires the plugin `HELLO`), and streams a 440 Hz stereo tone at 100 packets/s for the
requested number of seconds (default 15, up to 300). A concurrent reader drains and
validates the plugin's `HELLO`/`CREDIT`/`STATUS`/`PONG`/`ERROR` frames; `CREDIT` frames
provide flow control so long runs do not fill the plugin's outbound pipe buffer. It sends
one `PING` and requires at least one `PONG` with the matching nonce: a missing `PONG` or a
nonce mismatch fails with a non-zero exit. It also fails clearly on a missing or invalid
`HELLO`, plugin `ERROR`, malformed frame, flow-control timeout, or write failure, and
prints credit/status/PONG counts at the end. Shutdown cancels and drains the pending
overlapped read, joins the reader, then closes the pipe handle.

## Handshake order (app-first)

The app owns the pipe and the plugin connects to it, so the handshake is strictly
app-first:

1. The **app** creates the named-pipe server `\\.\pipe\obs-music-manager-audio-v1`
   (one connection) and **must send its app `HELLO` first**.
2. The **plugin** connects as the named-pipe client, waits for the first app frame
   and **rejects any first frame that is not `HELLO`** (logs `first app frame was
   not HELLO`, resets the ring and reconnects).
3. After receiving and validating the app `HELLO`, the plugin sends its own
   `HELLO`, the initial `CREDIT(8)` (the ring capacity) and periodic `STATUS`
   frames (~1 Hz), then `AUDIO`/`CREDIT` frames as playback proceeds.
4. The app sends `PING`; the plugin replies `PONG` with the same nonce. The host
   tone client requires at least one matching `PONG` before reporting success.

Do not make the app wait for the plugin `HELLO` before sending its own `HELLO`:
both sides would wait forever (the plugin does not send anything until it has
accepted the app `HELLO`).

## Layout / testable units

- `src/plugin.cpp` — OBS source, named-pipe receiver/writer threads, playout loop.
- `src/protocol.h` — pure C++17 protocol v1 framing, `HELLO`/`STATE`/`AUDIO`/`CREDIT`/
  `STATUS`/nonce codecs and validation (shared by plugin, tone client and tests).
- `src/ring.h` — pure jitter ring with overflow-drop-oldest, 2-packet prefill and
  underrun policy.
- `src/playout.h` — pure 100 Hz `PlayoutClock` with stall resync.
- `tests/plugin_tests.cpp` — host unit tests (`plugin-tests.exe`, run via CTest) covering
  frame roundtrip and bad magic/protocol/oversize rejection, `HELLO`/`STATE`/`AUDIO`
  validation (including non-finite sample sanitization), ring overflow/prefill/underrun,
  and playout timestamp cadence + stall resync.
- `tests/pipe_integration_tests.cpp` — Windows host integration test
  (`plugin-pipe-tests.exe`, run via CTest, needs no OBS): launches `plugin-tone.exe`
  on a private `OMM_PIPE_NAME` pipe and acts as the mock plugin client. Verifies the
  app-first `HELLO` handshake, plugin `HELLO`/`CREDIT`, `STATE`, `PING`/`PONG` and
  per-packet credit flow (valid run exits 0), and that a missing `PONG`, a wrong
  `PONG` nonce or a plugin `ERROR` makes `plugin-tone.exe` exit non-zero.
- `tools/tone_client.cpp` — `plugin-tone.exe`, the flow-controlled test client.

## Build

Prerequisites for the full plugin: OBS Studio 33+ installed (default
`C:\Program Files\obs-studio`), Visual Studio 2022 with the C++ desktop workload, CMake
(bundled with VS), Git.

```powershell
powershell -ExecutionPolicy Bypass -File plugin\build.ps1
```

`build.ps1` sparse-clones the OBS 33.0.3 `libobs` headers, generates `obs.lib` from the
installed `obs.dll`, builds with CMake into a temporary folder (default
`%TEMP%\omm-plugin-build\cmake-build`) and runs the host tests with CTest. Override with:

```powershell
plugin\build.ps1 -ObsDir "C:\Program Files\obs-studio" -BuildDir "C:\temp\omm-plugin-build"
```

Host-only build (no OBS install/headers; builds `plugin-tests`, `plugin-pipe-tests` and
`plugin-tone` and runs CTest):

```powershell
plugin\build.ps1 -HostTestsOnly -BuildDir "C:\temp\omm-plugin-host"
```

CI and release builds use the compile/link check without an OBS install:
`-StubObsImportLib` sparse-clones the OBS 33.0.3 headers and generates a stub `obs.lib`
from the libobs symbols the plugin imports, then builds the DLL, tone client and tests
and runs CTest. Local release-build verification can still use the installed `obs.dll`
(default invocation).

Outputs (inside `<BuildDir>\cmake-build`):

- `layout\obs-music-manager\obs-music-manager.dll` — OBS 33 plugin payload used by the
  release packaging (the release workflow also checks `PLUGIN_VERSION` matches
  `src/plugin/protocol.rs`)
- `bin\Release\obs-music-manager.dll` — the same plugin DLL
- `bin\Release\plugin-tone.exe` — test tone client
- `bin\Release\plugin-tests.exe` — host protocol/ring/playout tests
- `bin\Release\plugin-pipe-tests.exe` — Windows named-pipe integration test for `plugin-tone`

Manual CMake build after preparing `OBS_INCLUDE_DIR` (OBS 33 `libobs` headers including
`obs.h`/`obs-module.h`) and `OBS_IMPORT_LIB` (import library generated from `obs.dll`):

```powershell
cmake -S plugin -B $env:TEMP\omm-plugin-build\cmake-build -G "Visual Studio 17 2022" -A x64 `
  -DOBS_INCLUDE_DIR=C:\path\to\obs-studio\libobs `
  -DOBS_IMPORT_LIB=C:\path\to\obs.lib
cmake --build $env:TEMP\omm-plugin-build\cmake-build --config Release
ctest --test-dir $env:TEMP\omm-plugin-build\cmake-build -C Release --output-on-failure
```

Pass `-DOMM_BUILD_OBS_PLUGIN=OFF` to build only `plugin-tone`, `plugin-tests` and
`plugin-pipe-tests` without OBS headers/import library. CI runs the host tests, the
pipe integration test and the full plugin compile/link check in a separate `plugin`
job in `.github/workflows/ci.yml`; the release workflow builds the same DLL and packages
both release zips.

The pipe integration test sets `OMM_PIPE_NAME` for its child `plugin-tone.exe` so it
uses a private per-run pipe name and can run alongside a live OBS instance. Manual
`plugin-tone.exe` runs keep the default pipe
`\\.\pipe\obs-music-manager-audio-v1` unless `OMM_PIPE_NAME` is set.

## Install

Prefer the app-managed flow: **Settings → OBS → Install plugin** (or Update / Reinstall plugin)
(explicit click only), with **Choose OBS folder…** for portable/custom OBS and
**Uninstall plugin** (confirmed) to remove it. Keep OBS 33+ x64.

Manual fallback (close OBS first so the DLL is not loaded):

- **Regular OBS 33+:** copy `obs-music-manager.dll`, `LICENSE` and `README.txt` into
  `C:\ProgramData\obs-studio\plugins\obs-music-manager\` (or extract
  `obs-music-manager-plugin-<version>.zip` into
  `C:\ProgramData\obs-studio\plugins\`).
- **Portable OBS:** copy the same three files into
  `<OBS portable folder>\plugins\obs-music-manager\` (or extract the standalone zip into
  `<OBS portable folder>\plugins\`).

Do not copy the DLL into legacy `obs-plugins\64bit` or ProgramData `bin\64bit` paths;
OBS 33+ loads plugins from the `plugins\<module>` layout. Restart OBS after copying.

## Test end-to-end

1. Restart OBS so it loads the plugin.
2. Add source **Obs Music Manager (Direct)** to a scene (or let the app's
   **Set up OBS source** create/reuse it on the plugin route).
3. Run the test client:
   ```powershell
   plugin-tone.exe 10
   ```
   It waits for the OBS plugin to connect, sends the app `HELLO` first, requires
   the plugin handshake `HELLO`, prints version/status, and streams a 440 Hz tone
   for 10 seconds while draining plugin frames (reports credits/status/PONGs). It
   must receive a matching `PONG` for its `PING` or it exits non-zero. Long
   durations (`plugin-tone.exe 60` … `300`) are supported.
4. In OBS, record or use *Monitor and Output*; verify the source meter moves / the
   recording contains the 440 Hz tone. With the app on the plugin route, use OBS's
   Audio Mixer/recording with the app playing (no cable/default-device signal).

## Verification history

**Phase 0 (2026-12-22):** on portable OBS 33.0.3, the plugin loaded and registered the
source; the test client handshake reported `plugin 0.1.0, protocol 1, OBS 33.0.3`; a 6 s
OBS recording contained a 440 Hz tone (mean −15.1 dB / max −11.4 dB, peak ~0.27
full-scale). No WASAPI render endpoint or VB-Cable path was used by the plugin or test
client. Plugin-internal handshake→first-output latency measured 26 ms.

**Phase 0 hardening:** pure `protocol.h`/`ring.h`/`playout.h` helpers, 1175-check host
tests (`plugin_tests`) and 4-scenario pipe integration test (`plugin_pipe_tests`), CTest
runs 2 tests; app-first handshake; `plugin-tone` requires a matching `PONG`; stub-OBS CI
build verified.

**Phases 1–4 (2026-12-23):** app-side named-pipe server/link, `PluginSink`, route
switching, OBS plugin source setup, manual-trigger installer worker (`plugin-pending.json`
marker, payload exception on elevated uninstall, helper log) + UAC helper, Settings → OBS
UI (invalid-folder `(not valid)` + **Use automatic discovery**) and Help, schema v7 fields,
release workflow packaging both zips; **2026-12-26 follow-up:** schema v8 default route
`obs_plugin` (pre-v7 migrates to `cable`), blended Settings → OBS wizard/tab, automatic
source management, Remove source, 11 built-ins + Theme maker (OBS audio tracks 1–6 and
two-way sync landed then and were later removed in schema v9). **Bugfix + speedup pass
33a5f60 (state at that time):** suppression after manual Remove, deduped auto-sync error,
pending cleanup/generation guards, leaner watch polling, no stats-only repaints, Theme
maker/UI fixes; `cargo test --lib` 791 passed / 5 ignored; UI smoke **69 scenes / 138
runs** (all pass); release idle hidden tray 15.69 MB WorkingSet64 / ~0% CPU, visible
window 48.96 MB WorkingSet64 / 19.35 MB private / ~0.033% all-core CPU (OBS disconnected;
connected-idle expected near 0%). **Audio-track removal / periodic health / exclusions
pass (2026-12-29):** schema v9 removed `obs_source_audio_tracks` and all track controls/
RPCs (older v8 files load, field dropped next save); periodic detect-and-guide health
(installer `HEALTH_POLL_MS = 2000`, OBS `GetInputKindList` probe every 2 s →
`PluginKindObserved` → runtime `plugin_kind_available`; manual install/UAC unchanged);
coherent plugin health UI/status (`Loaded in OBS — waiting for a source`), plugin setup
step done via healthy handshake + ready files OR OBS loaded plugin kind + ready files,
reworked Plugin details status block/chips/Show-Hide install details + Uninstall row;
split Automatic source management and Scene exclusions cards; excluded scenes hidden
(Scenes/Scene Playlist/Library Add to…), silent, and active source removed from them
(`SyncAutoSources.excluded_scenes`, cleanup-only sync when auto off); automatic placement
keeps an existing placed source when a playlist becomes empty. **Blind-review fixes in the
same 2026-12-29 pass:** excluded live scene `live_playlist_id()` is `None` so transport/
media keys/tray/shortcuts no-op (`Stop` leaves `playback.scene` unset); plugin-route
auto-sync waits for first `PluginKindObserved` or Connected handshake (kind pinned out of
the signature while Connected) so initial connect sends one sync; successful sync
optimistically marks all sent `target_scenes` present (auto-start still only genuinely
`added_scenes`; poll-reported missing scenes resend); cleanup/excluded-cleanup failures set
`cleanup_failed`, clear the signature, dedupe repeated identical warn logs and arm an
automatic ~3 s retry (`AUTO_SYNC_CLEANUP_RETRY`, cleared on success/route/name change/
disconnect/suppression/invalidation); repeated identical `Disconnected` retries no longer
send installer context/`Scan` (only `was_connected || reason_changed`); installer health
tick keeps read-only checks while pending is blocked on `NeedsElevation` and `rescan()`
updates `obs_running_last`; healthy current handshake with no pending action overrides
lagging discovery (`Missing`/`NoHandshake`/`Outdated`) for plugin step/Done `Connected`/
Continue while Files chip stays `Files: installed`; `NoHandshake` label `Reinstall plugin`
(non-primary when not actionable), incompatible guidance `Update the app, or uninstall and
reinstall the plugin`; exclusions summary separates stale saved exclusions (`1 of 4 scenes
excluded · 1 not in OBS`; stale-only `1 saved exclusion not in OBS` / `2 saved exclusions
not in OBS`) and Library Add-to… placeholder is `No visible scene playlists` when all
playlists are excluded; `fix_selected_scene` once per poll (borrowing, no per-poll
allocation), `scene_has_songs` from `scene_track_count > 0`, Help places exclusions in the
`Scene exclusions` card under Manage & details. `cargo test --lib` **812
passed / 5 ignored**, UI smoke **70 scenes / 140 runs** all pass (removed
`demo-audio-tracks-empty`; added `demo-excluded-main`, `demo-plugin-loaded-waiting`),
fmt/clippy clean; release idle not re-measured on this build yet. **Unified source
resolution / lean OBS UI / Include exclusions pass (2026-12-29, final):** plugin-route
source resolution unified across SetupSource/RemoveSource/SyncAutoSources/WatchSource
(exact derived name wins, else alphabetically first plugin-kind input reused; cable exact;
remove messages name the resolved input; pending cleanup exact/no fallback); worker drops
queued `SyncAutoSources` after an ok remove (one skipped `AutoSourcesSynced` each) and
engine `RemoveObsSource` invalidates sync requests immediately; `WatchSource` caches the
resolved name; tests cover legacy name remove/watch/auto-sync, exact-name precedence,
wrong-kind derived collision sync, queued sync races and engine invalidation; OBS UI lean
hierarchy (plugin details/wizard Step 3 secondary content behind collapsed `Show details`/
`Hide details`, lean Done summary, Scene exclusions collapsed with Include switches).
Gates: `cargo test --lib` **822 passed, 0 failed, 5 ignored**, `tests/mvp_flow.rs` 1
passed / 1 ignored, doc tests 0, UI smoke **72 scenes / 144 runs** all pass (added
`demo-wizard-install-details`, `demo-source-exclusions-collapsed`), fmt/clippy clean;
release idle not re-measured on this build yet. Local stub-OBS plugin
build verified with CTest 2/2
(`plugin_tests`, `plugin_pipe_tests`); UI smoke at F-01 was 35 scenes / 70 runs
(`scripts/ui-smoke.ps1`; latest verified run in `plan.md`), including the plugin/OBS demo
scenes. Critic rounds 3–5 fixes: optional helper `[config-dir]` (app passes its config dir;
relative `OMM_CONFIG_DIR` absolutized), pending-marker version/action validation and
one-time cleanup logging, `RestartObs` can finish a pending uninstall without a supported
OBS install, initial OBS activity query before `Connected` with 500 ms polling,
pause-during-crossfade base-offset restart, device-change no-op on plugin route, server
degrade-to-Error, quiet-period rejected-handshake reset (1.5 s default, valid handshake
overrides), main-screen plugin link chip/status only for non-Connected links (no
no-audio-flow/idle arm; hit height ≥24 px, single click instruction) + link
loss/reconnect/route-switch notices, `SetupResult` toasts + setup message in status card
cleared on route change/disconnect/fresh session, disconnected field order/invalid-folder
inline first-viewport remediation, `Bundled plugin v0.1.0` copy, `PROTOCOL_VERSION` reuse +
exact protocol/unrecognised-version messages, coalesced explicit commands and
trailing-backslash helper quoting, action-aware NeedsElevation + Restart OBS now enabled
offline for pending (hidden while Working), ProgramData target always in install targets
(Uninstall works with empty OBS list), fixture accuracy (`demo-settings` clean first-run,
`demo-setup-message` coherent plugin route, `demo-plugin-working` pending Upgrade hides
Restart OBS now), voice-token position root fix (mixer current_voice_token replaces
deadline heuristic). Real portable OBS 33.0.3 E2E: plugin 0.1.0/protocol 1 handshake, 440 Hz
tone recorded (mean −31.0 dB, 440.0 Hz, no silence), VB-Cable capture silent, and helper
install/idempotent re-run/uninstall/reconnect passed. Remaining manual checks (~1 h soak,
release-build budget measurements, latency p95, real UAC prompt, SetupSource real-UI click)
are tracked in `docs/BACKLOG.md` §5.12 Phase 4.

## Limitations

- Windows x64 and OBS Studio 33+ only (one active OBS connection/client; plugin protocol 1).
- No auto-install/auto-upgrade: only the Settings → OBS button (or a manual copy) starts an
  install/upgrade; nothing changes because OBS is detected, the app starts, the route
  switches or an old plugin speaks. A staged/deferred action is remembered in
  `config/plugin-pending.json` and may complete at startup/OBS exit only directly without
  elevation (never auto-UAC); denied access stays pending/`NeedsElevation` until an explicit
  click.
- The OBS plugin route is the default on fresh installs since schema v8 (2026-12-26;
  current schema is v9; pre-v7 settings migrate to VB-Cable, explicit v7+ values stay).
  VB-Cable remains an optional explicit route; there is no silent fallback between routes,
  and UAC prompts are only shown when needed for ProgramData/Program Files.
- Periodic health checks are detect-and-guide only: they never install, update, uninstall,
  restart, elevate or write anything; all those actions stay explicit manual clicks.
- Automatic source management only touches top-level scene items of the active route's
  resolved source (plugin: exact derived name else existing plugin-kind input, legacy
  names included; cable: exact name) and never installs the plugin; items inside OBS groups
  are left alone.
- Audio only (PCM, no video/telemetry); legacy/duplicate cleanup removes only exact
  app-owned plugin names, never other plugins or OBS scenes/config.

## License

GPL-2.0-or-later (same license family as OBS Studio/libobs). See `LICENSE`.
The rest of Obs Music Manager remains MIT. Shipped as a separate `plugin\` payload folder
beside the MIT app exe and as a standalone plugin zip, never linked into the app exe.
