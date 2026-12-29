# AGENTS.md - Obs Music Manager

Windows tray app (`obs-music-manager`, Rust + Rune UI pinned to a git rev in `Cargo.toml`):
follows the OBS program scene over obs-websocket and plays that scene's playlist into one OBS
source. Fresh installs default to the **OBS plugin (direct)** route (`audio_route = obs_plugin`):
48 kHz stereo PCM over a local named pipe to the separate C++17 GPL-2.0-or-later OBS plugin in
`plugin/` (not linked into the MIT app). VB-Cable (`cable`) is the optional route.

Start with `README.md`, `SPEC.md` (behaviour contract; section 1 budgets and section 10 settled
decisions are binding), `docs/BACKLOG.md` section 3 (feature playbook), `plugin/README.md`
before changing the plugin, and `themes/README.md`. `plan.md`, `context.md` and `F01_WORK.md`
are local/gitignored handoff files - never commit them. `docs/PLANNED_FEATURES_SPEC.md` is an
untracked local draft - leave it untracked.

## Rules

- **Orchestrate:** the main agent plans, writes briefs, reviews and integrates; sub-agents
  implement code/tests/docs. Give each sub-agent exact owned files; parallel agents must have
  disjoint files. Stop and report if a shared contract must change. The main agent edits
  coordination files (`plan.md`, `context.md`) and small integration fixes only when no
  sub-agent is available.
- **Public repo:** `https://github.com/Mantuoum/ObsMusicManager` (`master`). Published release:
  `v0.3.0` (`Cargo.toml` version `0.3.0`); the OBS plugin payload has its own version `0.1.0`.
  Never commit credentials, runtime `config/`, `config/tools/yt-dlp.exe`, `config/covers/`, built DLLs/zips,
  media or logs. Push/tag/release only when the user explicitly asks. A release tag `v*` must
  equal the `Cargo.toml` version; `PLUGIN_VERSION` in `src/plugin/protocol.rs` and
  `plugin/src/plugin.cpp` must match (CI checks both).
- **Windows deletion:** use Python (`os.remove` / `shutil.rmtree`), never shell
  `rm`/`del`/`Remove-Item`. Don't run tree-wide `cargo fmt` while parallel agents edit.
- **Performance budgets are fixed** (`SPEC.md` 1.1): hidden idle <= 12 MB, window idle <= 20 MB,
  streaming <= 30 MB flat. Measure and record anything that may affect them in `plan.md` /
  `SPEC.md`.
- **New features** follow `docs/BACKLOG.md` section 3 and `SPEC.md`: data (`#[serde(default)]` +
  normalize + schema bump) -> core logic with unit tests -> commands/events -> Rune UI with a
  headless snapshot -> failure paths -> docs (`SPEC.md` for behaviour, README/Help for users) ->
  gates. Update `THIRD_PARTY_NOTICES.md` + About credits for new dependencies/tools (`plugin/`
  is separate GPL-2.0-or-later; yt-dlp is external, never bundled).
- **Never touch `review/config/`** (the user's real settings/library/playlists) or launch/kill
  the `review\` exe while they are testing (single-instance focuses their window). `review/` is
  gitignored.

## Commands & gotchas

- Build `cargo build` (debug; includes Rune's headless CLI). First build compiles Rune from the
  pinned git rev: 5-15+ minutes - don't kill it. Release `cargo build --release` (~3-4 min
  incremental; thin LTO, 1 codegen unit, stripped, panic abort).
- Gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --lib`
  (live YouTube tests are ignored), `cargo test --doc`. `cargo test --test mvp_flow` needs
  VB-Audio Virtual Cable and plays real audio through it against a mock OBS server; CI only
  compiles it with `cargo test --test mvp_flow --no-run`.
- Focused tests: `cargo test audio::`, `source::`, `obs::`, `core::`, `storage::`, `plugin::`,
  `plugin::install::`. On-demand live tests: `cargo test --test mvp_flow -- --ignored --nocapture`;
  `cargo test --lib source:: -- --ignored --nocapture`.
- PowerShell can report exit code 1 for successful cargo commands (progress goes to stderr);
  trust output or use `cmd /c "cargo test > nul 2>&1 & echo %ERRORLEVEL%"`.
- **Headless UI** (debug exe): `target\debug\obs-music-manager.exe --scene demo-settings --size
  1280x800 --snap out.png --tree out.json` (`--list-scenes` lists fixtures; `demo*` scenes
  freeze `Snapshot::demo()`, normal runs follow the live core; snapshots are 2x on this 200% DPI
  PC). Never claim UI works without viewing a snapshot; never leave a GUI/test instance running.
- **UI smoke:** `powershell -ExecutionPolicy Bypass -File scripts\ui-smoke.ps1 [-Exe path]` runs
  every demo fixture at 1280x800 and 960x600 with a fresh temp `OMM_CONFIG_DIR`, checking
  non-empty PNGs and tree keys/visibility/text. Add fixtures and smoke assertions for new UI;
  update existing assertions when labels/keys change. Latest counts are in `plan.md` / README.
- **Review build:** `cargo build --release`, then copy `target\release\obs-music-manager.exe` to
  `review\obs-music-manager.exe`. Release builds use the Windows GUI subsystem (no console);
  debug keeps the console for logs. A running exe locks the file - wait for the user to close it
  or rename the old file rather than killing it.
- **OBS plugin build:** `powershell -ExecutionPolicy Bypass -File plugin\build.ps1` (VS2022 C++
  workload + CMake + Git + OBS 33+; builds in `%TEMP%\omm-plugin-build`, runs CTest
  `plugin_tests` + `plugin_pipe_tests`). Flags: `-HostTestsOnly` (no OBS SDK; host tests +
  `plugin-tone`), `-StubObsImportLib` (CI/release compile/link without OBS), `-ObsDir`,
  `-ObsSourceDir`, `-BuildDir`. DLL output:
  `<BuildDir>\cmake-build\layout\obs-music-manager\obs-music-manager.dll`. Never commit built
  DLLs/zips. Details in `plugin/README.md`.
- **Theme pack validator:** `python themes\validate_themes.py` (stdlib; schema/IDs + contrast).
- **Live probes (this PC only):** `cargo run --example audio_tone` (2 s 440 Hz sine to cable;
  exits instead of falling back to speakers if no cable). `python "C:\My files\Open code
  projects\temp\cable_probe.py" 3` (ffmpeg cable capture, prints AUDIBLE/SILENT).
  `python "C:\My files\Open code projects\temp\live_probe.py"
  target\release\obs-music-manager.exe` (mock obs-websocket on **127.0.0.1:4455** + real app +
  cable; flashes a window, plays a test tone, measures memory/CPU). Never run it while the user
  reviews/streams, and OBS must not be listening on 4455; stop leftover
  `obs-music-manager` processes if it dies (a running exe blocks `cargo build`).
- Local environment: OBS 33.0.3, VB-Audio Virtual Cable, yt-dlp and ffmpeg on PATH. Rune
  reference checkout if needed: `C:\My files\Open code projects\temp\rune-ref` (re-clone:
  `git clone --depth 1 --branch dev https://github.com/anomalyco/rune`).
- Keep verification baselines current: last full run is recorded in `plan.md` (currently 822
  lib passed / 0 failed / 5 ignored, `mvp_flow` 1 passed / 1 ignored, doc 0, UI smoke 72 scenes /
  144 runs, fmt/clippy clean). Release idle was not re-measured on this build; earlier baseline is
  labeled as previous-build measurements.

## Architecture & invariants

- **Entrypoints:** `src/main.rs` runs `plugin::install::helper_dispatch()` first for
  `--plugin-helper <install|upgrade|uninstall> <obs-folder> <payload-dir> [config-dir]` (exits
  before UI/single-instance), then `core::spawn_core()` -> `ui::run(handle)`.
- **`src/api.rs` is the only UI <-> core boundary.** UI sends `Command` via `CoreHandle::send`
  and renders `Arc<Snapshot>` (`Snapshot::demo()` is the headless fixture). Core must never
  depend on `ui`; UI must not touch audio/OBS/files - exceptions: `config/dock_layout.json`
  (synchronous atomic write/remove), lazy output-device listing (`audio::list_output_devices()`
  in task `omm-list-output-devices`), Rune native dialogs, and in-memory palette resolution
  from `api::BUILTIN_PALETTES`. Device Picker lists load lazily on opening Settings -> Audio or
  Refresh devices, never at startup (core still resolves cable render/capture endpoints once).
- **Core loop** (`src/core/`): engine thread owns state; crossbeam `select!` over commands,
  internal events and a **250 ms** tick; **500 ms** debounced atomic saves. Publish a snapshot
  only when visible state changes - stats-only `PluginEvent::Link`, unchanged `Activity` and
  stale/no-op events must not republish/repaint. Engine publishes `Snapshot.notice` + bounded
  `recent_notices` (latest 8, monotonic `seq`); UI shows each seq once as a queued toast.
  `Engine::bootstrap` publishes loaded settings on `StartupSettingsSlot` before workers/device
  enumeration; UI reads `CoreHandle::startup_settings(400 ms)` for `start_minimized`.
  `Command::Shutdown { ack }` flushes saves and stops voices/workers; UI `flush_and_shutdown`
  runs on real exits while hide/close-to-tray only saves layout and keeps playback; hiding calls
  `EmptyWorkingSet`. Workers: `omm-import`, `omm-durations`, `omm-devices`, `omm-yt-resolve`,
  `omm-cover`, `omm-ytdlp-install`, `omm-plugin-install`, preview pumps and the always-on plugin
  pipe server.
- **Playback** (`core/player.rs`, `core/playlists.rs`, `core/engine.rs`): stream-only - no
  whole-track decode or preload cache. One playlist per OBS scene, auto-created/named after the
  trimmed scene (no unbound state), empty = silence, `on_enter` fresh (default)/resume/restart.
  Shuffle bag never repeats the last track first across a cycle boundary when >1; ordered wraps.
  `paused` lives on the playlist and survives scene switches; Next/Prev/TogglePause clear it,
  Stop/Seek preserve it. Excluded live scene: `live_playlist_id()` is `None`, so transport,
  media keys/tray/shortcuts cannot activate or retain its playlist (`Stop` leaves
  `playback.scene` unset). Missing local files skip with log/warning; failed tracks warn and
  skip immediately (no fade) within a bounded limit, and all-failed publishes Error. OBS
  disconnect never cuts music; only a real scene change reactivates. Scene-switch crossfades
  (default 500 ms, 0-2000, Cut = instant); `pause_crossfade`/`track_crossfade` share that
  duration; fades are sequential. Outgoing decoder cancel tokens are deferred by fade ms + 50 ms
  `FADE_CANCEL_GUARD`, flushed immediately on Play/Stop/Cut/Seek/device change/error/shutdown/Drop.
- **Audio** (`src/audio/mod.rs` doc comment is authoritative): decoder -> bounded channel ->
  mixer -> 0.15 s ring -> WASAPI shared render (or plugin sink), 48 kHz stereo f32. Never fall
  back to speakers when a cable exists. Sinks in `src/audio/{sink.rs, plugin_sink.rs}`
  (`CableSink`, `PluginSink` 100 Hz/480-frame non-blocking pump). Link loss never stops playback,
  emits no `DeviceError` and never switches route. `SetAudioRoute` restarts the active voice at
  the crossfade-safe engine position on the new sink preserving pause/playlist (no `TrackEnded`,
  no crossfade; same route no-op); `SetDevice` on the plugin route only stores the cable
  endpoint without interrupting the plugin voice. Pausing during a crossfade drops the pending
  swap and loads a paused voice at the incoming base offset. Voice-token position
  (`AudioHandle::current_voice_token` + engine `swap_pending_for`/`elapsed_ms_for`) is the single
  source for UI position, Prev/Stop/Pause, saved resume and route/device switches. Library
  preview is a separate lazy mixer/source (`audio::spawn()`) with its own
  `preview_device`/`preview_volume` (default 0.5, Windows default device), preview voice tokens
  and `preview_audio_session` event tagging; it never touches OBS/cable or main playback and
  tears down after end/stop/error.
- **Routes & persisted data** (`src/api.rs`, `src/storage/mod.rs`): `SCHEMA_VERSION = 9`.
  Fresh settings use `AudioRoute::ObsPlugin`; pre-v7 files without `audio_route` migrate to
  `Cable`, explicit v7+ values stay; unknown/null maps to `ObsPlugin`; `Snapshot::demo()` and
  preview/tone mixers stay Cable. v6 added `output_device_selected`; v7 added `audio_route` +
  `obs_install_path`; v8 added `auto_manage_obs_source = true`, `source_excluded_scenes = []`;
  **v9 removed `obs_source_audio_tracks` completely** (older v8 files carrying it load cleanly
  and drop the field on next save). The app never calls `SetInputAudioTracks`/
  `GetInputAudioTracks`; the source keeps OBS default audio tracks. Files with
  `version > SCHEMA_VERSION` (v10+) are quarantined to `.corrupt` on load/save (never overwrite
  or rotate over `.bak`). Saves: atomic tmp -> rotate valid main to `.bak` -> rename; corrupt
  main -> `.corrupt` then `.bak`; normalize on load. Config dir is `<exe dir>/config` or
  `OMM_CONFIG_DIR`.
- **OBS worker** (`src/obs/`): hand-rolled obs-websocket v5 over blocking tungstenite; retries
  with backoff using the last `Connect` config. Commands/events documented in `src/obs/mod.rs`.
  Emits `Activity` before `Connected` (`Activity -> Connected -> Scenes`); activity polls every
  500 ms, timeout/generic failures retain last-known value, 204/`UnknownRequestType` disables
  that request and forces false. `Connected.version` is the **obs-websocket** version, not OBS
  Studio. `Disconnected` clears `obs.scenes`/`obs.current_scene` while playback/live scene
  continues. `SetupSource` is idempotent/route-aware: cable ensures `wasapi_input_capture` on
  CABLE Output (exact name only); plugin checks `GetInputKindList` and resolves the input:
  exact derived `obs_source_name(base, ObsPlugin)` wins when present (wrong-kind exact name is
  still a collision), else the alphabetically first existing `obs_music_manager_source` input
  is reused (legacy/custom names like `Obs Music Manager (Direct)` work everywhere). That
  plugin resolution is shared by SetupSource, RemoveSource, SyncAutoSources and
  WatchSource/presence; Remove messages name the resolved input; pending exact
  `CleanupSource { route, name }` entries never fall back and never touch the active resolved
  source. `WatchSource` caches the resolved name and forces a fresh presence scan if it changes.
  Monitor NONE; manual setup re-enables disabled items, automatic sync never does; never touches
  the other route's input or any audio-track selection. While connected the worker probes
  `GetInputKindList` right after connect + initial scene fetch and every 2 s
  (`PLUGIN_KIND_POLL_INTERVAL`), emitting `PluginKindObserved { available }` only on
  first probe/change; `UnknownRequestType` disables the probe for the session and emits false
  once; generic failures/timeouts are silent. `ObsState.plugin_kind_available: Option<bool>` is
  runtime-only (`None` unknown/disconnected), cleared on disconnect.
- **Automatic OBS source management & exclusions** (`src/core/auto_source.rs`,
  `src/core/engine.rs`, `src/obs/`, `src/ui/settings/source_management.rs`, `SPEC.md` for exact
  contract): default on; exact trimmed/case-sensitive excluded scenes are never
  auto-changed/cleaned/auto-started, hidden from Scenes/Scene Playlist/Library add menu (saved
  playlists stay; manage only in Settings exclusions), and silent on OBS switch (old position
  saved, old voice fades/stops with scene-transition semantics, bindings cleared, `live_scene`
  retained; unexcluding live scene reactivates per `on_enter`; unrelated edits never
  reactivate). Placement adds the source to non-excluded scenes when their playlist gets music
  and keeps an existing placed source when the playlist empties; never re-enables disabled
  items/duplicates; **top-level scene items only** (OBS group children untouched). Worker
  resolves the active source (plugin: exact derived `api::obs_source_name` (`"<base> (Direct)"`)
  else first plugin-kind input; cable exact `"<base>"`; default `Scene Music`); plugin route
  requires plugin kind or fails with no changes/cleanup; creates only in a target scene and
  nothing with empty targets. `SyncAutoSources` is sent only on a
  signature change (monotonic generation; signature includes filtered exclusions and plugin
  readiness; plugin route waits for first `PluginKindObserved` OR Connected handshake with kind
  pinned out while Connected to send one sync). Worker skips superseded queued syncs, removes
  active source top-level items from excluded scenes without creating/deleting inputs, reports
  `removed_scenes`/`changed`/failures, ignores excluded targets; engine drops removed excluded
  scenes from `source_presence`. Successful sync optimistically marks every sent target scene
  present (prevents poll-triggered third sync; actual missing scenes still resend; auto-start
  uses only genuinely `added_scenes`). Auto ON = full sync with exclusions; OFF + exclusions =
  cleanup-only sync; OFF + none = nothing. Pending exact `CleanupSource { route, name }` handles
  route changes/source renames (never delete inputs/foreign kinds). Cleanup failures set
  `cleanup_failed`, clear signature, keep deduped warning/error, dedupe identical warn logs,
  and arm `AUTO_SYNC_CLEANUP_RETRY` (~3 s). Auto-start only when sync added the source to the
  live scene while `Stopped`, playlist non-empty/not paused, scene not excluded,
  `manual_stopped` false. Manual `RemoveObsSource { route }` uses the same route resolution
  (plugin exact-derived-else-first-plugin-kind; cable exact name), names the resolved input,
  removes its top-level items in all scenes (incl. disabled/duplicates), never inputs; success
  suppresses automatic placement until Setup click/success, route change, auto toggle or
  reconnect. After an ok remove the worker drains queued commands and drops any
  `SyncAutoSources` (emitting one `AutoSourcesSynced { ok: true, changed: false, skipped… }`
  each), and the engine calls `invalidate_sync_requests()` immediately, so a manual removal is
  never re-added by an in-flight/older auto-sync. Runtime-only `ObsState.source_presence` drives status/reconcile. Watch polls
  connected only: input presence 1.5 s, scene scan first/changed/every 4th poll (~6 s), 2 s
  budget aborting on failure, re-sent on `Connected`, survives reconnect; no per-poll disk
  writes/dirtying. Settings -> OBS uses two separate cards (switch-only Automatic source
  management + Scene exclusions, collapsed by default behind a header toggle showing the
  summary count; expanded rows show per-scene status and Include switches where checked = scene
  included, off = excluded — `source_excluded_scenes` still stores excluded names). Exact UI
  keys/copy are asserted in `scripts/ui-smoke.ps1`.
- **OBS plugin app side & installer** (`src/plugin/`): always-on named-pipe server
  `\\.\pipe\obs-music-manager-audio-v1`. Constants `PROTOCOL_VERSION = 1`,
  `PLUGIN_VERSION = "0.1.0"` must stay in sync with `plugin/` (CI checks version). **Handshake
  is app-first:** server creates the pipe and sends app `HELLO` first; plugin validates it,
  replies `HELLO`/`CREDIT(8)`/`STATUS`, and answers `PING` with `PONG`; waiting for plugin
  `HELLO` first deadlocks. `AUDIO` payload is 3860 B (20-byte header + 960 f32). Spoken HELLO
  version is truth (no hashes/manifests). Rejected handshakes stay sticky for 1.5 s so a 1 s
  retrying plugin doesn't flicker `Listening`; server/thread spawn failure degrades to `Error`
  link + safe no-op. Installer (`src/plugin/install*`, worker `omm-plugin-install`) is
  **manual trigger only** - never auto-install/auto-upgrade from detection/startup/route change;
  no `plugin_auto_install` setting. Periodic health detection (`HEALTH_POLL_MS = 2000` idle
  poll) is detect-and-guide only: while OBS is closed only a cheap process check runs; OBS
  open/close transitions rescan discovery; while OBS runs it rebuilds the view cheaply (target
  DLL presence), emits `View` only on change, and never stages/applies/logs/notices/elevates/
  restarts/writes anything (keeps read-only checks while pending is blocked on
  `NeedsElevation`); `rescan()` updates `obs_running_last`. Engine handles `PluginKindObserved`
  (visible on change; retries auto-sync), resets on Connected/Disconnected, sends read-only
  `InstallCommand::Scan` on connect/disconnect only for a real transition
  (`was_connected || reason_changed`; not repeated identical `Disconnected` retries), and skips
  duplicate/unchanged `View` snapshots. Staged/deferred actions write atomic
  `<config>/plugin-pending.json` (`action` + required `version` `0.1.0`; corrupt/mismatch/
  unknown ignored and removed once); pending uninstall clears staging. Startup/OBS-exit/
  RestartObs auto-apply only honors the marker and never triggers UAC (denied stays pending +
  `NeedsElevation`); explicit duplicate commands are coalesced. Never force-kill OBS; only
  graceful `WM_CLOSE` (<= 15 s) from an explicit click while connected+idle; defer while
  streaming/recording. UAC helper `--plugin-helper <op> <obs-folder> <payload-dir>
  [config-dir]` re-validates roots and always receives the app config dir; elevated uninstall
  doesn't need payload; only UAC cancel is `NeedsElevation` (other helper failures are `Error`
  with log path). Invalid chosen OBS folder shows `(not valid)` + Use automatic discovery and
  blocks Install until fixed. Payload/target/staging layouts are in `plugin/README.md`. Plugin
  link state shows on the main transport chip + status bar when non-Connected; one Warning
  notice on Connected->unhealthy drop during active playback on the plugin route (and switching
  onto an unhealthy plugin route with active voice), Info on reconnect; link loss never stops
  playback. UI health precedence, exact labels and guidance copy are specified in `SPEC.md` and
  asserted by UI smoke - keep them aligned.
- **Sources / yt-dlp** (`src/source/`): Symphonia has **no Opus decoder** - request AAC/MP4
  only (`AUDIO_FORMAT = bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4][acodec^=mp4a]`,
  no `/best` fallback); Opus/WebM-only videos fail with a clear error. All yt-dlp resolves are
  timeout-bounded and pass `--socket-timeout 20`; `YtdlpPipe::read` polls `PeekNamedPipe` (5 ms)
  for cancellation and closes/kills/joins on Drop. `spawn_stream_with_cancel` tokens let
  stop/replace/device-change/preview-stop end streams quietly (`StreamMsg::End`, no failure
  notice); bounded-channel sends honor cancellation. Local durations probe via `lofty` tags +
  Symphonia `probe_file_duration_ms` fallback (e.g. `.mkv`), backfilled at startup. yt-dlp
  installs to `config/tools/yt-dlp.exe` (Settings -> YouTube), verified with `--version`; never
  bundled/committed.
- **Storage, themes, covers** (`src/storage/`, `src/covers/`): `settings.json`,
  `library.json`, `playlists.json` in config dir; one playlist per scene (`scene` required, name
  = scene, unbound/duplicate dropped). Custom themes are core-owned in `config/themes/{id}.json`
  (optional `name`, `light`, 16 `#RRGGBB`); IDs lowercased `[a-z0-9_-]+` (1-64, built-in IDs
  reserved), 256 KB guard, invalid files skipped with warning, atomic writes. Commands
  `ImportCustomTheme`, `ReloadCustomThemes`, `CreateCustomThemeTemplate`, `DeleteCustomTheme`,
  `SaveCustomTheme { id, palette }`; results in `Snapshot.custom_themes` + notices; unknown or
  deleted selected theme resets to Graphite. **11 built-in palettes** live single-source in
  `api::BUILTIN_PALETTES` (7 dark: graphite, macchiato, mocha, frappe, ember, mosslight,
  foundry; 4 light: latte, nordic-frost, oatgrass, lavender-haze); WCAG AA tests cover
  `muted`/`faint` and light semantic inks. `themes/` holds 14 importable themes (9 dark, 5
  light; the 6 promoted ones are built-ins). Covers load on workers only; disk cache
  `config/covers/{hash16}-{size}.rgba`; 96x96 RGBA; bounded in-memory (64 core, 64 UI LRU).
  Without real art use deterministic `showcase_cover_for_track` (8 gradients, hash of source
  identity + title), generated on demand and **never written to disk cache**; real art
  preferred. UI requests covers lazily via `RequestCover` and reports viewport visibility
  (`on_visible`/`on_unmount`); UI never reads image files.
- **UI** (`src/ui/`, Rune + rune-kit): driven solely by `Snapshot`; custom titlebar, Dock panels
  (default V2 Scenes-first; `OMM_UI_LAYOUT=v1..v4` overrides; saved `config/dock_layout.json`
  wins), transport, status bar, six Settings tabs (OBS, Audio, Playback, YouTube, Appearance,
  About) + Help & Guide (F1), shortcuts screen (F2). **All spacing/padding/gaps/radii/control
  heights must use `theme::Space` / `Radius` / `Heights` / `Widths` in `src/ui/theme.rs` - never
  raw geometry numbers outside `theme.rs`.** Settings -> OBS is a blended guide: numbered
  checklist + wizard (Connect -> Route -> Plugin (plugin route only) -> Source -> Done) + route
  tiles + lean Done summary (badge + `You're all set up` + `Edit setup`; derived from live
  presence) + Manage & details cards always below (skipping only the card for the expanded
  step). Wizard Step 3 and Plugin details keep secondary content (health chips, bundled meta,
  non-error link detail, target folders, OBS installations, folder picker, Uninstall) behind a
  collapsed-by-default `Show details`/`Hide details` toggle (`obs-plugin-details-toggle`);
  primary status/action, error/warn detail and callouts stay visible. Route switch uses
  `SetAudioRoute`. Copy is trimmed across Settings/theme maker/empty states/tooltips (keys
  preserved). Theme maker (`ui/theme_editor.rs`) is draft-only: no command/disk write until
  Save; save stays pending until snapshot confirms (buttons disabled, draft + inline error on
  engine error/8 s timeout), identical saves skipped, settings dirty only when selected id
  changes; draft survives navigation/tabs. Pending settings overlay
  (`AppState.pending_settings`, 1 s timeout, `settings()` returns it) composes rapid edits
  instead of overwriting; settings drafts use `DraftBaseline` so focused multi-field edits
  survive snapshots. Shortcuts use shared `api::canonical_shortcut_binding` /
  `ShortcutSettings::enabled_conflict` (don't duplicate parsing in UI); while text editing only
  command chords or f1-f24/printscreen fire; media keys fixed; fixed Delete acts on Main only.
  `fix_selected_scene` runs once per poll (borrowing, no per-poll allocation);
  `scene_has_songs` derives from `scene_track_count > 0`. Help/Guide copy must stay truthful
  about what modifies OBS (auto source placement/cleanup when enabled, excluded scenes
  hidden/silent with active source removed, placement keeps an existing source when a playlist
  becomes empty, explicit setup/remove/plugin actions; app never changes OBS audio tracks).
  `ui::run` forces Rune's **CPU painter** (`CpuFirst::Only`) unless `RUNE_CPU_FIRST` is set -
  don't remove it; it keeps idle memory/CPU low. Tray Show/Hide, Play/Pause, Exit; single
  instance `dev.obsmm.obsmusicmanager`; close-to-tray when minimized; headless skips OS hooks
  and tray.
- **Icons/build script:** `build.rs` uses build-only `winres` (MIT) to embed `assets/app.ico` +
  version metadata; `src/icon.rs` embeds `assets/icon.png` for window/tray. Regenerate with
  `python assets\make_icon.py` (Pillow, dev-time only). Only those two icon files are tracked.
- **Plugin C++ component** (`plugin/`): separate GPL-2.0-or-later OBS 33+ source plugin
  (`obs_music_manager_source`, display "Obs Music Manager (Direct)"), named-pipe client with
  overlapped I/O, protocol v1; pure helpers `src/{protocol.h,ring.h,playout.h}` shared with
  `plugin-tone`, `plugin-tests`, `plugin-pipe-tests`. Playout uses a resynchronizable 100 Hz
  `PlayoutClock` + high-resolution waitable timer (no busy loop; >20 ms stall resyncs). Pipe
  lifetime is delicate: close the handle only in destroy after all threads release it; cancel
  via `cancel_event` + `CancelIoEx` without closing handles; writer failures cancel rather than
  close; read `plugin/README.md` before changing. `OMM_PIPE_NAME` overrides the pipe name.
