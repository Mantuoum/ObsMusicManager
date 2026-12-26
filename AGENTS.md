# AGENTS.md — Obs Music Manager

Windows tray app (Rust, crate `obs-music-manager`): follows the OBS program scene over
obs-websocket and plays that scene's playlist into **one OBS source**. Default route on
fresh installs is **OBS plugin (direct)** (`settings.audio_route = obs_plugin`): 48 kHz
stereo PCM over a local named pipe to the separate C++17 plugin in `plugin/`. Pre-v7
settings files migrate to VB-Cable (`cable`: `CABLE Input` → OBS Audio Input Capture
"Scene Music" on `CABLE Output`), explicit v7+ values stay; preview/tone mixers stay on
Cable and `Snapshot::demo()` is pinned to Cable. UI is
[Rune](https://github.com/anomalyco/rune) (`rune` + `rune-kit`, pinned git rev in
`Cargo.toml`).

**Read order:** `context.md` (local handoff) → `plan.md` (local current work list) →
`SPEC.md` (behaviour contract: §1 constraints/budgets, §3 architecture, §4 data model,
§5 playback rules, §6 YouTube, §7 OBS setup, §8 UI, §10 settled decisions). `context.md`
and `plan.md` are gitignored — never commit them. Post-MVP backlog, the Streamer.bot spec
and the feature playbook are in `docs/BACKLOG.md`; audio rationale in
`docs/AUDIO_ROUTING.md`; the F-01 OBS plugin (payload, behavior, build/install/test) in
`plugin/README.md`.

## Orchestration (non-negotiable)

- The main agent is the **orchestrator**: it plans, splits work, writes briefs, reviews output and
  integrates. It does **not** implement features directly.
- **Only sub-agents implement** code, tests and docs for features/fixes. Run independent
  sub-agents in parallel on disjoint files wherever possible; the orchestrator verifies gates and
  commits. The orchestrator may only edit coordination files (`plan.md`, `context.md`) and tiny
  integration fixes when no sub-agent is available.
- Every implementation brief names the exact files the sub-agent owns so parallel agents never
  edit the same file. If a shared contract must change, stop and report it to the orchestrator.

## Commands & gotchas

- Build: `cargo build`. The first build compiles Rune from git; it takes 5–15+ minutes
  (hundreds of crates) — do not kill it early or assume it hung.
- Focused tests: `cargo test audio::`, `cargo test source::`, `cargo test obs::`,
  `cargo test core::`, `cargo test storage::`, `cargo test plugin::`,
  `cargo test plugin::install::`.
- Gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`
  → all lib tests pass (a few ignored = live YouTube) + **`tests/mvp_flow.rs` 1 passed**
  (1 ignored = YouTube through the core) + doc tests. Latest verified count (after the
  bugfix + speedup pass, 33a5f60, 2026-12-26): **791 lib passed (5 ignored)** +
  **`tests/mvp_flow.rs` 1 passed (1 ignored)** + doc tests 0; fmt/clippy clean; verify
  again and read the latest count in `plan.md` when it changes. Final post-fix release
  idle measurements: hidden tray 15.69 MB WorkingSet64 / ~0.000% CPU; visible window
  48.96 MB WorkingSet64 / 19.35 MB private / ~0.033% all-core CPU (~0.39% of one core);
  37–39 threads; OBS disconnected (connected-idle expected near 0% after skipping
  stats-only snapshot republishes + 1.5 s watch poll).
  `mvp_flow` needs VB-Audio Virtual Cable.
  Live YouTube on demand: `cargo test --test mvp_flow -- --ignored --nocapture`,
  `cargo test --lib source:: -- --ignored --nocapture`.
- CI: `.github/workflows/ci.yml` (Windows, push/PR) has the Rust job (runs
  `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --lib`,
  `cargo test --doc`, compiles `mvp_flow` only via `cargo test --test mvp_flow --no-run` —
  never runs live audio) plus a separate `plugin` job (windows-latest: checks
  `PLUGIN_VERSION` matches between `src/plugin/protocol.rs` and `plugin/src/plugin.cpp`,
  sparse-clones OBS 33.0.3 headers, `plugin\build.ps1 -StubObsImportLib` generates a stub
  `obs.lib` from the plugin's imported libobs symbols, builds the full DLL + `plugin-tone` +
  `plugin-tests` + `plugin-pipe-tests`, runs CTest's 2 tests).
  Release workflow `.github/workflows/release.yml` (tag `v*`) checks tag/Cargo version and
  plugin version constants, builds the release exe and the plugin DLL (`-StubObsImportLib`
  + CTest), then `scripts\package-release.ps1` creates
  `dist\obs-music-manager-<ver>-windows-x64.zip` (exe + README.md +
  THIRD_PARTY_NOTICES.md + `plugin\` = obs-music-manager.dll/LICENSE/README.txt) and
  `dist\obs-music-manager-plugin-<ver>.zip` (`obs-music-manager\` folder with the same three
  files) and publishes both assets on the GitHub Release.
  Local headless UI smoke: `powershell -ExecutionPolicy Bypass -File scripts\ui-smoke.ps1`
  (fresh temp config per run; current script has 69 demo scenes at 1280×800 and 960×600 =
  138 headless runs, all pass; checks PNGs and tree keys; latest verified run in `plan.md`).
  Demos include the wizard/source/theme-maker scenes: `demo-settings`,
  `demo-settings-obs`, `demo-settings-cable`, `demo-wizard-connect`, `demo-wizard-route`,
  `demo-wizard-route-cable`, `demo-wizard-install`, `demo-wizard-source`,
  `demo-wizard-cable-source`, `demo-wizard-done`, `demo-wizard-cable-done`,
  `demo-wizard-live-done`, `demo-wizard-edit`, `demo-wizard-done-details`,
  `demo-wizard-connect-error`, `demo-wizard-source-offline`,
  `demo-settings-source-management`, `demo-settings-source-management-offline`,
  `demo-source-no-scenes`, `demo-source-stale-exclusion`, `demo-source-paused`,
  `demo-auto-source-error`, `demo-wizard-auto-source-error`, `demo-audio-tracks-empty`,
  `demo-confirm-remove-obs-source`, `demo-confirm-remove-obs-source-cable`,
  `demo-settings-audio-plugin`,
  `demo-plugin-connected`, `demo-plugin-upgrade`, `demo-plugin-elevation`,
  `demo-plugin-deferred`, `demo-plugin-error`, `demo-plugin-rejected`,
  `demo-plugin-incompatible`, `demo-plugin-working`, `demo-plugin-outdated`,
  `demo-plugin-nohandshake`, `demo-plugin-unsupported`, `demo-plugin-selected-folder`,
  `demo-confirm-uninstall-plugin`, `demo-theme-maker`, `demo-theme-maker-edit`,
  `demo-theme-maker-error`.
- **Build script & icon:** `build.rs` uses the build-dependency `winres` (MIT, build-time
  only) to embed `assets/app.ico` + ProductName/FileDescription/ProductVersion on Windows,
  and `src/icon.rs` embeds `assets/icon.png` for the window/taskbar (`rune::set_app_icon`)
  and 32 px colored tray icon. Regenerate the icon set with
  `python assets\make_icon.py` (Python + Pillow, dev-time only). `winres`/`toml` are
  build-time only and listed separately in `THIRD_PARTY_NOTICES.md`.
- PowerShell can report exit code 1 for cargo even on success (progress on stderr). Trust
  the output, or check with `cmd /c "cargo test > nul 2>&1 & echo %ERRORLEVEL%"`.
- **Review build for the user:** `cargo build --release` (incremental ~3 min; first build
  ~10 min) then `Copy-Item target\release\obs-music-manager.exe review\obs-music-manager.exe -Force`.
  Release builds use the Windows GUI subsystem (`#![cfg_attr(not(debug_assertions),
  windows_subsystem = "windows")]` in `src/main.rs`) so they open no console window; debug
  builds keep the console for logging.
  `review/` is gitignored and holds the **user's real config** (`review\config\`: settings,
  library, playlists, dock layout). Never delete or overwrite `review\config\`; never launch
  or kill the review exe while they are testing (single instance: a second launch just
  focuses their window). The user's OBS can be running while the app is in use.
- Manual tone check: `cargo run --example audio_tone` (2 s 440 Hz sine to the cable input;
  exits instead of falling back to speakers if no cable device exists).
- Live cable capture check: `python "C:\My files\Open code projects\temp\cable_probe.py" 3`
  (ffmpeg dshow capture of "CABLE Output (VB-Audio Virtual Cable)", prints AUDIBLE/SILENT).
- **Full-app live probe** (mock OBS + real app + cable + memory):
  `python "C:\My files\Open code projects\temp\live_probe.py" target\release\obs-music-manager.exe [--cpu-first]`.
  It binds a mock obs-websocket server on **127.0.0.1:4455** (port must be free — OBS must
  not be listening on 4455), launches the app with a throwaway config, plays a 40 s 440 Hz
  WAV through the real cable, checks A/B scene switch + close-to-tray, prints private
  working set / CPU, then kills the app. **Never run it while the user is reviewing/test-
  streaming** (it flashes a window and plays a test tone). If a run dies early, check
  `Get-Process obs-music-manager` and stop leftovers (a live exe blocks `cargo build` with
  "Access is denied").
- **Default dock layout is V2 (Scenes first)** — `LayoutPreset::DEFAULT` in `src/ui/mod.rs`;
  `OMM_UI_LAYOUT=v1..v4` overrides, a saved `config/dock_layout.json` wins, Reset docks
  resets to the active preset. Changing the default also touches README layout table,
  SPEC §8/§10 and `docs/layouts/compare.html`.
- **UI tokens are mandatory** — all spacing, padding, gaps, radii and control heights come
  from `theme::Space` / `theme::Radius` / `theme::Heights` / `theme::Widths` in
  `src/ui/theme.rs`; no raw geometry numbers for those outside `theme.rs`/tokens. Pane
  fullscreen is click-to-select + `~` (no per-pane maximize button); minimum pane width 220 px.
  Item scale is one universal preset `settings.item_scale: ItemScale` — **Small / Mid /
  Large** (default Mid; factors 0.85 / 1.0 / 1.25) — shared by Library and Scene Playlist;
  Settings → Appearance uses one `SegmentedControl` (key `settings-item-scale`, label
  "Item scale"). Rendering uses `theme::ItemMetrics` derived from those tokens
  (`ItemMetrics::new(scale)`); shared item rows/cards live in `src/ui/track_widgets.rs`
  (`track_surface`, `kind_tag`, `cover_block`, `meta_row`, `ItemCtx`).
- UI is verified **headlessly** (debug builds include Rune's CLI):
  `target\debug\obs-music-manager.exe --snap target\ui-main.png --size 1280x800`,
  `--tree out.json`, `--list-scenes`, `--scene demo*` (demo scenes freeze on
  `Snapshot::demo()`; snapshots render at 2560×1600 for `--size 1280x800` on this 200% DPI
  PC). Never claim UI works without a snapshot; never leave a GUI window/test instance
  running. UI snapshots are local build artifacts: PNG and media files are gitignored, and
  only `assets/icon.png` and `assets/app.ico` stay tracked. Regenerate demo snapshots with
  `--scene demo-scaled` (item scaling), `--scene demo-custom-theme` (settings appearance),
  or `--scene demo` for the default layout.
- Config dir: `<exe dir>/config`, overridable with `OMM_CONFIG_DIR` (tests use temp dirs).
  Derived runtime data inside it: `config/tools/yt-dlp.exe` (auto-installed, never bundled
  or committed) and `config/covers/` (regenerated cover cache, safe to delete). User-created
  custom themes live in `config/themes/{id}.json` (editable, core-owned). Rune is built
  with its `native-file-dialog` feature in `Cargo.toml` (no extra crates).
- Windows: never delete files with shell remove commands; use Python (`os.remove`,
  `shutil.rmtree`). Don't run `cargo fmt` on the whole tree while others are editing.
- **OBS plugin (`plugin/`, F-01, landed 2026-12-23):** separate GPL-2.0-or-later C++17
  OBS Studio 33+ source plugin (`src/plugin.cpp`, source id `obs_music_manager_source`,
  display **Obs Music Manager (Direct)**, `OBS_SOURCE_AUDIO`/`obs_source_output_audio`,
  named-pipe client `\\.\pipe\obs-music-manager-audio-v1`, protocol v1) plus
  `plugin/tools/tone_client.cpp` (`plugin-tone.exe` test client) and its own
  `plugin/LICENSE`, not linked into the MIT app. Pure C++17 helpers
  `plugin/src/{protocol.h, ring.h, playout.h}` shared by plugin, tone client,
  `plugin/tests/plugin_tests.cpp` (`plugin-tests.exe`, **1175 checks**, CTest target
  `plugin_tests`) and `plugin/tests/pipe_integration_tests.cpp` (`plugin-pipe-tests.exe`,
  CTest target `plugin_pipe_tests`, 4 scenarios: valid handshake/credit/PONG exits 0;
  missing PONG, wrong nonce and plugin ERROR exit non-zero; private `OMM_PIPE_NAME` pipe, no
  OBS). CTest runs **2 tests** (`plugin_tests` + `plugin_pipe_tests`). Host tests cover
  framing/HELLO/STATE/AUDIO validation incl. NaN/Inf sanitization, CREDIT/STATUS/nonce, ring
  overflow/prefill/underrun, playout cadence/stall resync. Playout uses a resynchronizable
  100 Hz `PlayoutClock` fed by a fresh `os_gettime_ns()` after each wait and a
  high-resolution waitable timer (coarse-sleep fallback only; no busy loop); a >20 ms stall
  resyncs the grid. Pipe lifetime is safe: handle closed only in `destroy` after all threads
  release the connection; `cancel()` sets cancelled + separate `cancel_event` + `CancelIoEx`
  without closing handles; overlapped awaits cancel their specific OVERLAPPED and wait
  `GetOverlappedResult(..., TRUE)`; writer failures cancel instead of closing;
  `source_destroy` signals stop, cancels, joins receiver + playout, then releases/closes.
  **Handshake order is app-first:** the app/server creates the pipe and must send its app
  `HELLO` first; the plugin client connects, rejects any first frame that is not `HELLO`,
  validates the app `HELLO`, then sends plugin `HELLO` (version **0.1.0**, protocol 1),
  `CREDIT(8)`, periodic `STATUS` and answers `PING` with `PONG`. An app waiting for the
  plugin `HELLO` first would deadlock. `plugin-tone` plays the app side (app `HELLO` first),
  runs a concurrent reader draining/validating HELLO/CREDIT/STATUS/PONG/ERROR, uses
  `CREDIT` frames for flow control (2 s timeout), sends PING, and **requires at least one
  matching PONG** (750 ms wait; otherwise exits non-zero), cleans up/joins before closing;
  default 15 s, up to 300 s. `OMM_PIPE_NAME` overrides the pipe name for tests.
  `AUDIO` payload is **3860 bytes** (20-byte header + 960 f32); 48 kHz stereo f32
  interleaved over the pipe, planar to OBS.
  **App side (landed):** `src/plugin/{mod.rs, protocol.rs, server.rs, tests.rs}` is an
  always-on named-pipe server spawned at bootstrap (`plugin::spawn()`, current-user ACL,
  single active client, credits/bounded 3-packet queue, 1 Hz PING, 3 s liveness, spoken
  `HELLO` version is the version truth — no SHA-256/manifest/hash checks); pipe server
  construction/thread-spawn failure degrades to an `Error` link view + safe no-op handle
  (no panic); rejected-handshake states reset to `Listening` only after a quiet period with
  no rejected handshake (default 1.5 s, `ServerConfig::reject_quiet_period`) since the last
  rejection, so a plugin retrying every 1 s keeps the actionable `Incompatible`/`Error` view
  sticky without `Listening` flicker/log spam (a valid handshake overrides during the hold);
  `src/audio/{sink.rs, plugin_sink.rs}` add the `AudioSink` route (`CableSink` unchanged;
  `PluginSink` = 100 Hz/480-frame non-blocking pump labelled `OBS source plugin (direct)`);
  `Command::SetAudioRoute(AudioRoute)` persists `settings.audio_route` (`obs_plugin`
  default on fresh installs / `cable`; schema **v8**; v7 added `audio_route` +
  `obs_install_path`, pre-v7 files without the key migrate to `cable`, v7+ explicit values
  stay, no `plugin_auto_install`; main mixer starts on the saved route via
  `audio::spawn_with_link(link, initial_route)`, preview/tone stay Cable,
  `Snapshot::demo()` pinned Cable) and restarts the active voice at the crossfade-safe engine
  position on the new sink preserving paused/playlist state (no `TrackEnded`, no crossfade;
  same-route no-op; no silent fallback; link loss never stops playback). Pausing during an
  in-flight crossfade replaces the pending transition with a fresh paused voice at the
  incoming track's base offset (pending swap dropped, `frames_played` reset); changing the
  cable-only output device while on the plugin route only remembers the endpoint and does
  not restart/interrupt the active plugin voice (route changes and cable-route device
  changes still restart at position). **Voice-token position:** mixer
  `AudioHandle.current_voice_token` publishes the token of the voice owning `frames_played`
  (`Play` sets the new token including a paused load; `Transition` keeps the old token
  during the fade then switches to the pending/new token at actual swap; drop/stop/end/
  device error clears to 0; paused voice retains token); engine `swap_pending_for(cur)` =
  `mixer_voice_token != cur.voice_token`, `elapsed_ms_for` returns 0 while tokens differ
  else `frames_ms()`, replacing the removed wall-clock `transition_swap_deadline` heuristic;
  same helper feeds UI position, Prev/Stop/Pause, saved resume points and route/device
  switches, so pausing just after the swap keeps real base+frames. Main screen on the
  plugin route shows a compact transport chip only for non-Connected links (`Plugin link:
  waiting` / `incompatible` / `error`; no no-audio-flow/idle arm since `stats.streaming` is
  app-state echo), hit height >= 24 px (`Heights::BUTTON_SM` = 26 px), tooltip detail + a
  single click instruction, click → Settings → OBS; status-bar audio indicator/text
  reflects plugin link state (same non-Connected states). The engine publishes one Warning
  notice per Connected→unhealthy drop during active playback on the plugin route (`OBS
  plugin link lost — OBS is not receiving audio` or incompatible/error variants with
  detail) and also when switching `audio_route` onto `ObsPlugin` with an active voice while
  the link is already unhealthy (Listening/Incompatible/Error); Info `OBS plugin reconnected
  — OBS is receiving audio` on reconnect; same-route/idle/cable stays silent.
  `src/plugin/install.rs` + `install/{discover,payload,apply,worker,view,platform,helper,
  tests}.rs` run the `omm-plugin-install` worker: **manual trigger only** (Settings → OBS
  **Install / Upgrade plugin for OBS**, **Choose OBS folder…**, confirmed **Uninstall
  plugin**, **Restart OBS now** for a staged update; no auto-install/auto-upgrade from
  detection, startup, route change or old handshake). A staged/deferred action writes
  `<config>/plugin-pending.json` (`{ "action": "install"|"upgrade"|"uninstall", "version":
  "0.1.0" }`, atomic; `version` required and must equal 0.1.0; corrupt/version-mismatch/
  unknown-action marker ignored, removed once and logged); scheduling a pending Uninstall
  clears staging so a superseded install cannot apply after restart. Startup/after OBS
  exits (and `RestartObs`, which can complete a pending Uninstall even when no supported OBS
  install is found) only honors that marker and applies directly **without elevation**
  (staged install/upgrade or pending uninstall cleanup; never triggers UAC automatically;
  denied access keeps pending/marker/staging + `NeedsElevation` until an explicit click).
  Invalid/rejected user OBS folder: `PluginInstallView.selected_obs_path = Some(raw path)`,
  `state = Error`, `detail = "Invalid OBS folder: <path> — <reason>"` kept across
  scan/context until changed/cleared; UI shows `(not valid)` + **Use automatic discovery**
  (`SetObsInstallPath(None)`), disables Install with use-automatic/choose-valid guidance,
  and an explicit InstallOrUpdate clears the stale path-error override and falls back to the
  discovered/previous valid target; valid/cleared folder resets auto-apply blocking.
  `NeedsElevation` guidance is action-aware (pending Uninstall → **Uninstall plugin** or
  **Restart OBS now** if enabled; pending Install/Upgrade → Install/Upgrade wording; pending
  None → generic retry the action you clicked; never auto-finishes). **Restart OBS now** is
  enabled for a pending action even with OBS offline (worker applies/completes the pending
  change, elevation if needed), blocked while `Working` or while OBS is connected and
  streaming/recording, and hidden while `Working` (including `Working`+pending).
  `NoHandshake` detail is exactly `Plugin files are installed — click Set up OBS source to
  add it (or restart OBS to load the plugin).`
  Regular OBS target `C:\ProgramData\obs-studio\plugins\obs-music-manager\` is always
  included in `PluginInstallView.targets` when its DLL exists (even with no supported OBS
  discovered), so Uninstall cleanup works for leftover ProgramData files and Uninstall is
  enabled for a present target even with an empty OBS list; portable
  `<OBS folder>\plugins\obs-music-manager\`; payload = `plugin\` beside the app exe
  with exactly `obs-music-manager.dll`, `LICENSE`, `README.txt`; staging under
  `config/plugin-staging/0.1.0/`, backups under `config/plugin-backup/`, helper log
  `config/plugin-helper.log`; atomic apply/rollback, legacy owned-copy cleanup, running-OBS
  guard (never replace loaded DLLs, never force-kill; WM_CLOSE ≤15 s graceful restart only
  from an explicit click while connected+idle; defer while streaming/recording). Duplicate
  queued explicit action commands (Install/Upgrade/Restart/Uninstall) are coalesced after an
  explicit action (no double close/relaunch or spurious toasts); Windows helper argument
  quoting doubles trailing backslashes in paths/roots (e.g. config dir `C:\cfg\`). UAC helper
  `obs-music-manager.exe --plugin-helper <install|upgrade|uninstall> <obs-folder>
  <payload-dir> [config-dir]` dispatched first in `main` (`helper_dispatch`), re-validating
  args/roots; the app always passes its config dir (works with custom `OMM_CONFIG_DIR`), a
  relative `OMM_CONFIG_DIR` and the helper default config dir are absolutized/normalized so
  the elevated helper always gets an absolute path, the 3-arg manual form uses the default
  config dir, and the config dir is validated absolute/
  no `..`/no reparse so elevated log/backups/staging use the app's config dir. Elevated
  `uninstall` ignores/does not require the payload folder (root/target/reparse validation
  kept); helper validation/IO failures surface as `Error` with the helper log path, only UAC
  cancel is `NeedsElevation`. OBS setup path `SetupSource { route }`
  creates/reuses `"<cable source name> (Direct)"` (default `Scene Music (Direct)`), kind
  `obs_music_manager_source`, enabled in every scene, monitor NONE, never touches the cable
  input. Release packaging builds the DLL + both zips (see Commands).
  Build: `powershell -ExecutionPolicy Bypass -File plugin\build.ps1`
  (VS2022 C++ workload + CMake + Git + installed OBS 33+; sparse-clones OBS 33.0.3 libobs
  headers, generates `obs.lib` from installed `obs.dll`, builds into `%TEMP%\omm-plugin-build`
  by default with `-ObsDir`/`BuildDir` overrides; runs CTest). Flags: `-HostTestsOnly`
  (CMake `OMM_BUILD_OBS_PLUGIN=OFF`, builds only `plugin-tests` + `plugin-pipe-tests` +
  `plugin-tone`, no OBS SDK) and `-StubObsImportLib` (CI/release path: generates a stub
  `obs.lib` from the imported libobs symbols and builds the full DLL + tone + tests). Output
  DLL for packaging: `<BuildDir>\cmake-build\layout\obs-music-manager\obs-music-manager.dll`.
  Verified locally: host-only build, full OBS 33 build, stub-OBS build, CTest 2/2, dumpbin
  symbol check, package script dry-run. Do not commit built DLLs/zips/binaries;
  `review/plugin-tone.exe` is gitignored.
- Rune reference checkout is at `C:\My files\Open code projects\temp\rune-ref` (re-clone with
  `git clone --depth 1 --branch dev https://github.com/anomalyco/rune` if missing). On this
  PC: OBS 33.0.3, VB-Audio Virtual Cable, yt-dlp on PATH, ffmpeg on PATH.

## Architecture (non-obvious parts)

- **`src/api.rs` is the only UI ↔ core boundary.** UI sends `Command` via `CoreHandle::send`
  and reads `CoreHandle::snapshot()` (`Arc<Snapshot>`, a new `Arc` per publish; `Snapshot::demo()`
  is the UI fixture). UI code must not touch audio/OBS/files directly — the only device call
  is a short-lived UI worker task (`omm-list-output-devices`) around
  `audio::list_output_devices()` for the Settings device picker; the picker device list
  loads lazily when Settings → Audio is opened or Refresh devices is pressed, never at
  startup in the background (native file/folder dialogs go
  through Rune's `native-file-dialog` `tx.open_files`/`tx.open_folders` and send the chosen
  paths to core; theme palettes are resolved in memory from `api::BUILTIN_PALETTES` /
  `builtin_palette`). Core must never depend on `ui`. At bootstrap the core still resolves
  the output render device (`find_cable_render_device`, `audio::list_output_devices` for the
  name) and the CABLE capture endpoint (`find_capture_device`) once before the loop; only
  the picker list is lazy. **Early startup settings:** `Engine::bootstrap` normalizes and
  publishes loaded settings on a `Condvar`-backed `StartupSettingsSlot` before spawning
  workers/device enumeration; the UI reads `CoreHandle::startup_settings(400 ms)` to honour
  `start_minimized` even when COM/device enumeration is slow.
  `CoreHandle::wait_for_first_snapshot` (Condvar-based, bounded) remains available for the
  first real publish. Hiding to the tray (or starting minimized) calls `EmptyWorkingSet` to
  trim resident pages while playback and the engine keep running. **Shutdown:** `Command::Shutdown { ack }` runs `Engine::shutdown()`
  (flush pending debounced saves, cancel/stop main + preview voices, send audio/OBS
  `Shutdown`), acknowledges on `ack` and exits the loop; `CoreHandle::shutdown(timeout)` is
  serialized and remembers a completed handshake so repeated calls return promptly. UI
  `AppState::flush_and_shutdown` saves layout + calls `handle.shutdown(2 s)` on File → Exit,
  Ctrl+Q/quit shortcut, window close when not hiding to tray, tray Exit and `on_quit`;
  minimize-to-tray/close-to-tray only saves layout and keeps core/playback running.
  `ui/mod.rs::save_layout` writes `config/dock_layout.json` synchronously and atomically
  (sibling temp + rename); `reset_docks` removes it synchronously — no detached threads.
- **Threads:** Rune UI thread; core engine thread (owns all state; crossbeam `select!` over
  commands, internal events and a 250 ms tick; debounced atomic saves); `obsmm-mixer` +
  `obsmm-render` (WASAPI); one decoder thread per playing track; obs worker thread
  (obs-websocket v5, hand-rolled over blocking `tungstenite`); short-lived engine worker
  threads: `omm-import` (recursive local scan + `local_audio_duration_ms`
  durations → `LocalScanReady`), `omm-durations` (startup backfill of missing local
  durations → `LocalDurations`),
  `omm-devices` (output-device friendly name → `OutputDeviceResolved`), `omm-yt-resolve`
  (YouTube → `YoutubeResolved`), `omm-cover` (cover loads → `CoverLoaded`),
  `omm-ytdlp-install` (installer → `YtdlpInstalled`), `omm-plugin-install` (plugin
  discovery/install/upgrade/uninstall/restart → `InternalEvent::PluginInstall`), plus
  audio/source/plugin-link event forwarders and the plugin named-pipe server threads
  (`src/plugin/server.rs`, always-on at bootstrap). `main` first calls
  `plugin::install::helper_dispatch()` for `--plugin-helper <op> <obs-folder> <payload-dir>
  [config-dir]` and exits with its code before core/UI/single-instance.
  Library preview lazily spawns its own independent `audio::spawn()` mixer + `omm-preview-ev`
  event pump and a preview source/decoder + `omm-preview-src-ev` pump on the first
  `PreviewTrack`, and tears them down when preview stops/ends/errors. Each fresh preview
  mixer gets a new `preview_audio_session` id; mixer events arrive as
  `InternalEvent::PreviewAudio { session, event }` and stale old-session events are ignored.
  The UI thread never blocks on disk/network/device work.
- **Engine notices & async import** (`src/core/engine.rs`, `core::library`):
  `Command::ImportLocalFiles` never walks directories on the engine thread; it spawns
  `omm-import` calling `library::scan_local_audio` and applies `LocalScanReady` via
  `apply_local_scan`. Startup spawns `omm-durations` for local tracks with missing
  `duration_ms` (`local_audio_duration_ms`: `lofty` tags first, then Symphonia
  `source::probe_file_duration_ms` container fallback for formats such as Matroska `.mkv`;
  metadata/headers only, no audio decoded). Engine publishes generic
  `Snapshot.notice` (`Notice { seq, level: NoticeLevel::{Success, Info, Warning, Error},
  message }`, monotonic seq) plus a bounded `Snapshot.recent_notices` history (latest 8,
  oldest→newest; `notice` kept as the newest) for theme
  actions, import outcomes, YouTube add outcomes and playlist/group notices; copy is
  pluralized (`Added 1 track from YouTube playlist "…"`): import Success with added
  count/skipped summary, Info `Already in library: N duplicates` when only duplicates were
  skipped, Error for unsupported/missing when nothing was added, Info when nothing
  supported was found; YouTube add Info for duplicate/already-resolving URL and 0-new
  playlists, Success for added tracks/playlists, Error for resolve failures (UI no longer
  pre-announces "queued"). Playback failures publish Warning
  `Playback failed: "<title>": <message>` and (after all playable items fail) Error
  `All tracks failed in playlist "<name>" (N consecutive failures)`; missing local files
  skipped at pick time log `Skipped N unavailable file(s) in playlist "<name>"`, and an
  all-missing playlist publishes Warning `Playlist "<name>" has nothing playable: N local
  file(s) not found on disk`; preview missing/unknown/decoder/device failures publish
  Warning notices (`"<title>" is unavailable: file not found on disk (<path>)`,
  `Track is no longer in the library`, `Preview failed for "<title>": <message>`,
  `Preview unavailable: <message>`). The UI polls the history, shows each new `seq` once as the
  matching toast kind, and queues toasts instead of overwriting a visible one. Changing
  `settings.output_device` sends `AudioCommand::SetDevice`, sets
  `settings.output_device_selected = true` (changing to Windows default `None` too), and
  resolves its name on `omm-devices`; unchanged echoes/other edits keep the flag; a later
  reply is ignored if the selection changed again. `ObsEvent::Disconnected` clears
  `obs.scenes`/`obs.current_scene` (no stale scene cards/false LIVE badge; UI LIVE also
  requires `obs.connected`) while retaining `live_scene`/playback/voice; reconnect
  repopulates. `demo-settings-audio` sets CABLE Input selected with a matching device name.
- **Test layout:** engine unit tests live in `src/core/engine/tests.rs`; mixer tests in
  `src/audio/mixer/tests.rs`. Engine tests cover deferred fade cancellation via explicit
  `process_deferred_cancels(now)` deadlines (no sleeps) and preview session isolation; core
  handle tests in `src/core/mod.rs` cover early `startup_settings`. Covers/source test
  fixtures use portable `std::env::temp_dir()` roots (no machine-specific paths).
- **Audio contract** (`src/audio/mod.rs` doc comment is authoritative): one audible voice,
  48 kHz stereo f32, decoder → bounded channel (`StreamMsg::Chunk`/`End`) → mixer → 0.15 s
  ring → WASAPI shared render on the chosen render endpoint (default = cable "CABLE Input").
  `frames_played` counts frames actually rendered, resets on `Play` and when a
  `Transition`'s new voice starts, freezes while held paused; `TrackEnded` fires once per
  ended voice; `SetPaused(true)` gates output to silence without consuming the voice;
  `Play` replacing a voice, `Transition`, or `SetDevice` while playing emits no
  `TrackEnded`. Output = `voice * volume * envelope * gate` (gate is the pause gate).
  `FadePause { duration_ms }` ramps the gate to 0 over `duration_ms`, then holds the voice
  paused (no consumption, `frames_played` frozen) without `TrackEnded`; `FadeResume
  { duration_ms }` ramps it back to 1 while consuming; 0 = instant, reversals start from
  the current gate level; Stop/FadeOut/Play/Transition cancel a gate fade per the doc
  comment. `AudioCommand::FadeOut { duration_ms }` fades the active voice out then emits
  `TrackEnded` once. `AudioCommand::Transition { rx, fade_out_ms, fade_in_ms }` fades the
  old voice out, then starts `rx` and fades it in — sequential, never emitting `TrackEnded`
  for the old or pending voice; a second `Transition` replaces the pending stream. Audio
  events carry a voice token (`TrackEnded { voice_token }`, `DeviceError { message,
  voice_token }`) so a `DeviceError`/stale `TrackEnded` from an older device or
  voice can never stop a newer voice. Output must never fall back to speakers when a cable
  exists. Library preview uses a second independent `audio::spawn()` mixer lazily with its
  own voice tokens, `SetDevice(settings.preview_device)` (`None` = Windows system default,
  not the cable) and `SetVolume(settings.preview_volume)` (default 0.5); preview `TrackEnded`/
  `DeviceError`/source failures are matched by preview voice token/generation and only stop
  or warn the preview, never touching the main audio view or OBS playback.
- **OBS plugin direct route & installer** (`src/plugin/`, `src/audio/{sink.rs,
  plugin_sink.rs}`, `src/core/engine.rs`, `src/obs/`, `src/ui/settings/obs.rs`):
  `plugin::spawn()` starts the always-on server `\\.\pipe\obs-music-manager-audio-v1`;
  `PluginEvent`s update `Snapshot.plugin_link` and log transitions; `LinkHandle` goes to
  `audio::spawn_with_link` (preview keeps `audio::spawn()`). `AudioCommand::SetRoute(route)`
  swaps sinks (stop/join old, clear ring, drop active/pending voice silently); `SetDevice`
  on plugin route only remembers the cable endpoint and does not restart/interrupt the active
  plugin voice (route changes and cable-route device changes still restart at position);
  `Pause` during an in-flight crossfade replaces the pending transition with a fresh paused
  voice at the incoming track's base offset (pending swap dropped,
  `frames_played` reset); `PluginSink` reports `DeviceStarted`
  `OBS source plugin (direct)` as soon as its pump starts; link loss never stops playback/
  emits `DeviceError`/switches route. `Command::SetAudioRoute(route)` persists and restarts
  the active voice at the crossfade-safe engine position (`position_of`/`current_position_ms`:
  current voice start offset + frames elapsed for that voice, ignoring outgoing-voice
  frames during a transition; valid while paused including mid-fade) on the new sink (no
  `TrackEnded`/crossfade, preserves paused/playlist); the same helper feeds UI position,
  Prev/Stop/Pause, saved resume points and route/device switches; same route = no-op.
  `src/plugin/install*` (`omm-plugin-install` worker): manual-trigger
  discovery/install/upgrade/uninstall/graceful-restart flow; `<config>/plugin-pending.json`
  marker (`action`/required `version` 0.1.0; corrupt/mismatched/unknown action ignored,
  removed once and logged) written on staged/deferred actions; pending Uninstall clears
  staging; startup/OBS-exit/RestartObs auto-apply only honors the marker, direct-only
  without elevation (never auto-UAC; denied stays pending + `NeedsElevation`), and
  `RestartObs` can finish a pending Uninstall even with no supported OBS install found;
  invalid user folder is exposed as `selected_obs_path = Some(raw)` + `Error` + `Invalid
  OBS folder: …` detail with `(not valid)` + **Use automatic discovery**
  (`SetObsInstallPath(None)`), Install disabled with use-automatic/choose-valid guidance,
  and explicit InstallOrUpdate clears the stale path error and falls back to the
  discovered/previous valid target; staging `config/plugin-staging/0.1.0/`, backups
  `config/plugin-backup/`, helper log `config/plugin-helper.log`, payload = `<exe dir>/
  plugin/{obs-music-manager.dll, LICENSE, README.txt}`; regular target
  `C:\ProgramData\obs-studio\plugins\obs-music-manager\`, portable `<OBS folder>\plugins\
  obs-music-manager\`; UAC fallback runs `obs-music-manager.exe --plugin-helper <op>
  <obs-folder> <payload-dir> [config-dir]` (app always passes its config dir; 3-arg manual
  form uses default; elevated `uninstall` does not require the payload folder; helper
  validation/IO failures are `Error` with the helper log path, only UAC cancel is
  `NeedsElevation`); spoken HELLO version 0.1.0/protocol 1 is truth (no hashes).
  `ObsCommand::SetupSource { route, audio_tracks }` plugin path reuses/creates
  `"<source name> (Direct)"` (`obs_music_manager_source`) enabled in every scene, monitor
  NONE, applies OBS audio tracks, never touches cable input (automatic sync/removal match
  the exact derived name only; see `core/auto_source.rs` + `src/obs/` docs);
  `ObsEvent::Activity { streaming,
  recording }` feeds `ObsState` and the installer guards. Demo scenes: see
  `scripts/ui-smoke.ps1` (69 scenes / 138 runs currently, all pass; latest run in `plan.md`) incl.
  `demo-settings`, `demo-settings-obs`, `demo-settings-audio-plugin`, `demo-plugin-connected`,
  `demo-plugin-upgrade`, `demo-plugin-elevation`, `demo-plugin-deferred`,
  `demo-plugin-error`, `demo-plugin-rejected`, `demo-plugin-incompatible`,
  `demo-plugin-working`, `demo-plugin-outdated`, `demo-plugin-nohandshake`,
  `demo-plugin-unsupported`, `demo-plugin-selected-folder`,
  `demo-confirm-uninstall-plugin`. Release workflow + `scripts/package-release.ps1`
  produce the app zip with `plugin\` payload and the standalone plugin zip.
- **Library preview** (`core/engine.rs`, `api.rs`): a plain Library click / Enter-Space
  activation sends `PreviewTrack(id)` (`preview_command_on_select`: same playing preview
  track → `StopPreview`, else `PreviewTrack`); Ctrl/Cmd/Shift selection only changes
  selection. Preview is a separate audio path: local files are checked with
  `path.is_file()` before spawning (`"<title>" is unavailable: file not found on disk
  (<path>)` warning, no playback), then `source::spawn_stream` feeds the lazy preview mixer
  from 0; it never uses the OBS cable and never pauses/stops/alters OBS/main playback.
  Preview audio events are tagged with `preview_audio_session` (`InternalEvent::PreviewAudio
  { session, event }`; a fresh mixer gets a new session and resets its voice tokens to 0), so
  stale events from an old mixer are ignored even if a token repeats; within a session
  voice-token/generation matching still applies.
  `StopPreview` sends `AudioCommand::Shutdown` and clears `Snapshot.preview`
  (`PreviewView { track_id, title, state: PlayState }`); `SetPreviewVolume(v)` clamps
  finite 0..=1, updates an active preview live and persists `settings.preview_volume`;
  changing `settings.preview_device` stops an active preview for the next start. Natural
  end stops preview/logs `Preview finished: "<title>"`; failures warn and tear preview
  down; removing the previewed track stops it; UI blank click/Esc clearing Library
  selection sends `StopPreview`. Preview workers/device exist only while previewing, so
  idle footprint is unchanged.
- **Playback rules** (`src/core/player.rs`, pure + tested): shuffle bag never repeats the
  last track first across a cycle boundary when >1 item; ordered wraps at the end; per-playlist
  `on_enter` = `fresh` (default) / `resume` / `restart`; `paused` lives in the playlist and
  survives scene switches (paused playlist stays silent when its scene returns; held voice
  not consumed). `Next`/`Prev`/`TogglePause` (resume, or Play when stopped while paused)
  clear `paused`; `Stop` and `Seek` preserve it. Missing local files are unplayable at pick
  time (`path.is_file()`), skipped with a log (`Skipped N unavailable file(s) in playlist
  "<name>"`); a playlist with nothing playable because local files are missing publishes a
  Warning (`Playlist "<name>" has nothing playable: N local file(s) not found on disk`),
  otherwise logs `Playlist "<name>" has nothing playable`. Failed tracks publish Warning
  `Playback failed: "<title>": <message>`, set `playback.last_error`, skip immediately (no
  fade) within the bounded limit (playable count), and the all-failed case goes silent with
  Error `All tracks failed in playlist "<name>" (N consecutive failures)`.
- **One playlist per scene** (`core::playlists::ensure_scene_playlist`): the engine
  auto-creates the single playlist of every OBS scene reported by the obs worker (name =
  trimmed scene, `Shuffle`, `default_on_enter`, empty, not paused). No unbound state; empty
  playlist = silence; name is always the scene (no rename path or command exists;
  `normalize_playlists` sets `name = scene`); mode/on-enter/paused/items stay
  editable. Scene switch: save position → transition old audio per
  `settings.scene_transition`/`scene_transition_ms` (`Crossfade` with ms>0: core sends
  `AudioCommand::Transition`; silent target = `FadeOut`; `Cut`/0 ms = immediate
  replace/stop; outgoing held-paused voice cut/dropped silently) → resolve the new scene's
  playlist → apply `on_enter`. Pause/resume use `pause_crossfade` (`FadePause`/`FadeResume`
  at `scene_transition_ms`, else `SetPaused`); Next/Prev, natural advance and removed
  playing track use `track_crossfade` (`Transition`; natural end only fades in as the old
  voice already ended); Seek, device changes, failed-track skips and held-paused
  replacements are immediate. 0 ms or switch off = instant; fades are sequential only.
  During a fade the outgoing source's cancel token is deferred onto `deferred_cancels`
  (fade ms + 50 ms `FADE_CANCEL_GUARD`) and cancelled on tick by
  `process_deferred_cancels(now)` so the old decoder keeps decoding through the fade;
  Play/Stop/Cut/ms=0/Seek/device change/DeviceError/shutdown/Drop flush deferred cancels
  immediately; preview cancellation stays immediate.
  OBS disconnect must not cut music; only a real scene change (re)activates.
- **Stream-only, always.** No whole-track decode, no preload cache. Local files decode
  sequentially via Symphonia; `start_ms` resume/seek = decode-and-discard. Library preview
  uses the same decoder/source path (no whole-track decode). Local track
  durations are probed by `local_audio_duration_ms` (`lofty` tags, then Symphonia
  `probe_file_duration_ms` for containers like `.mkv`; no whole-file decode) on import and
  backfilled at startup for older tracks, so `Track.duration_ms` is real and seeking works
  for all supported formats. YouTube:
  yt-dlp `-g` direct audio URL streamed with Range via a custom Symphonia `MediaSource`
  (ureq 3). **Symphonia has no Opus decoder** — always request AAC/MP4 only
  (`AUDIO_FORMAT` = `bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4][acodec^=mp4a]`,
  **no `/best` fallback**), never
  webm/opus; an Opus/WebM-only video fails with the clear error
  `No AAC/MP4 audio stream is available for this video (Opus/WebM is not supported)`. yt-dlp
  dump-JSON/resolve calls are timeout-bounded (`run_bounded`/`run_dump_json_timeout`; child
  killed on expiry with `yt-dlp did not respond within <N>s`); every yt-dlp network command
  (dump-JSON and stdout pipe) passes `--socket-timeout 20`. yt-dlp is external (not bundled); Settings →
  YouTube auto-installs the official Windows release to `config/tools/yt-dlp.exe` and sets
  `settings.ytdlp_path`.
  **Source cancellation:** `source::spawn_stream_with_cancel(input, start_ms, events,
  cancel: Arc<AtomicBool>)` (existing `spawn_stream` delegates with a never-set token) lets
  the engine store a fresh token per main/preview voice and set it on stop/replace/device
  change/failure/preview stop/replace. A cancelled stream ends promptly and quietly
  (`StreamMsg::End`, no `SourceEvent::Failed`, no failure toast); bounded-channel sends use
  `send_timeout` polling so blocked sends stop promptly on cancel/receiver drop. On Windows
  `YtdlpPipe::read` polls `PeekNamedPipe` (5 ms) checking the token; broken pipe → EOF;
  cancellation aborts; `Drop` closes stdout, kills and waits the child, and joins the
  stderr drain.
- **Storage** (`src/storage/`): `settings.json`, `library.json`, `playlists.json` in config
  dir, `{ "version": 7, ... }` (`SCHEMA_VERSION = 7`), atomic tmp → rotate valid main to
  `.bak` → rename; corrupt main moved to `.corrupt` then `.bak` tried; a file with
  `version > SCHEMA_VERSION` is quarantined to `.corrupt` on load and on save (never
  overwritten or rotated over a good `.bak`); normalize on load. One playlist per scene:
  `scene` is required; normalize drops unbound playlists and duplicate scenes/ids (first
  wins), sets each playlist's `name` to its trimmed scene, and keeps bound playlists even
  if the scene is missing. Settings include `library_view`/`playlist_view`
  (`ItemView::List` default), `item_scale` (`ItemScale::Mid` default; Small/Mid/Large
  serialized `small`/`mid`/`large`, factors 0.85/1.0/1.25, one shared preset for both
  panels), `output_device_selected` (`#[serde(default)]` false; fresh settings with
  `selected=false, output_device=None` auto-select CABLE at startup; changing
  `output_device` sets true and persists including Windows default `None`; echoes/other
  edits keep the flag), `preview_device` (`Option<String>`, `None` = Windows system default output),
  `preview_device_name` (friendly name, empty for default), `preview_volume` (0.5 default,
  0..=1), `scene_transition`
  (`SceneTransition::Crossfade` default), `scene_transition_ms` (0..=2000, default 500,
  shared by all crossfades), `pause_crossfade` (true), `track_crossfade` (true),
  `audio_route` (`AudioRoute::ObsPlugin` default / `Cable`, serde `cable`/`obs_plugin`,
  unknown → `ObsPlugin`; pre-v7 files without the key migrate to `Cable`, v7+ explicit
  values stay), `obs_install_path` (`Option<String>`, default None, trimmed, blank →
  None; there is no `plugin_auto_install` setting), `auto_manage_obs_source` (bool,
  default true), `source_excluded_scenes` (`Vec<String>`, default empty; normalized:
  trimmed, no blanks, deduped), `obs_source_audio_tracks` (`Vec<u8>`, default `[1]`;
  `1..=6`, sorted/deduped, empty allowed; lenient deserializer: array filtered to
  numeric 1–6, entries-but-no-valid-track or non-array/null/wrong type → `[1]`, explicit
  `[]` stays empty, never quarantines settings), and
  `shortcuts: ShortcutSettings` (defaults: play_pause `space`, global_play_pause
  `ctrl+alt+p`, global_play_pause_enabled true, prev `ctrl+left`, next `ctrl+right`, stop
  `ctrl+period`, fullscreen `backquote`, settings `ctrl+comma`, help `f1`, shortcuts `f2`,
  quit `ctrl+q`; `api::canonical_shortcut_binding` is the single modifier/key alias +
  canonical-order parser; `ShortcutSettings::normalize` stores valid bindings canonically
  and invalid text trimmed lowercase; `enabled_conflict` canonicalizes both sides so
  aliases like `control+alt+p` / `alt+ctrl+p` compare equal; used by recording and enabling
  Global Play/Pause). `Settings::normalize` trims `preview_device`/`preview_device_name`,
  collapses a blank `preview_device` to `None`, resets non-finite `preview_volume` to 0.5
  and clamps it to 0..=1, trims `obs_install_path` (blank → `None`), maps unknown
  `audio_route` to `ObsPlugin`, normalizes `source_excluded_scenes` and
  `obs_source_audio_tracks` (1–6 sorted/deduped).
  Schema change = bump `SCHEMA_VERSION` + load old files (v1/v2/v3/v4/v5 load with defaults
  for new fields and playlist name = scene; v4 added `item_scale = mid`; v5 added
  `preview_device = None`, `preview_device_name = ""`, `preview_volume = 0.5`; v6 added
  `output_device_selected = false` so legacy `output_device: null` is not explicit; v7 added
  `audio_route` + `obs_install_path = null`; v8 added `auto_manage_obs_source = true`,
  `source_excluded_scenes = []`, `obs_source_audio_tracks = [1]`; v1–v7 load with defaults;
  pre-v7 settings without `audio_route` migrate to `cable`; v9+ quarantined).
  **Custom themes** (`config/themes/{id}.json`): core-owned file I/O
  (`storage::{load_custom_themes, import_custom_theme, delete_custom_theme,
  create_custom_theme_template, save_custom_theme}`); same template as built-ins (`name`
  optional + `light` + 16 `#RRGGBB` tokens; built-in hex lives single-source in
  `api::BUILTIN_PALETTES`, 11 entries, `muted`/`faint` meet WCAG AA >= 4.5:1 with a unit
  test); id = file stem 1–64 chars lowercased `[a-z0-9_-]+` (all theme-id paths enforce it);
  built-in ids reserved; 256 KB guard; invalid/corrupt files skipped with warnings; atomic
  writes; template creates `custom-theme.json` from Graphite if absent; commands
  `ImportCustomTheme`, `ReloadCustomThemes`, `CreateCustomThemeTemplate`,
  `DeleteCustomTheme`, `SaveCustomTheme { id, palette }` (Theme maker is draft-only: no
  commands/writes while editing; draft survives tab/screen navigation, Esc closes it only
  on Settings → Appearance, header has Save theme + Cancel, footer Reset colours; token
  text shown only when distinct (`panel_deep`, `card_hover`, `border_soft`,
  `accent_soft`) with `label (token)` tooltips; Save validates name+hex, writes once via
  `storage::save_custom_theme`, reloads, selects the theme, dirties settings only when
  selected id changes, identical saves skipped; editor stays open pending until snapshot
  confirms, engine error keeps draft + inline error, 8 s timeout keeps draft + inline
  error and retry keeps id, buttons disabled pending; overwrite custom id allowed; backend
  allows empty name with display fallback to id; UI shows a confirmation `Delete theme?` /
  **Delete theme** before `DeleteCustomTheme`; Custom themes rows below the card grid with
  Use when not active (active row only Active pill), Edit + separate delete control;
  built-in cards equal height via `Heights::BUTTON_SM` title row; **Create JSON
  template** label); results in `Snapshot.custom_themes` plus generic `Snapshot.notice` toasts;
  unknown/deleted selected theme resets to Graphite. `themes/` folder = 14 importable
  user themes (9 dark + 5 light, validator 14/14, 1573 checks) + `themes/README.md` +
  `themes/preview.html`; six promoted built-ins (Ember, Mosslight, Foundry, Nordic Frost,
  Oatgrass, Lavender Haze) live in `api::BUILTIN_PALETTES` and were removed from that pack;
  `themes/README.md` custom-theme steps fixed in 33a5f60.
- **Automatic OBS source management & two-way sync** (`src/core/auto_source.rs`,
  `src/core/engine.rs`, `src/obs/`, `src/ui/settings/source_management.rs`):
  `auto_manage_obs_source` default true; managed scenes = OBS scenes minus
  `source_excluded_scenes` (exact trimmed/case-sensitive); target scenes = managed scenes
  with a bound playlist that has >= 1 item; cleanup scenes = all managed scenes; excluded
  scenes never auto-changed/cleaned/auto-started (manual Set up/Remove still work
  everywhere). Engine sends `ObsCommand::SyncAutoSources { generation, route,
  target_scenes, cleanup_scenes, cleanup_sources, audio_tracks }` only when its signature
  changes; monotonic `generation` guards stale `AutoSourcesSynced { generation, route, ok,
  changed, added_scenes, removed_scenes, cleanup_failed, message }` (worker skips
  superseded queued syncs). Pending cleanup = bounded/deduped exact `CleanupSource { route,
  name }` entries (never active route+name): route changes and `obs_source_name` renames
  queue old exact names for both routes, rapid switches/renames accumulate, returning to a
  route cancels its pending cleanup; cleanup runs once the active source is ensured or no
  longer needed (runs with empty targets without creating inputs), verifies kind via
  GetInputList, never deletes inputs, missing input is confirmed no-op, wrong-kind left
  alone, cleanup failure sets `cleanup_failed: true` and keeps entries for retry; confirmed
  entries dropped. Limitation: stale inactive-route/old-name items in scenes excluded at
  cleanup time or appearing later are not retroactively cleaned once confirmed. Runtime
  `ObsState.auto_source_error` = last auto-sync failure (one deduped Warning per distinct
  message; cleared on success, auto off/toggle, route change, disconnect/reconnect,
  successful setup/Setup click); `ObsState.auto_source_suppressed` = automatic placement
  paused after successful manual `SourceRemoved ok` until Setup click/successful setup,
  route change, auto-manage toggle/reconnect, or disconnect (cleared on reconnect too).
  Worker ensures active-route source by exact `api::obs_source_name` (plugin `"<base>
  (Direct)"`, cable `"<base>"`): plugin route needs plugin kind else ok=false no
  changes/no cleanup; creates only in a target scene (nothing when targets empty);
  monitor NONE best effort; always applies `SetInputAudioTracks` (track failure fails sync
  before scene items); adds enabled top-level item only where missing (existing/disabled
  left alone — never re-enables, never duplicates); cleanup removes each cleanup source's
  exact kind-verified top-level items from cleanup scenes. Top-level scene items only;
  items inside OBS groups are not seen/changed. Auto-start rule: when auto sync added the
  source to the live/program scene and playback is `Stopped` (not `Paused`) and scene not
  excluded and playlist non-empty/not paused and `manual_stopped` is false, start via
  `start_for_on_enter`; playing/paused untouched; manual Stop is never overridden (cleared
  by real scene change or explicit user play). Manual `Command::RemoveObsSource { route }` →
  `ObsCommand::RemoveSource { route }` → `ObsEvent::SourceRemoved { ok, changed, message }`:
  exact-name only for both routes (no adopting other plugin inputs), removes all matching
  top-level scene items in all scenes incl. disabled/duplicates, never inputs, leaves OBS
  group children; engine sets `obs.setup_message` + `setup_ok`; notices Success (ok &&
  changed), Info (ok && !changed no-op), Warning (failure); `changed` true iff an item was
  removed; wrong-kind collision ok=false; manual SetupResult/SourceRemoved do not
  immediately resync. `SetupSource { route, audio_tracks }` applies tracks (track error
  fails setup; ok clears suppression/error and reconciles). Track lifecycle: desired
  selection applied on connect/route change even with auto off; `ApplySourceAudioTracks` →
  `SourceTracksApplied { ok, route, audio_tracks, source_found, message }`; missing
  exact-name input ok no-op `source_found:false` NOT confirmed (saved selection applied
  when source appears BEFORE adopting OBS tracks); wrong-kind/set error ok=false
  `source_found:true`; failed/timed-out (5 s) apply retries once (max 2), then deduped
  Warning and reverts to observed OBS value next observation; stale failure never clears
  newer pending; failed track read never reuses previous route's tracks. `WatchSource
  { route }` polls while connected (1.5 s `SOURCE_POLL_INTERVAL` input presence +
  GetInputAudioTracks; scene presence scan first/changed/every 4th poll ≈ 6 s, 2 s overall
  `SOURCE_POLL_BUDGET` aborting remaining scans on failure, 750 ms per request, cached
  scene list, no polling disconnected, malformed track log once per route, survives
  deferred/session loss/reconnect, re-sent on Connected) and emits `SourceObserved` only
  on change; engine updates runtime-only `ObsState.source_presence` (`ObsSourcePresence`,
  never persisted) which drives UI status + reconcile, and adopts OBS-side tracks into
  settings only when confirmed, no apply pending, active route, observed differs (no echo
  loop; dirty only on real change). Engine event handlers return whether snapshot-visible
  state changed; stats-only `PluginEvent::Link`, stale preview/source chatter, unchanged
  `Activity` and no-op/wrong-route `SourceObserved` skip snapshot publish/repaint. Mock OBS
  supports Get/SetInputAudioTracks, SyncAutoSources, GetSceneItemList etc. No per-poll
  disk writes or settings dirtying on no-op observations; polling only while connected.
- **Covers** (`src/covers/`): blocking `load_cover(track, cache_dir, size)` on worker
  threads only (local embedded art via `lofty` or folder/stem files; YouTube thumbnail
  `i.ytimg.com/vi/<id>/mqdefault.jpg`), 96×96 RGBA, disk cache `config/covers/` named
  `{hash16}-{size}.rgba` with a source-only hash prefix shared by all sizes (read from
  cache before extracting/fetching; persists across restarts; corrupt regenerates), bounded
  in-memory caches (64 entries in core, oldest-first; 64-entry viewport-driven LRU in UI).
  When no real cover exists, the engine supplies a deterministic synthetic showcase cover
  via `covers::showcase_cover_for_track` (`src/covers/fallback.rs`: `SHOWCASE_COUNT = 8`
  palette gradients; index = FNV-1a over normalized local path or trimmed YouTube URL plus
  title; stable across restarts/eviction; generated on demand and never written to the
  disk cache; real art is still checked/preferred on reload), so `CoverLoaded` normally
  carries `Some(cover)` (missing only if the loader thread itself fails to spawn).
  Core loads lazily on `Command::RequestCover(track_id)` and publishes `Snapshot.covers`;
  if the core cache already holds the cover it re-emits `CoverLoaded` so an evicted UI copy
  returns. The UI never touches image files; rows/cards report viewport visibility through
  `.on_visible` and clear it with `.on_unmount` into per-panel
  `AppState.cover_visible` (`CoverVisibility { library, playlist }`; a shared track stays
  wanted until both panels release it; stale ids are pruned on library/playlist changes).
  Wanted covers are visible selected-playlist items (intersected with the current
  playlist's items) first, then visible library ids in display order
  (`wanted_cover_ids`, capped at 64); the UI evicts off-screen LRU entries and re-requests
  on scroll/filter (`sync_covers`/`request_missing_covers`, unit-tested).
  `RemoveTrack` calls `covers::remove_cached_cover` (deletes all real-cover sizes of that
  source) only when no remaining library track shares the prefix. Demo fixtures
  (`src/ui/demo.rs`) use the shared generator (`showcase_cover`/`SHOWCASE_COUNT`) for every
  demo track in both List and Box views; `demo-settings-audio` supplies mock output devices
  so both Audio pickers render. Crates: `lofty` (MIT OR Apache-2.0),
  `image` (MIT OR Apache-2.0).
- **App icon & Windows resource** (`src/icon.rs`, `assets/`, `build.rs`): `assets/icon.png`
  (512×512 RGBA master) is embedded with `include_bytes!`; `icon::decode_png` /
  `icon::resize_rgba` feed `icon::tray_pixels()` (32 px colored tray icon) and
  `icon::apply_window_icon` (`rune::set_app_icon`, skipped in headless runs).
  `build.rs` uses the build-dependency `winres` (MIT, build-time only) to embed
  `assets/app.ico` (16–256 multi-res) and ProductName/FileDescription/ProductVersion into
  the Windows exe. `assets/make_icon.py` (Python + Pillow, dev-time only) regenerates the
  icon set; no third-party fonts or images, no runtime dependency.
- **yt-dlp installer** (`source::install_ytdlp`): `Command::InstallYtdlp` downloads the
  official Windows release
  (`https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe`) into
  `config/tools/yt-dlp.exe` on a worker thread, verifies `--version`, then sets
  `settings.ytdlp_path`. Progress/result in `Snapshot.ytdlp_install`. Failures leave
  settings unchanged; yt-dlp is never committed.
- **F-01 OBS plugin (landed 2026-12-23, separate GPL component + app integration):**
  `plugin/src/plugin.cpp` (C++17 libobs audio source `obs_music_manager_source`, display
  `Obs Music Manager (Direct)`) connects as a named-pipe client to
  `\\.\pipe\obs-music-manager-audio-v1` with overlapped I/O, speaks protocol v1 (version
  0.1.0; `HELLO`, `ERROR`, `AUDIO` 3860 B = 20-byte header + 960 f32, `CREDIT`, `STATE`,
  `STATUS`, `PING`/`PONG`), buffers 10 ms/480-frame 48 kHz stereo f32 packets into an
  8-packet ring, prefills 2 packets and emits 48 kHz stereo f32 planar audio via
  `obs_source_output_audio` at 100 Hz on a monotonic grid (underrun → silence; reconnect
  500 ms/1 s; properties/log). Phase 0 verified E2E on portable OBS 33.0.3 (6 s 440 Hz
  recording, mean −15.1 dB / max −11.4 dB, 26 ms plugin-internal handoff→output). Phases
  1–4 app side: always-on pipe server (`src/plugin/{mod,protocol,server}.rs`),
  `CableSink`/`PluginSink` routes (`src/audio/{sink,plugin_sink}.rs`), schema v7 added
  `audio_route`/`obs_install_path` (v8 switched the default to `obs_plugin`), plugin OBS
  source setup, manual-trigger installer
  (`src/plugin/install*`, `plugin-pending.json` marker, UAC `--plugin-helper` with payload
  exception on elevated uninstall and helper log `plugin-helper.log`, staging/backups,
  invalid-folder exposure), Settings → OBS route/link/install UI + Help, and release
  packaging (app zip with `plugin\` payload + standalone plugin zip). **No auto-install on
  detection/handshake/route change, no `plugin_auto_install`**; startup/OBS-exit auto-apply
  only honors the pending marker and applies directly without elevation (never auto-UAC;
  denied stays pending/`NeedsElevation`), no hashes/manifests; OBS plugin default on
  fresh installs since v8 (pre-v7 settings stay Cable), no silent
  fallback; crossfade-safe position helper shared by UI/Prev/Stop/Pause/saved resume/route
  and device switches. `plugin/README.md` has payload layouts and build/install/test steps;
  the DLL is a release build output, never committed.
- **OBS** (`src/obs/`): worker retries with backoff on the last `Connect` config; emits
  `Connected`/`Disconnected`/`Scenes`/`CurrentScene`/`SetupResult`/`SourceRemoved`/
  `AutoSourcesSynced`/`SourceTracksApplied`/`SourceObserved`, plus `WatchSource` 1.5 s poll
  while connected only, and `Activity { streaming, recording }` (initial query runs before
  `Connected` is emitted —
  event order `Activity → Connected → Scenes` — then polls every 500 ms while connected;
  timeout/generic failures retain the last-known streaming/recording value so an active OBS
  never looks idle; 204/`UnknownRequestType` disables that request and forces its value
  false; feeds `ObsState.streaming/recording` and the plugin installer guards).
  `Connected.version` is
  the **obs-websocket** version from the Hello frame (not the OBS Studio version): UI shows
  status bar `OBS connected · WebSocket {version}`, Settings → OBS and Log
  `Connected to OBS (WebSocket {version})`; demo log fixture `Connected to OBS (WebSocket
  5.5.0)`. `ObsEvent::Disconnected` clears `obs.scenes`/`obs.current_scene` so stale scene
  cards/false LIVE badge disappear (`scenes.rs` LIVE also requires `obs.connected`) while
  `live_scene`/playback continue; reconnect repopulates. `SetupSource { route }` is
  idempotent and route-aware: cable route ensures `wasapi_input_capture` input
  `source_name` on the `CABLE Output` endpoint, monitor NONE and enabled scene item in every
  scene (re-enabling disabled items via `SetSceneItemEnabled`; counts + failures); plugin
  route checks `GetInputKindList` for `obs_music_manager_source`, reuses an existing plugin
  input (prefer exact derived `"<source name> (Direct)"` else first sorted) or creates it
  (enabled, no settings), monitor NONE best effort, enabled in every scene, wrong-kind
  collision/actionable missing-plugin error, never touches the cable input. `SetupResult`
  goes through the engine notice/toast path (Success on ok, Warning on failure) in addition
  to `obs.setup_message`/log; Settings → OBS shows `obs.setup_message` in the source/setup
  area (Manage & details source actions, Done summary tiles, wizard source step) and
  disables **Set up OBS source** while offline (`OBS is offline — reconnect first`);
  `obs.setup_message` is cleared on route change, OBS disconnect, and fresh connect/session
  (SetupResult notices remain Success/Warning); successful setup clears
  `auto_source_error`/auto_source_suppressed and reconciles; Done also completes from live
  presence. Source is
  immediately sent to `current` when
  its `Scenes`/`CurrentScene` event implies a change from the last live scene. Scene
  discovery (`Scenes`/`CurrentScene`) also drives auto-creation of the scene's one playlist.
- **UI** (`src/ui/`, Rune + rune-kit): driven solely by `Snapshot`; uses rune-kit's
  `shell::Dock` + `DockLayout` for the rearrangeable panels (Library, Scene Playlist, Scenes),
  custom titlebar with a full-width 1 px bottom divider (`Heights::DIVIDER`), File (Settings,
  Help, Keyboard shortcuts, Exit) and Docks (Reset docks, Fullscreen selected pane) menus,
  transport bar, status bar, six compact Settings tabs (OBS, Audio, Playback, YouTube,
  Appearance, About) with a left nav and a **Help & Guide (F1)** button (no per-tab page
  headings; reduced copy/hints; Help holds detail), Help guide, Keyboard shortcuts screen.
  Modules: `mod.rs` (state/poll/run/layouts/cover LRU), `demo.rs` (demo scenes/fixtures),
  `shortcuts.rs` (parsing/validation/capture/global registration), `chrome.rs` (top
  bar/menus/dialogs/toasts), `track_widgets.rs` (shared item surfaces), `theme_editor.rs`
  (Theme maker draft state + validation/contrast helpers), and `settings.rs` +
  `settings/{common,obs,audio,playback,youtube,appearance,about,source_management}.rs`
  (OBS tab is the blended checklist/wizard/route-tiles/Done-summary/Manage-&-details tab;
  `source_management.rs` = automatic source management card + OBS audio tracks card).
  - **Spacing tokens are mandatory:** all spacing/padding/gaps/radii/control heights come
    from `Space` / `Radius` / `Heights` / `Widths` in `src/ui/theme.rs` (`Space` XXS..XXL =
    2,4,6,8,12,16,24; `Radius` SM..XL = 4,6,8,10, XXL=14, PILL=999; `Heights` TOP_BAR=40,
    PANEL_HEADER=34, ROW=34, BUTTON_SM=26, BUTTON_MD=30, TRANSPORT=78,
    TRANSPORT_BUTTON=38, STATUS=28, COVER_LIST=28, COVER_GRID=112, COVER_CARD_W=124,
    MIN_PANE=220, DIVIDER=1, DIALOG_LOG_H=480, Settings ladder BUTTON=38, BUTTON_SM=34,
    BUTTON_LG=40, ICON_BUTTON=38, NAV_ROW=40, WIZARD_CTA/BADGE=44, WIZARD_DONE_BADGE=48,
    SETUP_ROW=36, DIALOG_BUTTON=28; `Widths` for settings/fields/sliders/time/
    index/toast max plus SETTINGS_NAV=176, SETTINGS_CONTENT=760, THEME_CARD=160,
    CAPTION_BUTTON=40, DIALOG_SM=440,
    DIALOG_LOG_W=760, PLAYLIST_ON_ENTER=210, GROUP_INDENT=11). Box cards: `COVER_GRID` = `COVER_CARD_W - 2 ×
    Space::SM` (124 − 12 = 112), so the cover fills the content box with equal 6 px padding
    on all four sides at every scale (Mid 124×188, Large 155×235); outer card radius
    `Radius::XL`, inner cover/rows `Radius::MD` in both panels.
    No raw geometry numbers for these outside `theme.rs`/tokens. `ItemMetrics::new(scale)`
    scales rows/cards/covers/titles/tags/metadata/padding from these tokens for the shared
    `item_scale` preset (Small 0.85 / Mid 1.0 / Large 1.25) in both panels. Transport bar: full-width seek
    row on top; bottom row has now-playing left (subtitle labelled `Scene: X` or
    `No active scene playlist`, playlist name only if it ever differs), prev / play / stop /
    next exactly centered (`Heights::TRANSPORT_BUTTON` = 38 px, larger icons), mode +
    volume right. Selected Shuffle/Ordered segment uses a high-contrast accent fill with
    inverse text (`SegmentedLook` + per-segment tint; light palette uses `accent_text`).
    When no scene playlist is active (`active_playlist_id` is `None`), the mode segment is
    built with no selected segment, both segments `State::Disabled`, `.aria_disabled(true)`
    and no `.on_pick` (visibly disabled and non-interactive offline/empty state).
    Play/Pause is the only pause control (no separate paused toggle, no paused badge);
    Play is disabled when the active playlist is empty. Error chip shows "Playback error"
    with full tooltip/aria and opens the Log on click or Enter/Space.
  - Panes: click a pane to select it (subtle accent outline); `~` (default = unshifted
    backquote, displayed `~`, configurable) or Docks → Fullscreen selected pane toggles
    maximize/restore of the selected pane; the per-pane maximize button is gone; minimum
    pane width 220 px (`Heights::MIN_PANE`).
  - Panels: Library and Scene Playlist have **List** (rows + small cover) and **Box**
    (cover-card grid) via `settings.library_view` / `playlist_view` (Settings →
    Appearance); lazy covers through `Command::RequestCover` + `Snapshot.covers`
    (temporary placeholder while loading; deterministic showcase fallback when no real art
    exists; UI viewport LRU via `on_visible`/`on_unmount` into
    `CoverVisibility { library, playlist }`). Box cards
    center covers, reserve a fixed two-line title area (`ItemMetrics::title_height`, max 2
    lines), equal heights, consistently aligned remove X; cover fills the card content box
    with equal padding (`COVER_GRID` 112, card 124 wide at 100%, outer radius `Radius::XL`,
    inner cover radius `Radius::MD`). Both panels share
    `track_widgets::{track_surface, kind_tag, cover_block, meta_row}`: playing = selected
    fill + soft accent border; selected = accent border (selection wins); no tiny indicator
    columns/glyphs (Library List now highlights the playing row). Library has Import files +
    Import folder (Rune `open_files`/`open_folders`) and the window root accepts dropped
    files/folders (`on_drop_files`); core scans folders on `omm-import` (path-only
    references, supported extensions no Opus). Library selection footer: **Add to {Scene}**
    (primary when the selected scene has a playlist), **Add to…** (menu of playlists), **New
    group**, **Delete** (confirmed; files untouched); "Add selected (N)" lives in the Scene
    Playlist footer. Playlist rows/cards drag-reorder; List rows also have Move up / Move
    down buttons, and a focused item in either view reorders with Alt+↑ / Alt+↓; drag a
    library track/card or selection onto Scene Playlist to add it;
    click selects/highlights a playlist item, blank click or Esc clears; selection clears
    on scene change; deleting the Show group resets to All with a fallback empty state.
    **Delete key** (`ui/mod.rs::delete_action`, main screen only, ignored with overlays/
    confirm/log open, text editing, shortcut recording, other screens or empty selection;
    configurable shortcuts keep precedence): Library selection → opens the existing
    `Confirm::RemoveTracks` dialog (same as footer Delete); selected Scene Playlist item →
    removes it from that scene's playlist via `Command::RemoveFromPlaylist` (same as ×;
    library/file untouched). When both selections exist the selected pane decides (Scenes
    pane deletes nothing); Help/Guide and the shortcuts screen list Delete.
    The Scene Playlist panel edits on-enter and items only — the name is read-only and
    equals the scene (no rename/pencil/inline edit, no duplicate binding row);
    Shuffle/Ordered and Play/Pause live in the transport bar; no create/delete/assign/unbind
    controls anywhere. Scenes panel shows each scene's track count only (`♪ Empty` /
    `♪ N tracks`), no duplicate OBS connection indicator (status bar only; realistic
    offline empty-state remains). Library selection: a plain click/Enter/Space selects only
    that track and toggles its Library preview (`library::preview_command_on_select`: same
    playing preview track → `StopPreview`, else `PreviewTrack`); Ctrl/Cmd/Shift selection
    only adjusts the selection; blank click or Esc clears Library selection and sends
    `StopPreview` when preview is active (`ui/mod.rs`). Settings → Audio has a **Library
    preview** card: `settings-preview-device` select (System default + devices; persisted
    `preview_device`/`preview_device_name`) and `settings-preview-volume-slider` (0–100%,
    default 50%, live `SetPreviewVolume` persisted; changing the preview device stops an
    active preview). `Snapshot.preview` exposes `PreviewView { track_id, title, state }`.
  - **Keyboard activation** (`widgets::key_activate`/`is_activate_key`): Enter/Space
    activates Settings tabs, theme cards, Playback on-enter radio rows, Library/Playlist
    rows and cards (Library plain activation selects and previews/toggles preview like a
    click), scene cards, group toggles, error chip, toast close and caption
    buttons; Settings tabs and Playback radio rows also move with arrow keys (focus moves
    with `tx.focus`); Alt+↑ / Alt+↓ reorders a focused Scene Playlist item (List and Box);
    the fixed `Delete` key confirms/removes the current selection as above.
    Built-in palette `muted`/`faint` pass WCAG AA contrast on
    `bg`/`panel`/`panel_deep`/`card`/`card_hover` for all 11 palettes incl. Latte
    (unit-tested); light semantic inks (`accent_text`, `purple_text`, `amber_text`,
    `red_text`) also meet AA on light surfaces; Latte `text #3A3D52`, `muted #414459`,
    `faint #484B62`.
  - **Settings drafts & transport scrub**: draft inputs (`obs_host`/`obs_port`/
    `obs_password`/`obs_source`/`ytdlp`) sync via `DraftBaseline` + `sync_draft_texts`:
    first sync populates all; later snapshots update only an unfocused draft whose saved
    value changed; focused drafts preserved while baseline advances, so multi-field edits
    survive playback/retry snapshots. Transport seek display uses `ScrubOverride
    { track_id, target_ms }` + `scrub_should_clear`: cleared when playback stops/fails
    (not Playing/Paused), track changes/disappears, or position is within 1500 ms of the
    target. Log dialog body is padded (`body_padded(true)`).
    **Optimistic settings overlay:** `AppState.pending_settings: Option<PendingSettings
    { settings, at }>` (1 s timeout) + `AppState::settings()` returns the pending overlay or
    snapshot settings; `update_settings(f)` composes on `self.settings()`, normalizes,
    mirrors `output_device_selected = true` when `output_device` changed, stores pending and
    sends `UpdateSettings`; `set_volume`/`set_preview_volume` update pending and still send
    `SetVolume`/`SetPreviewVolume`; theme/OBS/yt-dlp/shortcut edits compose through it; UI
    reads (settings tabs, transport volume, shortcuts, Help shortcuts, minimize-to-tray
    close decision, views/scale) use `settings()`; `poll` clears pending on a matching engine
    snapshot or after 1 s, `load_demo` clears it; rapid edits within one 200 ms poll window
    compose instead of overwriting.
  - **Engine notices**: `poll` reads `Snapshot.notice` plus the bounded
    `Snapshot.recent_notices` history (latest 8, oldest→newest); each new `seq` shows once
    via the matching toast kind
    (Success/Info/Warning/Error) and toasts queue instead of overwriting a visible toast.
    Log is consistently called "Log";
    status ticker is prefixed `Last log:` and rendered by `friendly_log_line` (`info` omitted,
    `warn`/`error`/`debug`/`trace` shown as `Warning:`/`Error:`/`Debug:`, no raw lowercase
    level keys; the Log dialog still shows uppercase levels); Refresh scenes is disabled while
    OBS is offline.
  - Shortcuts: all non-media bindings configurable in File → Keyboard shortcuts
    (`ShortcutSettings`; Change/record per action, Esc cancels recording; binding parsing/
    canonicalization and alias/comparison helpers live in `api::canonical_shortcut_binding`
    and the UI `shortcuts.rs` delegates to them; validation via shared
    `ShortcutSettings::enabled_conflict` comparing canonical forms rejects reserved Escape,
    conflicts, invalid and unmodified-global bindings; Global Enabled switch also rejects
    an empty/conflicting binding with the inline error; Reset to defaults; error banner;
    Play/Pause button; fixed media keys reference).
    Defaults: Space play/pause, Ctrl+Alt+P global play/pause, Ctrl+Left/Right prev/next,
    Ctrl+. stop, `~` backquote pane fullscreen, Ctrl+, Settings, F1 Help, F2 Keyboard
    shortcuts, Ctrl+Q quit.
    Runtime global registration via `AppHandle::register_shortcut`/`unregister_shortcut`
    (headless skips OS hooks; errors in screen + error toast). Media keys
    Play/Pause/Next/Previous fixed. Changes save via `UpdateSettings`. Esc hierarchy: close
    overlay/dialog/log → leave screen → on Main clear playlist/library selection. Fixed
    `Delete` acts only on Main (see above; not a configurable binding). While a text field
    is focused, shortcuts are blocked unless the binding carries a command modifier
    (Ctrl/Alt/Super) or is a standalone non-text key (`shortcuts::binding_allowed_while_editing`
    permits Ctrl/Alt/Super chords and `f1`–`f24`/`printscreen`; plain text keys stay blocked) —
    used by the `on_key` guards for Quit, Settings, Help and Shortcuts.
  - Toasts (`ToastKind`): top-right below titlebar, responsive up to 560 px, wrap long text,
    click/close dismiss; Success 3.2 s (check/accent), Info 4.5 s (music note/purple),
    Warning 8 s (triangle/amber), Error 9.5 s (distinct error glyph separate from Warning,
    red border/fill); each kind has its own icon/tone/fill; errors show full text; bursts
    queue rather than overwrite. Demo scenes include `demo-toast-error` /
    `demo-toast-warning`; `demo-scaled` (Large), `demo-box-scaled` (Large),
    `demo-scaled-small` (Small), `demo-custom-theme`, `demo-offline` (realistic offline
    shape), `demo-box-latte`, `demo-settings-audio` (mock `AudioDevice` list so the output
    and preview pickers both render; preview volume 50%), `demo-settings` (Settings screen),
    `demo-settings-audio-plugin` (plugin route + VB-Cable-only device note),
    `demo-settings-obs` (route/link/install card), `demo-setup-message`,
    `demo-plugin-route-offline` (plugin route chip/status + offline link queue),
    `demo-plugin-connected`, `demo-plugin-upgrade` (staged + Restart OBS now),
    `demo-plugin-elevation` (NeedsElevation), `demo-plugin-deferred`, `demo-plugin-error`,
    `demo-plugin-rejected` (invalid folder: `(not valid)` + **Use automatic discovery**),
    `demo-plugin-incompatible`, `demo-plugin-working`, `demo-plugin-outdated`,
    `demo-plugin-nohandshake`, `demo-plugin-unsupported`, `demo-plugin-selected-folder`,
    `demo-confirm-uninstall-plugin`, `demo-wizard-*` (incl. `demo-wizard-live-done`,
    `demo-wizard-auto-source-error`), `demo-settings-cable`,
    `demo-settings-source-management(-offline)`, `demo-source-no-scenes`,
    `demo-source-stale-exclusion`, `demo-source-paused`, `demo-auto-source-error`,
    `demo-audio-tracks-empty`, `demo-confirm-remove-obs-source(-cable)`,
    `demo-theme-maker`, `demo-theme-maker-edit`, `demo-theme-maker-error`; UI smoke
    69 scenes / 138 runs current, all pass (list in `scripts/ui-smoke.ps1`, latest run in
    `plan.md`). Settings → OBS is the blended guided tab: top card with numbered checklist,
    step-by-step wizard panel (Checklist row opens that step; Back/Continue; primary CTA),
    large route tiles (**OBS plugin (direct)** default with VB-Cable-optional copy + compact
    checklist status `OBS plugin (direct) · default`; **VB-Cable (optional)** tile plugin
    hint only for non-ready plugin states; applies via `SetAudioRoute`), Done summary
    **"You're set up"** with three C-style action tiles (Connect to OBS, OBS plugin, OBS
    source). Done derives from **live presence** too: `source_found` + all non-excluded
    song-bearing scenes present & enabled (zero song-bearing scenes needs `source_found`)
    OR successful manual setup message, so it persists across restart/reconnect.
    **Manage & details** cards render below the wizard in every state, skipping only the
    card matching the currently expanded step (Connect→Connection, Route→Audio route,
    Plugin→Plugin details) so audio tracks/exclusions are reachable before Done:
    Connection (collapsed when connected; header summary + Save, Save hidden until fields
    expanded; Edit/Done; Reconnect/Refresh scenes), Audio route, Plugin details
    (handshake/install; invalid-folder `(not valid)` + **Use automatic discovery** inline
    first viewport at both sizes; `Bundled plugin v0.1.0`; install button label follows
    state: Install plugin / Update plugin / Reinstall plugin), OBS audio tracks 1–6
    (`source_management.rs`; amber `No tracks selected — OBS won't record or stream this
    source` warning), Automatic source management (switch note: placement/cleanup only,
    tracks always applied; error row from `auto_source_error`; paused hint from
    `auto_source_suppressed`; per-scene status Present / Disabled in OBS / No songs —
    skipped / Not present / Excluded; stale saved exclusions as checked `Not in OBS` rows;
    connected-empty vs offline copy), and source actions (Set up disabled offline, Remove
    source from all scenes with confirm dialog for the current route noting the automatic
    placement pause while auto management is on; result in `obs.setup_message` + `setup_ok`,
    cleared on route change/disconnect/fresh connect). Wizard steps are
    Connect → Route → Plugin (plugin route only) → Source → Done; source step shows the
    auto-source error inline and checklist shows `Automatic source sync failed`. Password field accessible
    name verified via labelled outer `obs-password` wrapper + descendant `password-input`
    role (Rune redacts secure node internals in headless trees). UI code uses
    `crate::plugin::PROTOCOL_VERSION` and `crate::plugin::compare_spoken_version` (no local
    duplicate parser); protocol mismatch reads `Plugin protocol {p} is incompatible —
    update Obs Music Manager.` (or `Plugin protocol unknown is incompatible — update Obs
    Music Manager.`), while an unrecognised/empty protocol-1 version reads `Plugin reports
    an unrecognised version — reinstall or update the plugin.` NoHandshake suppresses the
    inline note (link/detail already guide to Set up OBS source). Settings → Audio disables
    the output device picker on the plugin route with a VB-Cable-only note; preview stays
    its own device. Help's intro is truthful: the app changes OBS automatically only for
    source management when enabled (keeps the active route source in scenes with songs,
    swaps sources on route change); OBS audio track selection is always applied and kept
    in sync when the source exists (even with the switch off). It also changes OBS on
    explicit **Set up OBS source**, **Remove source from all scenes** (pauses automatic
    placement while auto management is on until Setup click / route switch / auto toggle),
    plugin Install / Update / Reinstall, confirmed Uninstall plugin, or **Restart OBS
    now**; automatic management never installs the plugin. Help covers automatic source
    management + excluded scenes (statuses Present / Disabled in OBS / Not present /
    No songs — skipped / Excluded, stale saved exclusions shown `Not in OBS` and
    untickable) + auto-sync errors in card and wizard + tracks 1–6 (amber no-tracks
    warning) + two-way sync (1.5 s while connected; tracks/presence changes reflect back;
    disabled items never re-enabled; top-level scene items only) + **OBS plugin (direct
    audio)** + Theme maker labels/behavior.
  - Themes: **11 built-in palettes** — dark `graphite`, `macchiato`, `mocha`, `frappe`,
    `ember`, `mosslight`, `foundry`; light `latte`, `nordic-frost`, `oatgrass`,
    `lavender-haze` (hex single-source in `api::BUILTIN_PALETTES`/`BUILTIN_THEME_IDS`,
    `muted`/`faint` WCAG AA on bg/panel/panel_deep/card/card_hover for all 11 incl.
    Latte) plus custom themes from `Snapshot.custom_themes` resolved in memory by
    `theme::resolve_palette` (UI does no theme disk I/O). Settings → Appearance: built-in
    cards in a balanced 4-column grid (`Widths::THEME_CARD` 160, 4+4+3; single display
    title, no lowercase id subtitle; equal height via `Heights::BUTTON_SM` title row);
    **Create theme** primary button (`theme-create`) opens the draft-only **Theme maker**
    (`theme_editor.rs`: name required on save, Dark/Light, Start from any built-in/custom,
    16 hex inputs + live swatches/preview + non-blocking **Text contrast** hints; **Save
    theme + Cancel in the editor header** visible at 960×600, **Reset colours** in footer;
    technical token text only where distinct (`panel_deep`, `card_hover`, `border_soft`,
    `accent_soft`), every row tooltip `label (token)`; draft survives tab/screen
    navigation; Esc closes editor only on Appearance; new id = slug from name unique with
    `-2`…; editing keeps id; no commands/writes until Save sends one `SaveCustomTheme`;
    editor stays open pending until snapshot confirms, buttons disabled pending; engine
    error keeps draft + inline error; 8 s timeout keeps draft + inline error and retry
    keeps id; invalid draft stays open with inline error). Custom themes are compact rows
    in the **Custom themes** list below the grid (not cards) with **Use** when not active
    (active row only an **Active** pill), **Edit** (`theme-edit-<id>`) and a separate
    delete control outside the card row, confirming (`Delete theme?` / **Delete theme**)
    before `DeleteCustomTheme`. Also Import theme… (JSON dialog), **Create JSON
    template**, Reload. Call them built-in palettes/themes in user-facing text — no
    third-party "inspired by" wording; legacy MIT source-attribution comments stay in
    code. `themes/` folder = 14 importable user themes (9 dark + 5 light;
    `themes/README.md`, `themes/preview.html`, `themes/validate_themes.py` passes 14/14 =
    1573 checks); six promoted themes are built in; `themes/README.md` custom-theme steps
    fixed in 33a5f60.
  - About: one credits card with grouped sections inside it (User interface, Audio,
    Networking & data, External tools (not bundled)) with license pills, including
    **Bundled OBS plugin** ("Obs Music Manager OBS plugin", GPL-2.0-or-later); license
    sentence is truthful: "License identifiers and dependency
    notices are listed in THIRD_PARTY_NOTICES.md; full license texts live in each package's
    repository." `THIRD_PARTY_NOTICES.md` stays in sync with `Cargo.lock` (222 third-party
    packages as of round 5: 161 crates.io + 61 Rune git).
  `ui::run` keeps the window on Rune's **CPU painter** (`app.cpu_first(CpuFirst::Only)`)
  unless `RUNE_CPU_FIRST` is set — that is the ~15 MB window-idle / ~3.5 MB hidden private working set vs ~54 MB on GPU;
  don't remove it. Tray (Show/Hide, Play/Pause, Exit) + `keep_running` + close-to-tray when
  `minimize_to_tray`, single instance (`dev.obsmm.obsmusicmanager`), start-minimized. Headless
  `--scene demo*` scenes freeze on `Snapshot::demo()`; a normal run follows the live core.
  `ui/` also reads/writes `config/dock_layout.json` (the one exception to UI-never-touches-files;
  saved synchronously + atomically, Reset docks removes it synchronously).
  The Settings → Audio device list is fetched lazily on opening that tab / Refresh devices
  (`spawn_devices`), not from the first poll; the same list feeds both the OBS output
  device picker and the Library preview device picker.

## Conventions

- New feature → follow `docs/BACKLOG.md` §3 (playbook) and `SPEC.md`: backlog row → data
  (`#[serde(default)]` + normalize + version) → core logic + tests → commands/events →
  Rune UI (with headless snapshot) → settings/failure paths → docs (`SPEC.md` if behaviour
  changes, `plan.md` checkbox, README/Help) → gates + memory check.
- Fixed budgets (`SPEC.md` §1.1): hidden idle ≤ 12 MB, window idle ≤ 20 MB, streaming
  ≤ 30 MB flat. Anything that changes that must be measured and recorded.
- Settled decisions (`SPEC.md` §10) are not re-litigated: **OBS plugin (direct) is the
  default audio route on fresh installs** with VB-Cable optional behind the audio sink
  (pre-v7 settings without `audio_route` migrate to `cable`; explicit v7+ values stay;
  preview/tone mixers stay Cable; `Snapshot::demo()` pinned to Cable; plugin 0.1.0 /
  protocol 1, spoken HELLO version truth, no hashes; manual install/upgrade/uninstall trigger
  only, no auto-install and no `plugin_auto_install`; pending marker auto-apply only without
  elevation (never auto-UAC); UAC `--plugin-helper`; release zip ships `plugin\` payload +
  standalone plugin zip); **automatic OBS source management** (default on) + OBS audio
  tracks 1–6 + two-way sync with OBS (target scenes need songs, excluded scenes never
  auto-managed/cleaned/auto-started, disabled items never re-enabled, pending exact
  cleanup entries for route changes/source renames confirmed on sync with retry on
  failure, generation guards, manual Remove sets `auto_source_suppressed` pause cleared by
  Setup click/success, route change, auto toggle, disconnect/reconnect; auto-sync failure
  in runtime `auto_source_error` with one deduped Warning cleared by success/off/route/
  reconnect/setup; auto-start only when added to the live scene while Stopped and not
  after manual Stop; top-level scene items only; `RemoveObsSource` exact-name/route-
  specific, no-op Info not success; `SetupSource` applies tracks; tracks always applied
  even with switch off, missing-source apply unconfirmed until source appears, one retry
  then deduped Warning + revert to observed; lenient tracks deserializer never
  quarantines settings); **11 built-in palettes** + draft-only in-app **Theme maker**
  (`Create theme`/`Edit`; header Save/Cancel, footer Reset colours, distinct token text
  only, draft survives navigation/Esc only on Appearance, pending confirmation with
  engine error/8 s timeout inline; `SaveCustomTheme` writes only when Save is pressed,
  identical saves skipped, saving the selected theme does not dirty settings) + 14-theme
  `themes/` pack (14/14 validated); six-tab compact **Settings rework** with blended OBS
  checklist/wizard/route tiles/Done summary (live-presence Done)/Manage & details below
  the wizard skipping only the matching expanded-step card, auto card statuses Present /
  Disabled in OBS / No songs — skipped / Not present / Excluded + stale `Not in OBS`
  rows, error row/paused hint/no-tracks warning, conditional VB-Cable plugin hint,
  Connection Save only expanded, and the `settings_kit` button ladder (settings 38/34/40,
  icon 38, rows 36, CTA 44, dialog 28; main `BUTTON_SM` 26); one playlist per scene
  auto-created, named after the scene
  and never renamed (no unbound state, empty = silence); on-enter default `fresh` with all
  3 options; paused stays paused; scene-switch crossfade default 500 ms (Cut option) with
  pause/track crossfade switches default on sharing that duration; mode and Play/Pause
  (no separate paused toggle) live in the transport bar only; List default with Box cover
  view and lazy covers (viewport LRU), fixed-height two-line Box cards and shared
  playing/selected highlight; showcase fallback covers when no real art exists (8
  deterministic styles from source identity + title, generated on demand, never written to
  `config/covers/`; real art preferred/cached; demo fixtures share the generator); one
  universal item-scale preset (Small 0.85 / Mid 1.0 /
  Large 1.25, default Mid, current schema v8) via ItemMetrics;
  multi-select + library groups; import files/folders/drag-drop as path-only references
  scanned on `omm-import` with local durations probed by `local_audio_duration_ms` (`lofty`
  tags + Symphonia container probe fallback, e.g. `.mkv`; backfilled on startup);
  YouTube videos + playlists expanded on add (AAC/MP4 only, no `/best` fallback, clear
  error for Opus-only sources; duplicate/already-resolving/0-new Info, added Success;
  resolve calls timeout-bounded); generic pluralized engine notices/toasts (duplicate-only
  imports report Info; bounded `Snapshot.recent_notices` history latest 8; UI queues
  toasts; audio `voice_token` on `TrackEnded`/`DeviceError` so stale device errors cannot
  stop a newer voice; missing local files skipped/logged, all-missing playlist Warning,
  `Playback failed: ...` Warning and `All tracks failed...` Error); Library preview (plain
  click/Enter/Space toggles an independent preview; Ctrl/Cmd/Shift selection does not;
  Settings → Audio preview device defaults to Windows system default and preview volume
  default 50%, live and persisted; commands `PreviewTrack`/`StopPreview`/`SetPreviewVolume`;
  `Snapshot.preview`/`PreviewView`; lazy preview mixer/source shut down after end/stop/error;
  never OBS cable and never pauses/changes OBS playback; missing file warns); Docks menu
  has Reset docks + Fullscreen selected pane only (Guide item removed; Help & Guide via
  File → Help / F1); configurable
  shortcuts (unshifted backquote `~`
  pane fullscreen; F2 Keyboard shortcuts screen; fixed media keys; canonical binding
  parsing via `api::canonical_shortcut_binding` and shared `enabled_conflict` validation
  incl. Global Enabled); built-in + custom themes from `config/themes/` (single-source
  palette in api with 11 built-ins, WCAG AA muted/faint on bg/panel/panel_deep/card/
  card_hover for all 11 palette incl. Latte; light semantic inks AA; Theme maker draft-only;
  custom theme delete control outside the card with a confirmation); OBS `Connected`
  reports the obs-websocket version
  (`OBS connected · WebSocket {version}`), manual `SetupSource` re-enables a disabled
  `Scene Music` item via `SetSceneItemEnabled` (automatic sync never re-enables);
  library selection footer Add to {Scene}/Add to…/
  New group/Delete and playlist keyboard reorder Alt+↑/Alt+↓; lazy Settings → Audio picker
  device list (core still resolves output/capture devices once at startup), early startup
  settings (`StartupSettingsSlot`/`CoreHandle::startup_settings` 400 ms),
  `CoreHandle::wait_for_first_snapshot` and `EmptyWorkingSet` on hide/start-minimized;
  fade-safe deferred source cancellation (`deferred_cancels` + 50 ms `FADE_CANCEL_GUARD`,
  processed on tick; immediate flush on instant changes/stop/seek/device change/error/
  shutdown/Drop; preview immediate); preview audio session tagging (`PreviewAudio { session,
  event }`); optimistic settings overlay (`PendingSettings`/`settings()`, 1 s timeout,
  compose + mirror `output_device_selected`); function keys/command chords firing while
  typing (`binding_allowed_while_editing`); friendly status ticker (`friendly_log_line`);
  disabled offline mode segment; `Widths::GROUP_INDENT`; F-01 landed (Phases 1–4,
  2026-12-23; default switched to `obs_plugin` in v8 2026-12-26): always-on pipe server +
  `PluginSink`/`CableSink` route (v7 added `audio_route`/`obs_install_path`, v8 default
  `obs_plugin` / pre-v7 `cable`, restart-at-position, no fallback),
  plugin source setup `"<name> (Direct)"`, manual-trigger `omm-plugin-install` installer
  (`plugin-pending.json` marker, no auto-install on detection/startup/route change, no
  `plugin_auto_install`) + `--plugin-helper` UAC helper (optional `[config-dir]` passed by
  the app, payload exception on helper uninstall, trailing-backslash arg quoting, helper
  log), duplicate explicit action commands coalesced, Settings → OBS
  route/link/install UI + invalid-folder `(not valid)` / **Use automatic discovery** +
  main-screen plugin link chip/status + link loss/reconnect/route-switch notices +
  SetupResult notices + voice-token position + Setup message clearing + action-aware
  elevation/Restart OBS now offline + ProgramData target visibility + Help + plugin demo
  scenes (69 scenes / 138 runs current in `scripts/ui-smoke.ps1`, latest
  run in `plan.md`), release workflow
  builds DLL + app zip with `plugin\` payload + standalone plugin zip via
  `scripts/package-release.ps1`; Phase 0 CTest 2 tests (`plugin_tests` 1175 checks +
  `plugin_pipe_tests` 4 scenarios), app-first handshake, `plugin-tone` requiring a matching
  PONG, `OMM_PIPE_NAME` override; `AUDIO` payload 3860 B;
  yt-dlp auto-installs to
  `config/tools/yt-dlp.exe` and is never bundled; schema v8 with future-version
  quarantine; no per-poll disk writes/settings dirtying on no-op observations, auto
  polling only while connected, Theme maker drafts cause no writes; explicit persisted
  output device selection (`output_device_selected`,
  schema v6: fresh defaults auto-select CABLE, choosing Windows default survives restart);
  OBS disconnect clears stale scenes/current scene; deterministic exit (`Command::Shutdown`
  ack handshake flushing saves, stopping voices/preview/workers; UI `flush_and_shutdown` on
  real quit paths) + synchronous atomic layout saves; source cancellation tokens
  (`spawn_stream_with_cancel`, cancellable yt-dlp pipe reads, `--socket-timeout 20`);
  Settings draft baseline preserving multi-field edits; track-scoped `ScrubOverride`;
  release exe GUI subsystem (no console).
- One decision, one place: `playback` rules in `core/player.rs`, playlist auto-creation
  and normalization in `core/playlists.rs`, local duration probing in
  `core::library::local_audio_duration_ms` (+ `source::probe_file_duration_ms`), storage
  rules in `storage/`, types and the built-in palette table in `api.rs`, shortcut parsing/
  canonicalization in `api::canonical_shortcut_binding`, shortcut conflict validation in
  `api::ShortcutSettings::enabled_conflict`, audio semantics in `audio/mod.rs`, showcase
  cover hashing/rendering in `covers/fallback.rs`, preview playback rules in
  `core/engine.rs` (+ `ui/library.rs::preview_command_on_select`), automatic source
  planning in `core/auto_source.rs`, theme editor draft/validation helpers in
  `ui/theme_editor.rs`, UI spacing/
  radii/control heights/scaled item metrics in `ui/theme.rs`, shared track surfaces in
  `ui/track_widgets.rs`, keyboard activation in `ui/widgets.rs`.
  All new UI spacing/padding/radii/control heights MUST use the `theme::Space` /
  `theme::Radius` / `theme::Heights` / `theme::Widths` tokens — never raw numbers.
- **Public repo — never commit secrets.** OBS/Streamer.bot passwords and API tokens live only
  in runtime `config/settings.json` (gitignored). No real credentials in docs, tests, fixtures
  or logs. Before pushing: `git status` clean of `config/`, `.env`, logs; grep the staged diff
  for tokens. Remote: `https://github.com/Mantuoum/ObsMusicManager` (`master`); commit and push
  completed units, MVP not done until pushed. Never commit `config/tools/yt-dlp.exe`,
  `config/covers/` or credentials; custom themes live under the gitignored `config/`.
- Licensing (F-23): when adding a dependency or external tool, list it with its license in
  `THIRD_PARTY_NOTICES.md` and the in-app About credits (Rune, rune-kit, Symphonia,
  windows, tungstenite, ureq, serde, crossbeam-channel, sha2/base64 (`sha1` 0.11 remains
  transitive via tungstenite), `image` and `lofty` both MIT OR Apache-2.0; external:
  yt-dlp (Unlicense/public domain), VB-Audio Virtual Cable, OBS Studio; build-time only:
  `winres` (MIT), `toml` (MIT/Apache-2.0); separate component: `plugin/` OBS source plugin
  is GPL-2.0-or-later with its own `plugin/LICENSE`, not linked into the MIT app exe,
  called out in `THIRD_PARTY_NOTICES.md` outside the dependency table).
  `THIRD_PARTY_NOTICES.md` is generated from `cargo metadata --format-version 1 --locked`
  (`Cargo.lock`; date + package count in the header — latest: 222 third-party = 161
  crates.io + 61 Rune git) — regenerate it when dependencies change. Its license table
  covers every lock package; build-time-only tools (`winres`, `toml`) are also called out
  in their own section. About groups components into UI, Audio, Networking/data and
  External tools cards with license pills, and its copy states notices/identifiers are
  listed in the notices file while full license texts live in each package's repository
  (the file is a summary table, not bundled texts).
- Docs split: `SPEC.md` = tracked behaviour contract; `docs/BACKLOG.md` = current-state
  notes + tracked post-MVP
  backlog (F-01..F-25) + Streamer.bot spec + F-24 volume spec + playbook; `context.md` +
  `plan.md` = local, gitignored handoff/work list (never commit them); `plugin/README.md` =
  F-01 plugin payload layouts, behavior and build/install/test notes;
  `themes/README.md` + `themes/preview.html` = 14-theme importable pack docs/preview;
  `docs/PLANNED_FEATURES_SPEC.md` = untracked local planning draft (leave untouched);
  `docs/AUDIO_ROUTING.md` = routing options and F-01 status. CI:
  `.github/workflows/ci.yml`; release workflow `.github/workflows/release.yml` +
  `scripts/package-release.ps1`; UI smoke: `scripts/ui-smoke.ps1`.
