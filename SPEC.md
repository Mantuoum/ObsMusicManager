# SPEC.md — Obs Music Manager

Behaviour contract. Every MUST is expected to hold before a feature is "done"; settled
decisions live in §10 and are not re-litigated. Work list: local `plan.md`. Post-MVP:
`docs/BACKLOG.md`. Audio routing rationale: `docs/AUDIO_ROUTING.md`.

## 1. Purpose & fixed constraints

A small Windows tray app that watches OBS Studio's **program** scene over obs-websocket
and plays the matching scene playlist into **one OBS audio source**.

- MUST be Windows 10/11 x64, Rust, portable: `config/` beside the executable
  (`OMM_CONFIG_DIR` overrides it for tests/dev). No webview, Electron, database or service.
- **Stream-only audio (MUST).** Every track — local file or YouTube URL — is decoded as it
  plays from disk or network through a small bounded buffer. No whole-file decode, no
  preload cache, no track ever held in RAM. Memory is flat regardless of track length, file
  size or library size. Library preview uses the same stream-only decoder/source path.
- Background app: runs in the tray; single instance; close-to-tray (`minimize_to_tray`) and
  `start_minimized` (starting with Windows is configured by the user with a shortcut or the
  Startup folder — no built-in Windows startup entry). Hiding the window to the tray (or
  starting minimized) trims resident pages with `EmptyWorkingSet` while playback and the
  engine keep running. Release builds use the Windows GUI
  subsystem (`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` in
  `src/main.rs`) so launching the exe opens no console window; debug/headless builds keep the
  console for logs.
- OBS link: obs-websocket 5.x (built into OBS 28+), default `127.0.0.1:4455`, password
  optional; follows the **program** scene (`CurrentProgramSceneChanged`), never
  studio-mode preview.
- Audio routing (**settled**): two explicit routes, **OBS plugin (direct) (default)** and
  **VB-Cable (optional)** (`settings.audio_route`: `obs_plugin` default / `cable`), selected
  in Settings → OBS. Fresh installs use the OBS plugin route; pre-v7 settings files that
  predate `audio_route` migrate to VB-Cable (`cable`), while explicit values in v7+ files
  are preserved (see §4). Plugin route: the app sends its 48 kHz stereo f32 mix over the
  local named pipe `\\.\pipe\obs-music-manager-audio-v1` to the separate
  GPL-2.0-or-later OBS source plugin in `plugin/` (source kind `obs_music_manager_source`,
  display **Obs Music Manager (Direct)**, version 0.1.0, protocol 1), which OBS mixes as an
  audio source; the VB-Cable/audio-endpoint device is not used for main playback on this
  route. The plugin is shipped as a `plugin\` payload folder beside the exe and installed
  only by explicit Settings → OBS actions (§7.1). Cable route: WASAPI to the VB-Cable render
  endpoint `CABLE Input` → one OBS Audio Input Capture source `Scene Music` on
  `CABLE Output`, added to scenes by the app. Output MUST NOT fall back to any other
  endpoint when a cable endpoint exists, and MUST NOT silently fall back between routes.
  Library preview and the tone/example mixers stay on the Cable mixer path (`audio::spawn()`
  → `Cable`); preview is a separate audio path rendered to its own selectable endpoint
  (default Windows system default output), never the OBS cable/plugin, and is independent
  of OBS/main playback. The main mixer starts on the saved route via
  `audio::spawn_with_link(link, initial_route)`. `Snapshot::demo()` is pinned to the Cable
  route so headless UI fixtures do not depend on the plugin route.

### 1.1 Resource budgets (targets, measured before done)

| State | Private working set | CPU |
| --- | --- | --- |
| Hidden in tray, idle, OBS connected | ≤ 12 MB | ~0% |
| Window open, idle | ≤ 20 MB | ~0–1% (repaint on input / progress tick only) |
| Streaming a local file or YouTube | ≤ 30 MB, flat over hours | < 2% of one core on average |

Any change that moves a budget upward must be measured and recorded in `plan.md`.
The listed numbers below are the **pre-F-01 MVP baseline** from local `plan.md`
measurements (not `README.md`, which is user-owned): hidden idle ~3.5 MB private working
set, window idle ~15.0 MB, streaming ~17.5–17.9 MB window / ~3.9–4.0 MB hidden; hidden
streaming CPU ~0.5–1.0% (window visible ~2.1% while repainting progress). Library preview
workers/device are created lazily on first preview and torn down when preview stops, ends
or fails, so idle and streaming budgets are unchanged. The F-01 always-on pipe listener
and idle installer worker are expected to stay within these budgets; **F-01 release-build
budget measurements remain pending Phase 4** (manual/operator). The debug-build E2E probe
numbers are in `docs/BACKLOG.md` §5.12 Phase 4 (streaming private 32.2 MB / WS 70.4 MB /
CPU ~2.08%; hidden idle WS 17.2 MB / CPU 0%) and are **not** a release-budget sign-off.
**Earlier post-fix release-build measurements** (previous build, not yet re-measured on the
2026-12-29 audio-track-removal/health pass; temp config, OBS disconnected, 200% DPI):
hidden tray idle = WorkingSet64 **15.69 MB**, CPU delta 0 ms / 12 s ≈ **0.000%** (all
cores); visible window idle = WorkingSet64 **48.96 MB**, private bytes **19.35 MB**, CPU
47 ms / 12 s ≈ **0.033%** of all cores (~0.39% of one core); 37–39 threads. Connected-idle
was not live-measured (OBS was running for the user) and is expected near 0% now that
stats-only plugin updates no longer republish a snapshot plus the low-cost 1.5 s watch
poll. Idle resource measurements have not been re-measured on the current build yet. The
fixed budgets and baseline numbers above are unchanged and the idle CPU target stays ~0%.
Disk-write discipline: no per-poll disk writes or settings dirtying on no-op observations;
automatic source polling runs only while OBS is connected; periodic plugin health checks are
read-only (cheap OBS process check while closed, target DLL presence while open, no logs/
notices/writes from health ticks); Theme maker drafts send no commands and write nothing
until Save.

## 2. Stack

| Layer | Choice |
| --- | --- |
| UI | Rune + rune-kit, pinned git rev in `Cargo.toml` (currently `adaf72c0`); Rune is pre-release — keep all non-UI logic Rune-free |
| Audio out | Route-selected `AudioSink`: cable = own WASAPI module, single render endpoint, shared mode, event-driven; plugin = `PluginSink` 100 Hz/480-frame pump offering 48 kHz stereo f32 packets to the OBS plugin pipe (non-blocking, bounded credits). 48 kHz stereo f32 internal; 0.15 s ring; mixer supports fade-out, pause/resume gate fades and sequential two-voice transitions (`FadeOut`, `Transition`, `FadePause`, `FadeResume`). A second independent mixer instance is spawned lazily for Library preview and shut down when preview stops/ends/errors. WASAPI code adapted from MIT-licensed SoundDeck sources (factual attribution; see `THIRD_PARTY_NOTICES.md`) |
| OBS plugin direct route | Separate GPL-2.0-or-later C++17 OBS Studio 33+ source plugin in `plugin/` (`obs-music-manager.dll`, source kind `obs_music_manager_source`, display `Obs Music Manager (Direct)`, version 0.1.0, protocol 1): named-pipe client for the app's always-on server `\\.\pipe\obs-music-manager-audio-v1` (48 kHz stereo f32 PCM, `obs_source_output_audio`). Shipped in the `plugin\` payload folder beside the app exe plus a standalone plugin zip; manual install/upgrade/uninstall from Settings → OBS via `omm-plugin-install` and UAC helper `--plugin-helper` (never linked into the MIT exe) |
| Decoding | Symphonia 0.6 streaming (`MediaSourceStream`); features: aac, adpcm, aiff, alac, flac, isomp4, mkv, mp3, ogg, pcm, vorbis, wav. **No Opus decoder.** |
| HTTP | `ureq` 3 with Range support behind a custom Symphonia `MediaSource` (also used for cover/thumbnail and yt-dlp downloads) |
| YouTube | external `yt-dlp` (settings path → `<exe>/yt-dlp.exe` → PATH); one-click install of the official Windows release into `config/tools/yt-dlp.exe` from Settings → YouTube; metadata + playlist expansion + direct audio URL; never bundled in the repo (yt-dlp is public domain, Unlicense) |
| Covers | `lofty` (MIT OR Apache-2.0) for embedded art (ID3/FLAC/MP4/OGG) + folder/stem image files; `image` (MIT OR Apache-2.0) to decode and resize to 96×96 RGBA; YouTube thumbnail via HTTPS; real covers cached under `config/covers/`; deterministic synthetic showcase gradients (8 styles) when no real art exists, not disk-cached |
| Icon & Windows resource | Original artwork in `assets/icon.png` (512×512 RGBA master) and `assets/app.ico` (16–256 multi-res); generated by `assets/make_icon.py` (Python + Pillow, dev-time only, no third-party fonts/images). `src/icon.rs` embeds the PNG, decodes/resizes it and wires `rune::set_app_icon` (window/taskbar) plus a 32 px tray icon. `build.rs` uses `winres` 0.1 (MIT, build-time only) to embed `assets/app.ico` and `ProductName`/`FileDescription`/`ProductVersion` into the Windows exe; no runtime dependency |
| OBS | hand-rolled obs-websocket v5 over blocking `tungstenite`, one worker thread, reconnect with backoff |
| Storage | versioned JSON (schema **v9**) in `config/`: `settings.json`, `library.json`, `playlists.json`; custom themes as `config/themes/{id}.json`; atomic tmp → bak → rename; future-version files quarantined (never overwritten or rotated over `.bak`) |
| Input | configurable app shortcuts via Rune (defaults: Space play/pause, Ctrl+Left/Right prev/next, Ctrl+. stop, `~`/backquote pane fullscreen, Ctrl+, settings, F1 help, F2 keyboard shortcuts screen, Ctrl+Q quit, Esc back/clear); runtime-registered global Play/Pause (default Ctrl+Alt+P) while hidden to tray; fixed media keys Play/Pause/Next/Previous; fixed `Delete` key on the main screen (Library selection → confirmed removal; Scene Playlist item → remove from playlist only) |

## 3. Architecture

```
UI thread (Rune)  ── Command ──►  core engine thread (owns all state)  ──►  obs worker thread
      ▲                                  │    │    │    │
      └──────── Snapshot (Arc) ◄─────────┘    │    │    └── yt-dlp resolver threads
                                              │    └────── yt-dlp install, cover + plugin-install (omm-plugin-install) threads
                                              ▼
                       decoder thread ──bounded channel──► mixer ──ring──► AudioSink (route)
                                                                    ├─ cable: WASAPI render ──► CABLE Input
                                                                    └─ plugin: PluginSink ──► named pipe ──► obs-music-manager.dll (OBS source)
```

- **`src/api.rs` is the only UI ↔ core boundary.** UI sends `Command` via
  `CoreHandle::send`, reads `CoreHandle::snapshot()` (`Arc<Snapshot>`, a new `Arc` per
  publish). Core never depends on `ui`. UI never performs disk/network/device work. The only
  UI-originated device call is a short-lived worker task (`omm-list-output-devices`) around
  `audio::list_output_devices()` for the Settings device picker; the device list loads
  lazily when Settings → Audio is first opened (or **Refresh devices** is pressed), never in
  the background at startup (the core itself still resolves the selected output device and
  the CABLE capture endpoint once during bootstrap, below). Core resolves the selected
  output device's friendly name on `omm-devices` (`InternalEvent::OutputDeviceResolved`), and
  theme palettes are resolved in memory (single-source built-in palette table in `api.rs`).
  **Early startup settings:** `Engine::bootstrap` loads and normalizes `settings.json` and
  publishes it on a `Condvar`-backed `StartupSettingsSlot` immediately, before spawning
  workers or enumerating audio devices; the UI reads `CoreHandle::startup_settings(400 ms)`
  so `start_minimized` is honoured even if COM/device enumeration is slow. `CoreHandle`'s
  `Condvar`-based `wait_for_first_snapshot` (bounded) remains available for the first real
  snapshot instead of busy-polling.
- The UI thread MUST NOT block on disk, network, yt-dlp, cover decoding or device calls.
- The core engine thread owns library, playlists, settings, runtime state; uses one crossbeam
  `select!` over commands, internal events and a 250 ms tick; publishes a snapshot after
  every change and every 250 ms while playing; saves debounced (~500 ms). **Deterministic
  shutdown:** `Command::Shutdown { ack }` runs the engine's `shutdown()` — flush pending
  debounced saves, cancel/stop main and preview voices, send audio/OBS `Shutdown` —
  acknowledges on `ack` and leaves the loop. `CoreHandle::shutdown(timeout)` serializes
  calls and remembers a completed handshake, so repeated calls return promptly. The UI's
  `AppState::flush_and_shutdown` saves layout then calls core shutdown (2 s) on every real
  quit path (File → Exit, Ctrl+Q/quit shortcut, window close when not hiding to tray, tray
  Exit, `on_quit`); minimize-to-tray / close-to-tray only saves layout and hides, keeping
  the core and playback running. `ui::mod::save_layout` writes `config/dock_layout.json`
  synchronously and atomically (sibling temp + rename) and `reset_docks` removes it
  synchronously — no detached per-update threads. Blocking work runs
  on worker threads that report back through internal events:
  - **Local import scan (`omm-import`):** `Command::ImportLocalFiles` spawns a worker that
    calls `core::library::scan_local_audio` (recursive folder walk, sorted entries,
    extension filter, durations probed via `local_audio_duration_ms`) and returns
    `InternalEvent::LocalScanReady`; the engine applies `apply_local_scan` on its thread and
    logs added/skipped counts. Nothing walks the filesystem on the engine thread.
  - **Missing local durations (`omm-durations`):** at startup a worker probes
    `local_audio_duration_ms` for existing local tracks with `duration_ms: None` and returns
    `InternalEvent::LocalDurations`; the engine fills the fields (and the active playback
    duration) and persists `library.json`. `local_audio_duration_ms` reads `lofty` tags
    first and falls back to Symphonia `source::probe_file_duration_ms` for containers whose
    duration `lofty` does not expose (notably Matroska `.mkv`); only headers/metadata are
    read (no audio packets decoded), so durations are real for all supported formats.
  - **Output device lookup (`omm-devices`):** changing `settings.output_device` sends
    `AudioCommand::SetDevice` and resolves the friendly name on a worker; the result updates
    `settings.output_device_name` only if the selection did not change meanwhile. At
    bootstrap the engine still runs blocking device setup once before the loop: fresh
    settings auto-select the CABLE render device (`find_cable_render_device`), output
    devices are enumerated once (`audio::list_output_devices`) to fill the output name,
    `SetDevice`/`SetVolume` are sent, and the CABLE capture endpoint
    (`find_capture_device`) is resolved once for the OBS worker; only the Settings → Audio
    picker's device list is lazy.
  - **yt-dlp resolves (`omm-yt-resolve`), covers (`omm-cover`)** and the yt-dlp installer
    report through their own internal events; the engine never blocks on them.
  - **Library preview (`ensure_preview_audio`, preview source):** `Command::PreviewTrack(id)`
    lazily spawns a separate `audio::spawn()` mixer with its own event pump (first preview
    only; never at bootstrap) and a preview source/decoder using the same
    `source::spawn_stream` path. For a local track the engine first checks `path.is_file()`
    and refuses/warns on a missing file before spawning anything. It sends
    `AudioCommand::SetDevice(settings.preview_device)` (`None` = Windows system default),
    `SetVolume(settings.preview_volume)` (default 0.5), `SetPaused(false)` and `Play`.
    `StopPreview` shuts the preview mixer down (`Shutdown`) and clears `Snapshot.preview`
    (`PreviewView { track_id, title, state: PlayState }`); `SetPreviewVolume(v)` clamps
    finite `0..=1`, updates an active preview live and persists `settings.preview_volume`.
    Preview audio events arrive as `InternalEvent::PreviewAudio { session, event }`; the
    engine bumps `preview_audio_session` each time `ensure_preview_audio` spawns a fresh
    preview mixer (voice tokens reset to 0 per mixer), so stale events from an older
    session are ignored even if a token repeats; within a session events are matched by
    preview voice token / source generation. They never touch the main audio view or
    OBS/main playback; natural end/stop/failure clears
    the preview and tears down its workers so idle footprint is unchanged. Removing the
    previewed track stops preview; changing `settings.preview_device` stops an active
    preview and the next preview starts on the new endpoint.
  - **OBS plugin installer worker (`omm-plugin-install`):** `plugin::install::spawn(config_dir,
    exe_path, settings.obs_install_path)` runs on a dedicated worker thread and reports through
    `InternalEvent::PluginInstall` (view + path accepted/rejected + log/notice); the engine only
    stores settings/views and pushes link/OBS activity context. Discovery, staging
    (`config/plugin-staging/0.1.0/`), backups (`config/plugin-backup/`), apply/rollback,
    uninstall, running-OBS guards and the UAC helper are worker-only (§7.1). `main` dispatches
    `obs_music_manager::plugin::install::helper_dispatch()` (`--plugin-helper <op> <obs-folder>
    <payload-dir>`) before core/UI/single-instance and exits with its status code.
    `CoreHandle` / engine `Shutdown` also sends the install worker shutdown.
  - **Notices** (`Snapshot.recent_notices`): the engine publishes transient
  user-facing results as `Notice { seq, level: NoticeLevel::{Success, Info, Warning, Error},
  message }` with a monotonic `seq`, and the snapshot carries a bounded recent-notices
  history ordered oldest→newest (latest 8, including the newest; `Snapshot.notice` is kept
  as that newest entry for compatibility) so a burst inside one poll window is not lost.
  Sources include theme import/reload/delete/template results, local-import completion
  (Success with pluralized added count and skipped summary; Info
  `Already in library: N duplicate(s)` when only duplicates were skipped; Error with skipped
  counts and example paths when nothing was added for other reasons; Info when nothing
  supported was found), YouTube add outcomes (Info `Already in library: <url>` /
  `Already resolving: <url>` for a duplicate or already-resolving URL and
  `No new tracks added from YouTube playlist "…"` for a playlist that adds no new videos;
  Success `Added YouTube track "…"` / `Added N tracks from YouTube playlist "…"`; Error
  with the full resolver message on failure), playlist/group actions (pluralized, e.g.
  `Added 1 track from YouTube playlist "…"`), unavailable local files / all-nothing-playable
  warnings, playback failures (`Playback failed: ...` Warning, `All tracks failed in
  playlist ...` Error) and Library preview warnings (`Preview failed for ...`, `Preview
  unavailable: ...`, missing local/track warnings; §5).
  The UI reads the history (`unseen_notices`), shows each new `seq` once as a toast matching
  the level, and queues toasts instead of overwriting a visible one (bounded queue that
  keeps higher-severity toasts over lower ones); failures remain in the log too. Log
  and toast counts use pluralized copy (`Imported 1 track`, `2 duplicates`, `1 unsupported
  file`, `Updated durations for 1 local track`, `Added 1 track`).
- **OBS plugin link (`src/plugin/`):** `plugin::spawn()` starts the always-on named-pipe
  server `\\.\pipe\obs-music-manager-audio-v1` at bootstrap; `PluginEvent`s (link
  state/spoken version/protocol/OBS version/stats, log lines) are forwarded into
  `InternalEvent::Plugin`. `LinkHandle` is given to the main mixer's `audio::spawn_with_link`;
  preview keeps plain `audio::spawn()`. No pipe I/O on engine/UI threads. Protocol: 12-byte
  little-endian frame header (magic `OMMA`, protocol 1, kind, payload length), app-first HELLO
  handshake, 48 kHz stereo f32 480-frame packets (AUDIO payload 3860 B = 20-byte header + 960
  f32), current-user-only server DACL, single active client, credits (initial 8, bounded
  3-packet app queue), 1 Hz PING, 3 s liveness; link states Listening / Connected /
  Incompatible / Error; the spoken plugin HELLO `plugin_version` is the installed-version
  truth. Rejected-handshake link states (`Incompatible`/`Error`/identity rejection) reset to
  `Listening` only after a quiet period with no rejected handshake (default 1.5 s,
  `ServerConfig::reject_quiet_period`) since the last rejection, so an inconsistent plugin
  retrying every 1 s keeps the actionable view sticky without `Listening` flicker/log spam
  (a valid handshake overrides during the hold). Pipe
  server construction or thread-spawn failure degrades to an `Error` view with a safe no-op
  handle instead of panicking.
- **Decoder → mixer channel is bounded (8 chunks × 1024 frames); the decoder blocks when
  full; the mixer pulls at device pace. Back-pressure is the memory bound.
- **Audio semantics** (`src/audio/mod.rs` doc comment is authoritative): one audible voice;
  **route** is chosen by `AudioCommand::SetRoute(AudioRoute)` (main mixer starts on the
  saved `settings.audio_route` via `audio::spawn_with_link(link, initial_route)` — default
  `ObsPlugin`, with `Cable` for migrated pre-v7 settings/preview/`audio::spawn()`; same
  route = no-op): the mixer stops and joins the old sink thread, clears the ring and
  drops the active/pending voice silently (no `TrackEnded`, no `DeviceError`) before starting
  the new sink. Cable sink = existing WASAPI path (`DeviceStarted` names the endpoint);
  plugin sink = pure 48 kHz stereo f32 pump (`DeviceStarted` name `OBS source plugin
  (direct)` as soon as the pump starts, independent of OBS/plugin connection), 480-frame/10 ms
  ticks, zero-pads a short read, never blocks; `SetDevice` while on the plugin route only
  remembers the cable endpoint for a later switch back (it does not restart or interrupt the
  active plugin voice; route changes and cable-route device changes still restart at
  position). Plugin link loss never stops
  playback, never emits `DeviceError` and never switches routes. `Command::SetAudioRoute`
  persists `settings.audio_route`; if playing/paused it restarts the active voice at the
  crossfade-safe engine position on the new sink via the existing restart/seek mechanics,
  preserving playlist cursor/mode/`paused` state (paused stays paused at the same position;
  no `TrackEnded`, no crossfade); a restart failure follows the failed-seek path.
  **Position helper (voice-token truth):** mixer `AudioHandle.current_voice_token`
  (`Arc<AtomicU64>`) publishes the token of the voice currently counted by `frames_played`:
  `Play` sets the new token (including a paused load), `Transition` keeps the old token
  during the fade and switches to the pending/new token at the actual swap, drop/stop/end/
  device error clears it to 0, and a paused voice retains its token. Engine
  `swap_pending_for(cur)` is `mixer_voice_token != cur.voice_token`; `elapsed_ms_for`
  returns 0 while tokens differ (incoming voice not yet audible / `Play` not processed) and
  `frames_ms()` otherwise (the wall-clock `transition_swap_deadline` heuristic is removed).
  `position_of`/`current_position_ms` (base offset + elapsed) feeds UI `playback.position_ms`,
  `Prev`/`Stop`/`TogglePause`, saved resume points and route/device switches. Pausing
  mid-fade starts a fresh paused voice at base; pausing just after the swap keeps the real
  base + frames, so device/sink-change restarts use the correct position.
  `Play` replaces the current voice without emitting `TrackEnded`; `TrackEnded` fires
  exactly once per voice that ends (stream `End` drained, `Stop`/`FadeOut` fade done,
  device lost); `SetPaused(true)` gates output to silence instantly without consuming the
  voice; `frames_played` counts frames actually rendered by the current voice (reset on
  `Play` and when a `Transition`'s new voice starts; frozen while held paused);
  `DeviceStarted { name }` names the device in use; device failure emits `DeviceError` and
  `TrackEnded` if a voice was active, then idles until the next `Play`/`SetDevice`. Audio
  events carry a voice token (`TrackEnded { voice_token }`, `DeviceError { message,
  voice_token }`) so a device failure or stale `TrackEnded` from an older device/voice can
  never stop a newer voice that started meanwhile.
  - Pause gate: output = `voice * volume * envelope * gate`; the gate is independent of
    volume and voice fades. `SetPaused(bool)` sets it to `0`/`1` instantly and cancels any
    gate fade. `FadePause { duration_ms }` ramps the gate linearly to `0` over `duration_ms`
    while consuming audio, then holds the voice paused (silence, no consumption,
    `frames_played` frozen) without emitting `TrackEnded` (`0` = like `SetPaused(true)`).
    `FadeResume { duration_ms }` unfreezes and ramps the gate from its current level up to
    `1`, consuming normally (`0` = like `SetPaused(false)`). Reversing or repeating a fade
    starts from the current gate level. `Stop`/`FadeOut` cancel a gate fade and stop/fade
    the voice normally (a held pause ends immediately, one `TrackEnded`); `Play` cancels a
    gate fade and starts unpaused (gate `1`), a paused start keeps gate `0`; `Transition`
    cancels a gate fade (a pending voice waits while paused). Any voice end, `SetDevice`,
    device failure or idle `Stop`/`FadeOut` resets the gate and pause state.
  - `AudioCommand::FadeOut { duration_ms }`: linearly fades the active voice to zero over
    `duration_ms` (`0` = immediate), then emits `TrackEnded` once and goes idle. Paused →
    voice dropped, `TrackEnded` immediately. No active voice → no-op. A starved or
    already-ended stream finishes promptly; a second `FadeOut` restarts the fade from the
    current level.
  - `AudioCommand::Transition { rx, fade_out_ms, fade_in_ms }`: replaces the active voice
    with `rx` and **never emits `TrackEnded`** for the old or pending voice. With an active
    voice and `fade_out_ms > 0`, the old voice keeps consuming while fading linearly to
    zero, then the new voice starts and fades in linearly over `fade_in_ms` (`0` = full
    level), then plays normally. With no active voice or `fade_out_ms == 0`, the old voice
    is dropped silently and the new voice starts at once with its fade-in. `frames_played`
    reports the old voice while it fades, then resets to 0 when the new voice starts. A
    second `Transition` replaces the pending stream (old keeps fading, restarted from the
    current level); `Play` cancels the transition; `Stop`/`FadeOut` cancels the pending
    stream and stops/fades the audible voice normally (one `TrackEnded`); `SetPaused(true)`
    on a plain voice gates output to silence (a pending transition waits), while the engine
    pausing during an in-flight crossfade (`pause_active_voice`) replaces the pending
    transition with a fresh paused voice at the incoming track's base offset (drops the
    pending swap, resets `frames_played`) so pause/unpause position
    is correct even with pause fade off; `SetDevice` drops old and pending
    silently; `DeviceError` ends the audible voice with one `TrackEnded` and drops the
    pending stream.
- **Crossfade orchestration** (core, `src/core/engine.rs`): one shared duration
  `settings.scene_transition_ms` (0..=2000, default 500); all fades are sequential (old out,
  then new in), never overlapping. With a duration of 0 or the relevant switch off, the
  change is instant.
  - **OBS scene switch:** only on a real program scene switch, with
    `settings.scene_transition == Crossfade` and `scene_transition_ms > 0`, an active voice
    is replaced through `AudioCommand::Transition { rx, fade_out_ms: ms, fade_in_ms: ms }`
    once the new target source resolves (old fades out over `ms`, then new fades in over
    `ms`; total 2×`ms`). If the target has no music (empty/paused/all unplayable) the old
    voice gets `AudioCommand::FadeOut { duration_ms: ms }` and the app goes silent. `Cut`
    or `ms == 0` is an immediate replace (`Play`) or stop. If the outgoing voice is held
    paused, the switch cuts/drops it silently (`Play`/`Stop`) instead of waking it with a
    fade.
  - **Play/Pause:** with `settings.pause_crossfade` (default true) and `ms > 0`, pause
    sends `AudioCommand::FadePause { duration_ms: ms }` and resume sends
    `FadeResume { duration_ms: ms }`; off or `ms == 0` uses instant `SetPaused`. Pause/resume
    never emits `TrackEnded`; the paused voice is held silent (not consumed).
  - **Track changes:** with `settings.track_crossfade` (default true) and `ms > 0`,
    `Next`/`Prev` and removing the playing track use `AudioCommand::Transition` (old fades
    out, then new fades in); a natural track end has no active voice, so the next track
    simply fades in over `ms`. `Seek`, device changes, failed-track skips and `Next`/`Prev`
    from a held paused voice never fade (immediate `Play`); a paused start ignores fades.
- **Fade-safe source cancellation** (`src/core/engine.rs`): the outgoing source must keep
  decoding while the mixer fades it out, so the engine defers its cancellation instead of
  setting the token eagerly. `defer_cancel` pushes `(deadline, token)` onto
  `deferred_cancels` (fade length + a 50 ms `FADE_CANCEL_GUARD`);
  `release_voice(Some(ms > 0))` (an unpaused `Transition`) and `silence_voice(Some(ms > 0))`
  (`FadeOut`) defer, while `start_track` passes `None` for paused/instant starts. `on_tick`
  calls `process_deferred_cancels(now)` and cancels expired entries. Immediate replacement
  (`Play`), `Stop`/`Cut`/`ms == 0`, `Seek`, device changes, `DeviceError`, shutdown and
  `Drop` flush and cancel pending deferred tokens at once; Library preview cancellation
  stays immediate. Tests drive deadlines with an explicit `process_deferred_cancels(now)`
  (no sleeps).
- **One playlist per scene**: the engine calls
  `core::playlists::ensure_scene_playlist` for every scene reported by the OBS worker
  (`Scenes`/`CurrentScene` events). A newly discovered scene gets exactly one playlist
  with a unique id, `name` equal to the trimmed scene (`wanted_name` ignored; playlists are
  never renamed), `mode: Shuffle`, `on_enter: default_on_enter`, no items, not paused.
  Re-reporting an existing scene is a no-op. There is no unbound playlist state.
- Source thread (`src/source/`): `spawn_stream(input, start_ms, events)` delegates to
  `spawn_stream_with_cancel(input, start_ms, events, cancel: Arc<AtomicBool>)` with a
  never-set token → bounded(8) `StreamMsg::{Chunk, End}`; failure sends
  `SourceEvent::Failed` then `End`; dropping the receiver stops the thread. `start_ms`
  skips decoded frames (resume/seek). The engine stores a fresh cancellation token per
  main/preview voice and sets it on stop/replace/device change/failure/preview stop or
  replace (main-voice cancellation is deferred for fade crossfades as described above;
  preview cancellation is immediate); a cancelled stream stops promptly and quietly (`End`, no `SourceEvent::Failed`,
  no failure toast). Bounded-channel sends use `send_timeout` polling so a blocked send
  stops promptly on cancellation or receiver drop. On Windows, yt-dlp pipe reads poll
  `PeekNamedPipe` (5 ms) checking the token so a stalled child cannot pin the decoder
  thread; broken pipe → EOF, cancellation aborts, and `Drop` closes stdout, kills and
  reaps the child, then joins the stderr drain. Every yt-dlp network command (dump-JSON
  and stdout pipe) passes `--socket-timeout 20`.
- OBS worker (`src/obs/`): `Connect(config)` starts a retry loop (0.5→8 s backoff) until a
  new `Connect`/`Disconnect`/`Shutdown`; emits `Connected` (carrying the obs-websocket
  version from the WebSocket Hello frame, not the OBS Studio version), `Disconnected`,
  `Scenes`, `CurrentScene`, `SetupResult`, `SourceRemoved`, `AutoSourcesSynced` (with
  `generation`/`cleanup_failed`), `SourceObserved`, `PluginKindObserved { available }` and
  `Activity`; commands include `SetupSource { route }`, `RemoveSource { route }`,
  `SyncAutoSources { generation, route, target_scenes, cleanup_scenes, cleanup_sources,
  excluded_scenes }` and `WatchSource { route }` (§7). The app never calls
  `SetInputAudioTracks`/`GetInputAudioTracks`; the source keeps OBS's default audio tracks.
  While connected the worker probes `GetInputKindList` right after connect and the initial
  scene fetch and every 2 s (`PLUGIN_KIND_POLL_INTERVAL`) with a bounded per-request
  timeout; `PluginKindObserved` is emitted only when the value changes/first probe,
  `UnknownRequestType` disables the probe for the session and emits `false` once, generic
  failures are silent and never end the session. Engine stores the runtime-only
  `ObsState.plugin_kind_available: Option<bool>` (`None` unknown/disconnected, `Some(true)`
  OBS lists the plugin kind, `Some(false)` connected but not listed; cleared on disconnect),
  treats it as part of plugin readiness/auto-sync signature (the kind component is pinned out
  while the plugin link is Connected, since the handshake already proves availability), and
  sends read-only `InstallCommand::Scan` on connect/disconnect — only a real transition
  (`was_connected || reason_changed`) refreshes installer context/Scan; repeated identical
  `Disconnected` backoff retries do not. Never logs the password.
- **Covers** (`src/covers/`): blocking `load_cover(track, cache_dir, size)` on worker
  threads only (local embedded art via `lofty` or folder/stem files; YouTube thumbnail
  `i.ytimg.com/vi/<id>/mqdefault.jpg`), 96×96 RGBA, disk cache `config/covers/`, bounded
  in-memory caches (64 entries in core and UI). Core loads lazily on
  `Command::RequestCover(track_id)` and publishes `Snapshot.covers`; if the cover is already
  in the core cache it re-emits it through the event path so an evicted UI copy is restored,
  and it evicts its own oldest entries. The UI never touches image files. Cache files are
  `config/covers/{hash16}-{size}.rgba` where the 16-hex prefix is a source-only hash shared
  by all sizes; a valid cached file is read before extracting or fetching, so real covers
  persist across restarts and a corrupt cache regenerates. When no real cover exists, the
  engine supplies `covers::showcase_cover_for_track` (`src/covers/fallback.rs`): one of 8
  deterministic gradient showcase covers indexed by an FNV-1a hash of the track's stable
  source identity (normalized local path or trimmed YouTube URL) plus its title. The choice
  is stable across restarts/eviction, generated on demand, and **never written to the disk
  cache**; real art is still checked/preferred on every fresh load. Demo fixtures
  (`ui/demo.rs`) use the same shared generator for all demo tracks in List and Box views.
  `RemoveTrack` deletes that source's cached real-cover files only when no remaining library
  track shares the prefix (`covers::remove_cached_cover`). In-memory core/UI caches stay
  bounded (UI: viewport-driven LRU, §8). Crates: `lofty` (MIT OR Apache-2.0), `image` (MIT OR
  Apache-2.0).
- **Custom themes & Theme maker** (`src/storage/`, `src/api.rs`, `src/ui/theme.rs`,
  `src/ui/theme_editor.rs`): one JSON file per user theme under `config/themes/{id}.json`
  using the built-in palette token template (§4). Core owns all theme disk I/O —
  `storage::{load_custom_themes, import_custom_theme, delete_custom_theme, create_custom_theme_template, save_custom_theme}`
  — and publishes `Snapshot.custom_themes`; commands `ImportCustomTheme { path }`,
  `ReloadCustomThemes`, `CreateCustomThemeTemplate`, `DeleteCustomTheme { id }` and
  `SaveCustomTheme { id, palette }`. The Theme maker (Settings → Appearance **Create theme**
  / **Edit** on a custom row) is **draft-only** in the UI: opening, **Start from**, Dark/Light,
  **Reset colours**, Cancel and the live preview/swatches send no commands and write
  nothing. `Save theme` and `Cancel` live in the editor header (visible without scrolling,
  including at 960×600); **Reset colours** sits in the footer; the colour rows show the
  technical token text only where it differs from the label (`panel_deep`, `card_hover`,
  `border_soft`, `accent_soft`) and keep `label (token)` in every row tooltip. The draft
  **survives navigation** (switching tabs/screens and coming back) — it is discarded only
  by Cancel, a confirmed Save, or Esc while on Settings → Appearance (Esc closes the editor
  only on that screen; other screens keep the draft). Only **Save theme** validates the
  name (required in the editor) and 16 hex colours and sends one `SaveCustomTheme`; the
  editor **stays open with a pending state** until the engine snapshot confirms the saved
  theme is stored and selected (buttons disabled while pending; repeated presses ignored).
  The engine calls `storage::save_custom_theme` (trim/lowercase id, 1–64 chars
  `[a-z0-9_-]+`, built-ins rejected, hex validated, 256 KB guard, atomic write; overwriting
  a custom id is allowed; empty backend name allowed with display fallback to id), reloads
  themes, selects/applies the saved theme via `settings.theme` (dirtying settings only when
  the selected id actually changes — an overwrite of the already-selected theme does not
  rewrite `settings.json`), and publishes a Success/Error notice (`Saved custom theme "…"`
  / `Could not save theme: …`). An engine error keeps the draft open with the message
  inline; if confirmation does not arrive within **8 s** (`SAVE_CONFIRM_TIMEOUT`) the
  pending state clears and the draft stays open with an inline timeout error (retry keeps
  the generated id instead of creating a `-2` duplicate). Identical saves are skipped (no
  rewrite). New-theme ids are slugs from the name made unique against built-ins/custom ids
  (`-2`, `-3`, …); editing keeps the id. All theme-id paths enforce 1–64 chars. The colour
  hints are non-blocking **Text contrast** hints (text/muted/faint on the main surfaces;
  warnings never block saving). Results and failures appear once as a toast via the
  generic `Snapshot.notice` (`Notice { seq, level, message }`, levels
  Success/Info/Warning/Error) and in the log. The UI resolves palettes in memory
  (`theme::resolve_palette`) and never reads or writes theme files; deleting a custom
  theme from the UI is confirmed first (§8). The `themes/` folder ships 14 importable user
  themes (9 dark + 5 light, validated 14/14 / 1573 checks) with `themes/README.md` and
  `themes/preview.html`; six promoted themes (Ember, Mosslight, Foundry, Nordic Frost,
  Oatgrass, Lavender Haze) are built in and removed from the pack (`themes/README.md`
  custom-theme steps updated in the bugfix pass).
- **Automatic OBS source management & exclusions** (`src/core/auto_source.rs`,
  `src/core/engine.rs`, `src/obs/`): pure planning helpers in `auto_source.rs`
  (`managed_scenes`, `source_target_scenes`, `cleanup_scenes` — no I/O/threads, called only
  from engine event handlers, never the 250 ms tick): managed scenes are current OBS scenes
  minus exact (case-sensitive, trimmed-normalized) exclusions; target scenes are managed
  scenes whose bound playlist exists and has ≥ 1 item; cleanup scenes are all managed
  scenes. Automatic placement adds the source to non-excluded scenes as soon as their
  playlist gets music and **keeps an existing placed source** when the playlist later becomes
  empty (it does not remove the active source from non-excluded scenes). Excluded scenes are
  also hidden from the main Scenes panel, Scene Playlist selection/panel and Library "Add
  to…" playlist menu, and play silence in the engine: switching OBS to an excluded scene
  saves the old position, fades/stops the old voice using scene-transition semantics, clears
  playback scene/playlist/track bindings and active runtime, keeps `live_scene` internally
  and does not start the excluded playlist; unexcluding the live scene reactivates it per
  its `on_enter` rule; unrelated settings edits do not reactivate it, and auto-start skips
  excluded scenes. Engine sends `SyncAutoSources { generation, route, target_scenes,
  cleanup_scenes, cleanup_sources, excluded_scenes }` only when its signature (route,
  target/cleanup scenes, pending cleanup sources, filtered excluded scenes, plugin readiness
  incl. `plugin_kind_available` — pinned out while the plugin link is Connected — missing
  target scenes) changed since the last send; on the plugin route sync waits until the first
  `PluginKindObserved` or a Connected plugin handshake, whichever comes first, so the initial
  connect sends one sync instead of Scenes-then-kind duplicates. Every request carries a
  monotonic `generation` and stale/superseded `AutoSourcesSynced` results are ignored (the
  worker skips superseded queued syncs). `excluded_scenes` contains only
  saved exclusions that are current OBS scenes in OBS order (stale names are never sent). The
  worker resolves the active source with the route rules in §7 (plugin route: exact derived
  `obs_source_name(base, ObsPlugin)` `"<base> (Direct)"` wins when present, wrong-kind exact
  name is a collision, else the alphabetically first existing `obs_music_manager_source`
  plugin-kind input is reused — legacy/custom names like `Obs Music Manager (Direct)` work
  consistently; cable route: exact name only) and removes the active resolved source's
  top-level items from excluded scenes without
  creating/deleting inputs, reports them in `removed_scenes`/`changed`/failures and skips
  excluded targets defensively; the engine clears those removed scenes from
  `source_presence`. While auto management is ON the full sync carries the excluded list;
  while OFF and exclusions exist the engine sends a cleanup-only sync (empty
  target_scenes/cleanup_scenes/cleanup_sources + the excluded list) so excluding a scene
  still removes the active source without placing it anywhere; with OFF and no exclusions it
  sends nothing. Pending cleanup is kept as exact `CleanupSource { route, name }` entries
  (bounded, deduped, never the active route+name; no plugin fallback, never touching the
  resolved active source): route changes and source-name renames
  accumulate them, cleanup still runs with empty target scenes (without creating inputs),
  cleanup or excluded-scene cleanup failure sets `cleanup_failed: true`, keeps any pending
  cleanup entries, clears the signature and schedules an automatic retry after ~3 s
  (`AUTO_SYNC_CLEANUP_RETRY`, cleared on success, route/name change, disconnect, suppression
  or invalidation), and only a confirmed sync removes them. Runtime-only
  `ObsState.auto_source_error` holds the last
  auto-sync failure (cleared on success, auto-management off/toggle, route change,
  disconnect/reconnect, successful manual setup or Setup click) and
  `ObsState.auto_source_suppressed` pauses automatic placement after a successful manual
  removal until Setup click, route change, auto-manage toggle/reconnect or disconnect. After
  an `ok` manual `RemoveSource` the worker drains queued commands into deferred and skips/drops
  any queued `SyncAutoSources`, emitting one `AutoSourcesSynced { ok: true, changed: false,
  skipped... }` per dropped sync, so a manual removal is never re-added by older/in-flight
  auto-sync; the engine's `Command::RemoveObsSource` handler also calls
  `invalidate_sync_requests()` immediately so any in-flight sync cannot optimistically rewrite
  presence. The
  OBS worker executes the sync (see §7), and while connected watches the active route's
  resolved source (caching the resolved input name and forcing a fresh presence scan if it
  changes): input presence every 1.5 s (`SOURCE_POLL_INTERVAL`), scene-item presence
  scan on the first poll / route or scene change / every 4th poll (~6 s), next poll
  scheduled after the current one, 2 s overall poll budget (`SOURCE_POLL_BUDGET`, aborts
  remaining scene scans on first timeout/failure), no polling while disconnected, cached
  scene list; `WatchSource` is re-sent on `Connected` and survives deferred/session
  loss/reconnect. Engine updates runtime-only `ObsState.source_presence`
  (`ObsSourcePresence { source_found, present_scenes, disabled_scenes }`, never persisted)
  which drives the UI's per-scene status and reconciliation when OBS-side presence changes.
  Engine event handlers return whether snapshot-visible state changed and the loop publishes
  only then: stats-only `PluginEvent::Link` updates, stale preview/source chatter,
  duplicate/unchanged installer `View` events (full-view compare), unchanged `Activity`, and
  no-op/wrong-route `SourceObserved` do not allocate/publish a new `Snapshot` or repaint
  (commands and ticks still publish as before). Events flow is described in §7; UI cards in
  `src/ui/settings/source_management.rs`.
- **yt-dlp installer** (`src/source/ytdlp.rs` → `install_ytdlp`): `Command::InstallYtdlp`
  downloads the official Windows `yt-dlp.exe` from
  `https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe` (blocking, worker
  thread only) into `config/tools/yt-dlp.exe`, verifies it with `--version`, then sets
  `settings.ytdlp_path` to that path and saves. Progress/result is exposed as
  `Snapshot.ytdlp_install` (`Downloading` / `Done` / `Failed` + message). Failures leave
  settings unchanged. yt-dlp is never bundled in the repository.
- **App icon & Windows resource** (`src/icon.rs`, `build.rs`, `assets/`): `assets/icon.png`
  (512×512 RGBA master) is embedded into the binary; `icon::decode_png` / `icon::resize_rgba`
  produce `icon::tray_pixels()` (32×32 colored tray icon) and the window/taskbar icon via
  `rune::set_app_icon` in non-headless runs. `build.rs` (build-dependency `winres`, MIT,
  build-time only) embeds `assets/app.ico` and ProductName/FileDescription/ProductVersion
  into the Windows executable. The icon set is generated by `assets/make_icon.py`; it is
  original artwork with no third-party fonts or images and no runtime dependency.

## 4. Data model & storage

```jsonc
// library.json
{ "version": 9,
  "tracks": [
    { "id": 12, "kind": "local", "path": "D:/Music/song.mp3",
      "title": "song", "duration_ms": 214000, "group_id": 1 },
    { "id": 13, "kind": "youtube", "url": "https://www.youtube.com/watch?v=...",
      "title": "Resolved title", "channel": "...", "duration_ms": 203000, "group_id": null }
  ],
  "groups": [ { "id": 1, "name": "Lo-fi", "collapsed": false } ] }

// playlists.json — one playlist per OBS scene; `scene` is required; name = scene
{ "version": 9, "playlists": [
  { "id": 3, "name": "Just Chatting", "scene": "Just Chatting", "mode": "shuffle",
    "on_enter": "fresh", "items": [12, 13, 7], "paused": false }
] }

// settings.json (shape excerpt; schema v9)
{ "version": 9, "theme": "graphite", "volume": 0.8,
  "output_device": null, "output_device_name": "", "output_device_selected": false,
  "library_view": "list", "playlist_view": "list",
  "item_scale": "mid",
  "preview_device": null, "preview_device_name": "", "preview_volume": 0.5,
  "scene_transition": "crossfade", "scene_transition_ms": 500,
  "pause_crossfade": true, "track_crossfade": true,
  "audio_route": "obs_plugin", "obs_install_path": null,
  "auto_manage_obs_source": true, "source_excluded_scenes": [],
  "shortcuts": { /* see below */ } }

// config/themes/{id}.json — custom theme, same template as the built-ins
// (`name` optional, `light` defaults false, every colour token required #RRGGBB)
{ "name": "My Theme", "light": false, "bg": "#0E1013", "panel": "#15171B",
  "panel_deep": "#111316", "card": "#1B1E23", "card_hover": "#20242A", "field": "#0C0E11",
  "border": "#30343C", "border_soft": "#252930", "text": "#E8ECEF", "muted": "#8A919A",
  "faint": "#7E8791", "accent": "#0097FF", "accent_soft": "#0A314E", "purple": "#8B78E6",
  "amber": "#D6A656", "red": "#DE6969" }
```

- Track kinds: `local` (path reference, file never copied/moved/deleted) or `youtube`
  (URL). A track may belong to any number of playlists; each OBS scene has **exactly one**
  playlist and each playlist belongs to exactly one scene. Duplicate track ids in one
  playlist are refused; duplicates in the library are refused by normalized path
  (lower-case, forward slashes) or exact URL.
- **One playlist per scene** (settled): every OBS scene always has one exclusive playlist,
  auto-created by the engine when the scene is discovered (`name` = trimmed scene;
  `Shuffle`; `on_enter` = `Settings.default_on_enter`; empty; `paused: false`). There is no
  create/delete/assign/unassign/unbind state and no UI for them. An empty playlist plays
  silence. Playlist names always equal their OBS scene and are read-only — there is no
  rename path and no rename command; `mode`, `on_enter`, `paused` and
  items remain editable. A playlist whose scene is currently missing from OBS is kept and
  shown as missing.
- **Playlist normalization / migration** on load (`normalize_playlists`): duplicate ids —
  first wins, later dropped; playlists with a missing or blank `scene` are **dropped**
  (legacy unbound playlists); scene names are trimmed and every playlist's `name` is set
  to its trimmed scene (migrating old custom names); duplicate scene bindings — first
  wins, later duplicates dropped. Scene-bound playlists are kept even if the scene is not
  currently present.
- **Library groups** (settled, in MVP): Discord-style folders for the library only. A
  track is in at most one group; groups never affect playlists. Deleting a group unassigns
  its tracks.
- **Local imports**: `ImportLocalFiles` accepts files and/or directories (Import files,
  Import folder, or drag/drop onto the window). Scanning runs on a worker thread (`omm-import`)
  and the result is applied on the engine thread: directories are scanned recursively
  (multiple roots, nested folders, entries sorted case-insensitively for deterministic
  order; symlink/junction loops never followed; nesting capped at 32; unreadable entries
  skipped) and files are never copied, moved or altered — only the original path is
  stored. Supported extensions (case-insensitive): `mp3`, `wav`, `flac`, `ogg`, `m4a`,
  `aac`, `aiff`, `aif`, `mp4`, `mkv` (**no Opus**). Each imported local track records its
  duration via `local_audio_duration_ms` (`lofty` tags first, then the Symphonia container
  probe `source::probe_file_duration_ms` for formats such as Matroska `.mkv`; no audio
  packets are decoded), so `duration_ms` is real and the seek slider works for every
  supported format; tracks imported before this was recorded are backfilled at startup by
  `omm-durations`. Duplicates are skipped; added and skipped counts (duplicates,
  unsupported, missing/unreadable) are logged and surfaced as a notice/toast: Success with
  added count and skipped summary when tracks were added; Info `Already in library: N
  duplicates` when only duplicates were skipped; Error with skipped counts and example
  paths when nothing was added for unsupported/missing reasons; Info when nothing
  supported was found.
- Runtime-only per playlist (not persisted): shuffle bag, last played, cursor, history,
  saved resume position.
- `settings.json`: OBS host/port/password/source name; output device id + name +
  `output_device_selected` (`bool`, `#[serde(default)]` false; fresh/default settings with
  `selected: false, output_device: None` auto-select the CABLE render endpoint when present
  at startup; changing `output_device` through `UpdateSettings` sets `selected: true` —
  including selecting Windows default `None` — and it persists across restarts instead of
  reverting to CABLE; settings echoes or unrelated edits keep the flag unchanged); master
  volume (0..=1, default 0.8); `default_on_enter`; `theme` (free string: built-in id or
  custom theme id; default `graphite`); `minimize_to_tray`; `start_minimized`;
  `ytdlp_path` (auto-install writes `config/tools/yt-dlp.exe`); `library_view` and
  `playlist_view` (`ItemView::List` default, or `ItemView::Box`); `item_scale` (`ItemScale`,
  serialized `small` / `mid` / `large`, default `mid`; scale factors Small 0.85, Mid 1.0,
  Large 1.25 — one shared setting for both Library and Scene Playlist item sizing);
  `preview_device` (`Option<String>`, `None` = Windows system default output; independent of
  `output_device`), `preview_device_name` (friendly name, empty for default), `preview_volume`
  (0.0..=1.0, default 0.5); `audio_route` (`AudioRoute`, serialized `obs_plugin` default /
  `cable`; unknown/missing values normalize to `obs_plugin`, while storage migrates
  pre-v7 files without the key to `cable` and preserves explicit v7+ values);
  `obs_install_path` (`Option<String>`, default None; trimmed, blank → None; persisted
  user-chosen OBS folder for portable/custom installs); `auto_manage_obs_source` (bool,
  default true — automatic OBS source management); `source_excluded_scenes`
  (`Vec<String>`, default empty; normalized: trimmed, blanks dropped, deduplicated, order
  kept); there is no `plugin_auto_install` setting and no audio-track setting: schema v8's
  `obs_source_audio_tracks` was removed in v9 (older v8 files that still carry it load
  cleanly and the unknown field is ignored/dropped on the next save; the app never calls
  `SetInputAudioTracks`/`GetInputAudioTracks` and the source keeps OBS's default audio
  tracks); `scene_transition`
  (`SceneTransition::Crossfade` default, or `Cut`); `scene_transition_ms` (0..=2000,
  default 500; shared by every crossfade); `pause_crossfade` (default true);
  `track_crossfade` (default true); `shortcuts: ShortcutSettings`:
  `play_pause` (`space`), `global_play_pause` (`ctrl+alt+p`),
  `global_play_pause_enabled` (true), `prev` (`ctrl+left`), `next` (`ctrl+right`),
  `stop` (`ctrl+period`), `fullscreen` (`backquote`, displayed `~`), `settings`
  (`ctrl+comma`), `help` (`f1`), `shortcuts` (`f2`), `quit` (`ctrl+q`); an empty binding is
  unbound.
  Normalized on every load (clamp `volume`/`preview_volume` and `scene_transition_ms`;
  non-finite `preview_volume` → 0.5; trim `preview_device`/`preview_device_name` with a blank
  `preview_device` collapsing to `None`; trim `obs_install_path` with blank collapsing to
  `None`; unknown/missing `audio_route` → `obs_plugin`; `source_excluded_scenes` trimmed,
  blanks dropped and deduplicated; non-empty
  host/source/theme, ports, trim `ytdlp_path`; shortcut bindings canonicalized through
  `api::canonical_shortcut_binding` — modifier/key aliases resolved, modifiers ordered
  `ctrl+alt+shift+super`, lowercase — with invalid text kept trimmed lowercase; older files
  without `item_scale` default to `mid`, older v1–v4 files without the preview fields
  default to `preview_device: null`, `preview_device_name: ""`, `preview_volume: 0.5`,
  v1–v5 files without `output_device_selected` default to `false` — so a legacy
  `output_device: null` is not treated as an explicit user choice. **Route migration:**
  pre-v7 files (no `audio_route` key) load as `audio_route: cable` because those users
  were on VB-Cable; v7+ files keep their explicit route (missing/unknown falls back to the
  `ObsPlugin` default); v1–v6 files without the plugin route fields otherwise default to
  `obs_install_path: null`; v1–v7 files without the new fields default to
  `auto_manage_obs_source: true`, `source_excluded_scenes: []`; v8 files may still carry
  the removed `obs_source_audio_tracks` field, which is ignored on load and dropped on the
  next save).
  Shortcut conflict checks compare canonical forms
  via `enabled_conflict`, so aliases such as `control+alt+p`, `alt+ctrl+p` or padded text
  are treated as the same chord for recording, saving and enabling the global shortcut.
- **Custom theme files** (`config/themes/{id}.json`): `id` is the file stem lowercased
  and must be 1–64 characters matching `[a-z0-9_-]+`; built-in ids are reserved and
  rejected — the 11 built-ins are `graphite`, `macchiato`, `mocha`, `frappe`, `ember`,
  `mosslight`, `foundry` (dark) and `latte`, `nordic-frost`, `oatgrass`, `lavender-haze`
  (light). Max file size 256 KB; every colour token must be `#RRGGBB`; writes are atomic.
  Import validates and copies the file into `config/themes/{id}.json`;
  `SaveCustomTheme { id, palette }` validates the palette and calls
  `storage::save_custom_theme` (same id/hex/size rules; overwrites an existing custom id;
  backend allows an empty display name with `display_name` falling back to the id);
  `CreateCustomThemeTemplate` writes `config/themes/custom-theme.json` from Graphite only
  when absent; Reload re-scans (hand edits picked up without restart); Delete removes one
  custom file. Invalid/corrupt files are skipped with warnings logged. An unknown or
  deleted selected theme falls back to Graphite and resets `settings.theme`; built-in ids
  always resolve as built-ins. The in-app Theme maker keeps its whole draft locally
  (surviving tab/screen navigation; discarded by Cancel/Esc on Appearance or a confirmed
  save) and only sends one `SaveCustomTheme` on **Save theme**; the editor stays open in a
  pending state until the snapshot confirms the save (engine error or 8 s timeout keeps
  the draft with an inline error), identical saves are skipped, and saving the
  already-selected theme does not dirty `settings.json`.
- Storage rules: `{ "version": 9, ... }`; atomic write (`<file>.tmp`, rotate a *valid*
  main to `.bak`, rename; one retry); load tolerates missing file and UTF-8 BOM; corrupt
  main moved to `.corrupt` (numbered) then `.bak` tried, else defaults; normalize on load.
  A file whose `version` is greater than `SCHEMA_VERSION` (9, e.g. v10) is treated as
  unusable: on load it is quarantined to `.corrupt` (falling back to `.bak`/defaults), and
  on save it is quarantined instead of being overwritten or rotated over a good `.bak`.
  Schema change = bump `SCHEMA_VERSION` + load old files: v1–v8 files load with defaults
  for fields added since (v3 added `pause_crossfade = true`, `track_crossfade = true`,
  default `ShortcutSettings`, playlist `name = scene` migration; v4 added
  `item_scale = "mid"`; v5 added `preview_device = None`, `preview_device_name = ""`,
  `preview_volume = 0.5`; v6 added `output_device_selected = false`; v7 added
  `audio_route` + `obs_install_path = null`; v8 added `auto_manage_obs_source = true`,
  `source_excluded_scenes = []`; v9 removed `obs_source_audio_tracks` — v8 and older files
  carrying it still load, the unknown field is ignored and dropped on the next save; no
  audio-track setting exists). Route migration:
  **pre-v7** settings without an `audio_route` key load as `cable`; v7+ files keep their
  explicit route (a missing/unknown value defaults to `obs_plugin`).
- **Cover cache**: `config/covers/` is a derived cache for real covers (not authoritative;
  safe to delete and regenerate). Files are `{hash16}-{size}.rgba` where the hash prefix
  depends only on the track source (all sizes share it); the cache is read before
  extracting/fetching, so covers persist across restarts. Deterministic showcase fallback
  covers (§3) are generated in memory and never written to `config/covers/`. Covers are
  96×96 RGBA; the core and UI in-memory caches are bounded (~64 entries each) so cover art
  never grows memory without limit. Removing a track deletes its cached files when no
  remaining library track shares the prefix; a corrupt cache file is regenerated.
- Config dir may contain credentials and is gitignored: never commit, never log secrets.

## 5. Playback rules

- **Shuffle**: per-playlist bag of items; pop front; when empty, reshuffle (Fisher–Yates)
  with the just-played track kept out of the first slot when >1 item. Every playable item
  plays once per cycle; never the same track twice in a row across a cycle boundary unless
  it is the only item. Single-item playlist repeats it.
- **Ordered**: list order, wrapping from last to first.
- **Mode** is per playlist and toggleable live (transport bar); toggling keeps the current
  track playing and rebuilds upcoming picks.
- **Pause** is per playlist (`paused`) and persists: a paused playlist stays silent when
  its scene becomes active again until unpaused. Pausing holds the voice silent (decoder
  blocked, no frames consumed) with `frames_played` frozen; with `pause_crossfade` on
  (default) the output fades out over `scene_transition_ms` (`AudioCommand::FadePause`)
  and fades back in on resume (`FadeResume`); with it off or `ms == 0` the gate flips
  instantly (`SetPaused`). Pausing during an in-flight crossfade drops the pending swap and
  replaces the transition with a fresh paused voice of the incoming track at its base offset
  (`frames_played` reset), so pause/unpause position is correct even
  with pause fade off; pausing just after the swap keeps the real base + frames (voice-token
  position). Pause/resume never emits `TrackEnded`.
- **On scene enter** (`on_enter`, per playlist; global default `Settings.default_on_enter`,
  default **fresh**):
  - `fresh`: start the next picked track (next in order / next from the bag) at 0.
  - `resume`: continue the saved track at its saved position (reopen + skip); if none
    valid, behave like `fresh`.
  - `restart`: reset the runtime (bag, cursor, saved) and start from the top / fresh bag.
- **Scene switch** (only when the program scene actually changes): save the current
  playlist's position → transition the old audio out per `settings.scene_transition` /
  `scene_transition_ms` → resolve the new scene's playlist (exists once discovered; empty /
  all unplayable / paused → silence) → apply `on_enter`.
  - **Excluded scenes are silent:** switching OBS to a scene in
    `settings.source_excluded_scenes` (exact, case-sensitive) saves the old position,
    fades/stops the old voice using the normal scene-transition semantics (a held paused
    voice is cut immediately), clears playback scene/playlist/track bindings and active
    runtime, keeps `live_scene` internally (so duplicate reports are ignored) and never
    starts the excluded scene's playlist. Un-excluding the live scene reactivates it per its
    playlist's `on_enter` rule; unrelated settings edits do not reactivate it. While the live
    scene is excluded the engine's `live_playlist_id()` is `None`: transport commands
    (`Next`, `Prev`, `TogglePause`, `Stop`, seek and playlist-pause paths) cannot activate or
    retain its playlist (`Stop` leaves `playback.scene` unset), so media keys, tray and
    shortcuts no-op. Excluded
    scenes are hidden from the Scenes panel, Scene Playlist selection/panel and Library
    "Add to…" playlist menu (their saved playlists stay stored and listed in Settings →
    OBS exclusions; the Library Add-to… placeholder is `No visible scene playlists` when
    playlists exist but all are excluded, still `No playlists yet` when none).
  - Transition rules: `Cut` or `scene_transition_ms == 0` → immediate replace or stop.
    `Crossfade` with `scene_transition_ms > 0` → sequential fade: the old voice fades out
    over `ms` (unless it was held paused — then it is cut/dropped silently instead of
    woken), then the new voice starts and fades in over `ms`; a silent target (empty /
    paused / no playable item) fades the old voice out to silence. During a crossfade the
    outgoing voice's source keeps decoding until the fade ends (deferred cancellation; §3).
    The `Cut`/`Crossfade`
    choice controls OBS scene switches; Play/Pause and track-change fades use the
    `pause_crossfade`/`track_crossfade` toggles sharing the same duration (§3).
  - A replaced voice never emits `TrackEnded`; a second scene switch during a fade replaces
    the pending target with the newer one.
- **Track changes:** a natural track end advances to the next track; with `track_crossfade`
  on (default) the next track fades in over `scene_transition_ms` (the old voice already
  ended, so there is nothing to fade out). `Next`/`Prev` fade the old voice out then fade
  the new one in (`AudioCommand::Transition`); removing the playing track likewise fades
  to the next track. `Seek`, device changes, failed-track skips and `Next`/`Prev` from a
  held paused voice replace immediately without a fade; a paused start ignores fades. Off
  or `ms == 0` = instant switch. A replaced voice never emits `TrackEnded`.
- **Audio route switching (`SetAudioRoute`):** persists `settings.audio_route`. A same-route
  request is a no-op. Switching stops/joins the old sink and starts the new one; if a voice is
  playing or held paused (including paused during a crossfade), the engine restarts that
  track at its voice-token crossfade-safe position on the new sink (via the existing restart/seek path)
  without changing playlist cursor/mode/`paused`, with no `TrackEnded` and no crossfade. A
  paused voice stays paused at the same position. The same centralized position helper feeds
  UI position, `Prev`/`Stop`/`TogglePause`, saved resume points and route/device switches.
  Restart failures follow the failed-seek path. Changing the cable-only output device while
  on the plugin route only remembers the endpoint and does not restart/interrupt the active
  plugin voice; route changes and cable-route device changes still restart at the
  crossfade-safe position. Plugin route keeps playing silently if
  OBS/plugin is absent or disconnects (no stop, no `DeviceError`, no route switch); no silent
  fallback to VB-Cable or speakers — switching back to VB-Cable is an explicit user choice.
  On a route change with automatic source management on, the engine records the old route
  as the cleanup target and asks the worker to ensure the new route's source first; only
  after the new source is ready are the old route's exact-name scene items removed from
  non-excluded scenes (inputs are never deleted; §7). `Snapshot::demo()` remains pinned to
  `Cable` and preview/tone mixers stay on the Cable path.
- **Plugin link visibility & notices (plugin route):** on `audio_route = obs_plugin`, the
  transport bar shows a compact chip only when the link is not `Connected` (`Plugin link:
  waiting` / `Plugin link: incompatible` / `Plugin link: error`; no "no audio flow"/idle
  arm — `stats.streaming` is the app-state echo, not plugin flow), with full detail and a
  single click instruction in its tooltip and click opening Settings → OBS; chip hit height
  is at least 24 px (`Heights::BUTTON_SM`, currently 26 px). The status-bar audio
  indicator/text reflects plugin link state for the same non-Connected states. During
  active playback on the plugin route the engine publishes one Warning notice per
  Connected → unhealthy drop (`OBS plugin link lost — OBS is not receiving audio`, or
  incompatible/error variants with detail) and Info `OBS plugin reconnected — OBS is
  receiving audio` on reconnect; switching `audio_route` onto `ObsPlugin` while a voice
  is active and the link is already unhealthy (Listening/Incompatible/Error) emits the same
  Warning once; same-route/idle/cable route emits no link notice.
- **Library preview** (independent of OBS/main playback): a plain click or Enter/Space
  activation on a Library track selects only it and sends `PreviewTrack(id)`; Ctrl/Cmd/Shift
  multi-selection only changes the selection and never starts or stops a preview. Preview
  is a separate audio path: it never pauses, stops or modifies OBS/main playback, never
  routes through the OBS cable, and uses its own output endpoint (`settings.preview_device`;
  `None` = Windows system default) and volume (`settings.preview_volume`, default 0.5).
  `PreviewTrack` checks a local file with `path.is_file()` before spawning anything and on
  a missing/unknown track publishes a warning notice (`"<title>" is unavailable: file not
  found on disk (<path>)`, or `Track is no longer in the library`) without starting audio.
  Valid previews use the same stream-only `source::spawn_stream` path starting at 0, with
  lazily spawned preview mixer/source workers. Plain-clicking the currently previewing
  selected track again sends `StopPreview`; clicking blank Library space or pressing Esc
  clears selection and stops an active preview; removing the previewed track stops it. A
  natural preview end, decoder failure or device error stops/clears preview and publishes
  warnings as appropriate (`Preview failed for "<title>": <message>`, `Preview unavailable:
  <message>`); preview workers are shut down on stop/end/error. `Command::SetPreviewVolume(v)`
  clamps finite `0..=1`, applies live to an active preview and persists
  `settings.preview_volume`; changing `settings.preview_device` stops an active preview and
  applies to the next preview. Preview state is exposed in `Snapshot.preview` (`PreviewView
  { track_id, title, state }`).
- **Unavailable local files & playback failures:** missing local files are unplayable at
  pick time (`path.is_file()`), skipped without stopping playback, and logged
  (`Skipped N unavailable file(s) in playlist "<name>"`); if a playlist has nothing playable
  because all its local items are missing, a warning notice reports `Playlist "<name>" has
  nothing playable: N local file(s) not found on disk` (otherwise a plain
  `Playlist "<name>" has nothing playable` warning log). A source/decoder failure on a
  picked track logs and publishes a warning notice
  `Playback failed: "<title>": <message>`, sets the transport error chip
  (`playback.last_error`), and skips to the next track immediately (no fade). Failures have
  a bounded skip limit per activation (one consecutive failure per playable item; limit =
  playable count): once all playable items have failed in a row the playlist goes silent
  and an error notice reports `All tracks failed in playlist "<name>" (N consecutive
  failures)`. A playlist with nothing playable is silent and failures never retry in an
  endless loop.
- **OBS disconnect**: keep playing; reconnect; reactivate only if the program scene differs
  from the last live scene. `Disconnected` clears the published `obs.scenes` and
  `obs.current_scene` (stale scene cards and the LIVE badge disappear; the Scenes panel
  also requires `obs.connected` for LIVE), while `live_scene`/playback and the current
  voice are retained; reconnect repopulates. Duplicate `Scenes`/`CurrentScene` reports for
  the same scene are ignored.
- **Manual transport** (`Next`, `Prev`, `Stop`, `TogglePause`, `Seek`): explicit user play
  intent — `Next`, `Prev`, and `TogglePause` (resume, or Play when the playlist is stopped/
  silent while paused) — clears `paused` for the active playlist. `Stop` and `Seek` preserve
  `paused`. `Next` while
  stopped starts the playlist; `Prev` restarts the current track when past 3 s, otherwise
  steps back. `Next`/`Prev` use the track fade unless the current voice is held paused
  (then immediate). `Seek` restarts the current source immediately at the offset,
  preserving paused state (it never sets or clears `paused`). While the live scene is
  excluded there is no active live playlist, so these transport commands (and media
  keys/tray/shortcuts) are no-ops and `Stop` leaves `playback.scene` unset.
- **Auto-start after automatic source management:** when auto sync added the active route's
  source to the live/OBS program scene (reported in `AutoSourcesSynced.added_scenes`) and
  playback is `Stopped` (not `Paused`) and the scene is not excluded and its bound playlist
  is non-empty and not paused, playback starts through the normal scene-entry path
  (`start_for_on_enter`, respecting the playlist's `on_enter` rule and notices); playing is
  unaffected and a paused voice stays paused. Auto sync never starts playback for scenes
  whose source was already present or was only present disabled; optimistic presence after a
  successful sync records all sent `target_scenes` as present but auto-start still uses only
  the genuinely `added_scenes` from the report. An explicit user **Stop**
  sets `manual_stopped`, which skips auto-start (a manual Stop is never overridden by
  automatic management, including after a route switch); it is cleared only by a real
  scene change or explicit user play intent, not by auto-start.
- **Library edits** while playing: removing the playing track stops it and advances/stops
  (advancing with the track fade when enabled); adding/removing/moving other items never
  interrupts the current track.

## 6. YouTube

- `AddYoutubeUrl(url)`: runs `yt-dlp` on a worker thread (UI stays responsive; shows a job).
  - Single video URL → one `youtube` track with resolved title, channel, duration.
  - Playlist URL → `--flat-playlist` expansion into one track per video at add time (cap
    300), duplicates skipped (exact URL), summary logged with pluralized copy (e.g. `Added 1
    track from YouTube playlist "…"`).
  - Added tracks/playlists publish a Success notice (`Added YouTube track "…"` / `Added N
    tracks from YouTube playlist "…"`); a duplicate URL or already-resolving URL
    (`Already in library: <url>` / `Already resolving: <url>`) and a playlist that adds no
    new videos (`No new tracks added from YouTube playlist "…"`) publish an Info notice.
    The UI no longer pre-announces "queued" before the engine's result.
  - Errors surface as an Error notice/toast with the full resolver message and a log line; no
    panic, no blocking of the engine.
  - Metadata/dump-JSON calls (`resolve_youtube`, `resolve_stream`) are bounded by a timeout
    (`run_bounded`/`run_dump_json_timeout`); on expiry the `yt-dlp` child is killed and the
    call returns a readable timeout error (`yt-dlp did not respond within <N>s`) instead of
    hanging a resolve job or playback. Every yt-dlp network command (dump-JSON and the
    stdout download pipe) also passes `--socket-timeout 20`; the stdout pipe read is
    cancellable (cancelled read reports `yt-dlp stream cancelled` and `Drop` kills/reaps
    the child and joins its stderr drain; §3).
- **yt-dlp auto-install**: Settings → YouTube offers a button (core `Command::InstallYtdlp`)
  that downloads the official Windows `yt-dlp.exe` release from
  `https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe` into
  `config/tools/yt-dlp.exe`, verifies it with `--version`, and sets `settings.ytdlp_path`
  automatically. Progress and the result (`Downloading` / `Done` / `Failed` + message)
  appear in Settings and the snapshot. A failure is shown readably and changes nothing.
  yt-dlp is public domain (Unlicense) and never committed to the repo. A manually entered
  path and the PATH fallback remain supported.
- **yt-dlp lookup order**: `settings.ytdlp_path` (auto-install writes
  `config/tools/yt-dlp.exe` here) → `<exe dir>/yt-dlp.exe` → `yt-dlp` on PATH.
- Playback: resolve a direct audio URL at play time (URLs expire) and stream it with Range
  requests. Format MUST be AAC/MP4 only because the build has no Opus decoder: the selector is
  `bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4][acodec^=mp4a]` with **no `/best`
  fallback**. If a video offers only Opus/WebM, the resolve fails with the clear error
  `No AAC/MP4 audio stream is available for this video (Opus/WebM is not supported)` instead
  of handing an undecodable stream to the decoder. If direct-URL streaming cannot work reliably, piping
  `yt-dlp -o -` stdout through a non-seekable `MediaSource` is acceptable; memory stays flat.
- **Covers**: YouTube tracks use the video thumbnail
  `https://i.ytimg.com/vi/<video id>/mqdefault.jpg`, fetched lazily on request and cached
  under `config/covers/`. Local tracks use embedded art (ID3/FLAC/MP4/OGG via `lofty`) or
  a folder/stem cover image file; if no real cover exists, the deterministic showcase
  gradient fallback (§3; 8 styles keyed by source identity + title, not disk-cached) is
  shown, while real art is still preferred/checked on reload.

## 7. OBS source setup

- "Set up OBS source" (`Command::SetupObsSource` → `ObsCommand::SetupSource { route }`
  targets the `audio_route` selected when clicked; the source keeps OBS's default audio
  tracks and the app never calls `SetInputAudioTracks`/`GetInputAudioTracks`) is
  idempotent.
  **VB-Cable route:** ensure a `wasapi_input_capture` input
  named `settings.obs_source_name` exists (create it if absent) with `device_id` set to the
  `CABLE Output` capture endpoint id (from `audio::find_capture_device`), set its monitor
  type to `OBS_MONITORING_TYPE_NONE`, and make sure it is an **enabled** scene item in
  **every** scene (OBS only mixes sources present in the active scene). An existing item
  that is disabled is re-enabled with `SetSceneItemEnabled` (manual setup only — automatic
  management never re-enables a user-disabled item); the result summary reports
  added, re-enabled and already-present counts and any failures. "Already exists" errors are
  treated as success. Result message goes to `obs.setup_message` + log and through the
  engine notice/toast path (Success on ok, Warning on failure). **Set up OBS source** is
  disabled while OBS is offline (`OBS is offline — reconnect first`); Settings → OBS
  renders `obs.setup_message` in the source/setup area (Manage & details source actions and
  wizard source step; the lean Done summary card no longer shows it), and `obs.setup_message` is cleared on route
  change, OBS disconnect, and fresh connect/session so it only reflects the current
  state/route (SetupResult notices remain Success/Warning); a successful setup clears
  `auto_source_error`/`auto_source_suppressed` and reconciles, and Done also completes
  from live presence (§8).
  Source naming is centralized in `api::obs_source_name(base, route)`: trimmed base,
  blank base → `"Scene Music"`; Cable keeps the base, Plugin appends `" (Direct)"`
  (e.g. `Scene Music (Direct)`).
- **OBS plugin route:** derive the source name `"<cable source name> (Direct)"` (from
  normalized `settings.obs_source_name`, default **Scene Music (Direct)**). Call
  `GetInputKindList` and look for the unversioned kind `obs_music_manager_source`; if
  missing, fail with an actionable message naming the install paths
  (`C:\ProgramData\obs-studio\plugins\obs-music-manager\`, portable
  `<OBS folder>\plugins\obs-music-manager\`), Settings → OBS **Install plugin** (button
  label follows state: Install plugin / Update plugin / Reinstall plugin), and restart,
  without modifying scenes. **Unified plugin-route source resolution** (shared by
  `SetupSource`, `RemoveSource`, `SyncAutoSources` and `WatchSource`/presence): if a
  plugin-kind (`obs_music_manager_source`) input with the exact derived name
  `obs_source_name(base, ObsPlugin)` exists, it wins; a wrong-kind input with that exact
  name is still a collision/failure. Otherwise the alphabetically first existing
  plugin-kind input is reused (so legacy/custom names such as
  `Obs Music Manager (Direct)` work consistently across setup, auto-sync, presence and
  remove). Cable route remains exact-name only. If none exists, `CreateInput`
  `obs_music_manager_source` with the derived name in the current program scene, enabled, no
  input settings. Set monitor type NONE best effort and ensure an enabled scene item in every
  scene (re-enabling disabled items via `SetSceneItemEnabled`), reporting counts/failures;
  never modify or remove the VB-Cable input or its scene items. The manual setup result
  messages name the route (remove messages name the actual resolved input).
- **Remove source from all scenes** (`Command::RemoveObsSource { route }` →
  `ObsCommand::RemoveSource { route }` → `ObsEvent::SourceRemoved { ok, changed, message }`);
  the UI asks for confirmation first. Resolution matches the §7 setup/auto rules: Cable
  targets the exact `"<base>"` as a `wasapi_input_capture` input only; Plugin uses the
  unified plugin resolution — exact derived `"<base> (Direct)"` plugin-kind input wins
  (wrong-kind exact name is a collision), else the alphabetically first existing
  plugin-kind input (`obs_music_manager_source`, optional `_v<digits>` suffix — no
  `GetInputKindList` requirement). Missing input → `ok: true, changed: false`
  no-op; exact derived name with a different kind → `ok: false` collision (nothing removed).
  Remove messages name the actual resolved input. On
  success every top-level scene item of that resolved source is removed from every scene
  (disabled items and duplicates included); OBS inputs are never deleted, the other
  route's source is untouched and scene items inside OBS groups are left in place.
  `changed` is true iff at least one scene item was actually removed; per-scene item
  failures are collected while remaining scenes/items are still attempted. The engine sets
  `obs.setup_message` + `setup_ok`, logs the result and posts a notice: `ok && changed` →
  Success, `ok && !changed` → Info (a no-op is never a green success toast), `!ok` →
  Warning. A successful manual removal (`SourceRemoved ok`, even a no-op) sets the
  runtime-only `ObsState.auto_source_suppressed = true` and pauses automatic placement
  (no re-add or cleanup from presence polls) until an explicit **Set up OBS source** click
  / successful setup result, an audio-route change, the auto-management toggle, or an OBS
  disconnect/reconnect. While automatic management is on, the confirmation dialog notes
  this pause; the card shows a paused hint. Manual removal does not immediately re-sync;
  after an `ok` `RemoveSource` the worker drains queued commands into deferred and
  skips/drops any queued `SyncAutoSources`, emitting one `AutoSourcesSynced { ok: true,
  changed: false, skipped... }` per dropped sync, and the engine's `Command::RemoveObsSource`
  handler calls `invalidate_sync_requests()` immediately so an in-flight sync cannot
  optimistically rewrite presence — a manual removal is never re-added by older/in-flight
  auto-sync.
- **Automatic OBS source management (settled; `auto_manage_obs_source`, default on):**
  only non-excluded scenes whose bound playlist exists and has at least one item are
  target scenes; scenes without a playlist or with an empty playlist are untouched by
  placement. Automatic placement adds the source to a non-excluded scene as soon as its
  playlist gets music and **keeps an existing placed source** when the playlist later
  becomes empty (it does not remove the active source from non-excluded scenes). Excluded
  scenes (`source_excluded_scenes`, exact case-sensitive names) are never auto-managed,
  never get the source added, are never cleaned up on a route change and are never
  auto-started; instead the app's active resolved source is removed from excluded scenes
  (manual Set up / Remove still work on every scene). Excluded scenes are hidden from the
  main app's Scenes panel, Scene Playlist selection/panel and Library "Add to…" playlist
  menu (saved playlists stay stored; visible only in Settings → OBS exclusions) and are
  silent during playback: switching OBS to an excluded scene saves the old position,
  fades/stops the old voice using scene-transition semantics, clears playback
  scene/playlist/track bindings and active runtime, keeps `live_scene` internally and
  never starts the excluded playlist; un-excluding the live scene reactivates it per its
  `on_enter` rule, unrelated settings edits do not reactivate it, and auto-start skips
  excluded scenes. While the live scene is excluded `live_playlist_id()` is `None`, so
  transport commands (`Next`/`Prev`/`TogglePause`/`Stop`/seek/playlist-pause) cannot activate
  or retain its playlist (`Stop` leaves `playback.scene` unset) and media keys/tray/shortcuts
  no-op. A successful manual removal suppresses automatic placement/cleanup
  (`auto_source_suppressed`, see above) and an auto-sync failure is stored in runtime
  `ObsState.auto_source_error` with one deduped Warning notice per distinct message
  (`OBS source auto-sync failed: …`); the error clears on success, auto-management
  off/toggle, route change, disconnect/reconnect, successful manual setup/explicit Setup
  click. On every natural trigger (connect, scenes/current scene, settings changes,
  presence changes, plugin readiness, `PluginKindObserved`) the engine reconciles via
  `ObsCommand::SyncAutoSources { generation, route, target_scenes, cleanup_scenes,
  cleanup_sources, excluded_scenes }` with a monotonic `generation` (stale/superseded
  `AutoSourcesSynced` results are ignored; the worker skips superseded queued syncs
  instead of executing them). On the plugin route the engine waits for the first
  `PluginKindObserved` or a Connected plugin handshake (whichever comes first) before sending
  a sync, and pins the plugin-kind component out of the signature while the link is Connected
  (the handshake proves availability), so initial connect sends one sync instead of
  Scenes-then-kind duplicates. `excluded_scenes` contains saved exclusions that are
  current OBS scenes in OBS order (stale names are never sent). While
  `auto_manage_obs_source` is ON the full sync carries the excluded list; while OFF and
  exclusions exist the engine sends a cleanup-only sync (empty target/cleanup/cleanup
  sources + the excluded list) so exclusion still removes the active source without
  placing it anywhere; with OFF and no exclusions it sends nothing. Pending cleanup is
  kept as exact `CleanupSource { route, name }` entries (bounded 8, deduped, never the
  active route+name; no plugin fallback and never touching the resolved active source):
  route changes and `obs_source_name` renames queue old exact names
  for both routes, rapid A→B→C or renames accumulate, and returning to a route removes it
  from the pending list:
  - The worker ensures the active route's source exists using the route resolution above:
    plugin route needs the plugin kind in `GetInputKindList`, reuses the exact derived
    name when present else the alphabetically first existing plugin-kind input, and
    creates the derived-name input only when missing in a target scene (nothing is created
    when `target_scenes` is empty); missing plugin or a wrong-kind collision on the exact
    derived name reports `ok: false`, `changed: false`, no modifications and no cleanup
    removal. Cable route remains exact-name only. Sets monitor type NONE best effort; the
    source keeps OBS's default audio tracks (no `SetInputAudioTracks`/`GetInputAudioTracks`).
  - Each target scene (never a scene in `excluded_scenes`) with no top-level scene item
    of that resolved source gets an enabled `CreateSceneItem`; existing items — even disabled
    ones — are left alone (a user-disabled item is never re-enabled), and duplicates are
    never added. No other scene is touched.
  - Excluded-scene cleanup: once the active resolved input exists (it is never created
    just to remove it), every top-level scene item of the active source is removed from
    each scene in `excluded_scenes` without deleting inputs. This works even when
    `target_scenes` and `cleanup_sources` are empty. `GetSceneItemList` / `RemoveSceneItem`
    failures are collected in the report, make `ok: false` and set `cleanup_failed: true`
    (so they retry automatically) while the remaining scenes are still attempted.
  - Cleanup of `cleanup_sources` (exact `{ route, name }` targets, never the active
    route+name) runs once the active source is ensured, **or when no target scene needs
    the active source** (so cleanup runs even with empty targets, without creating
    inputs): each cleanup source's top-level scene items are removed from
    `cleanup_scenes` (all non-excluded scenes) via `GetSceneItemList` +
    `RemoveSceneItem` after verifying its kind via `GetInputList`. Inputs are never
    deleted; a missing input is a confirmed no-op; a foreign-kind/foreign-name input is
    left alone (never adopted/modified). A `GetInputList` failure or scene read/remove
    failure returns `ok: false` with `cleanup_failed: true` (reporting what was done) and
    keeps those cleanup entries pending for automatic retry. **Limitation:** once a cleanup entry
    is confirmed, stale inactive-route/old-name items in scenes that were excluded at
    cleanup time (or that appear only later) are **not** retroactively cleaned (the
    excluded-scene cleanup above applies the active resolved source to current OBS
    excluded scenes).
  - Idempotent and deduplicated by the engine's signature: an already-satisfied state
    returns `ok: true, changed: false` with empty `added_scenes`/`removed_scenes`
    (`changed` is true iff at least one scene item was added or removed); identical
    signatures are not re-sent; a failed plugin-route sync keeps its signature until an
    input changes (scenes, excluded scenes, plugin readiness/`plugin_kind_available`) so
    it is not spammed. Cleanup or excluded-scene cleanup failures (`cleanup_failed: true`)
    reset the signature, keep the deduped warning/`auto_source_error`, dedupe repeated
    identical warn logs, and schedule an automatic retry after ~3 s
    (`AUTO_SYNC_CLEANUP_RETRY`; cleared on success, route/name change, disconnect,
    suppression or invalidation).
  - Emits one `AutoSourcesSynced { generation, route, ok, changed, added_scenes,
    removed_scenes, cleanup_failed, message }` (log only, no manual toast). On success
    for the active route the engine confirms the cleanup entries carried by that request,
    clears `auto_source_error`, optimistically marks **all** scenes in the sent request's
    `target_scenes` present in `source_presence` (not just `added_scenes`; disabled items
    keep their disabled flag) so a satisfied/reconnected layout does not trigger a
    redundant poll-triggered third sync — actual poll-reported missing scenes still resend
    — auto-start still only uses genuinely `added_scenes`, drops excluded scenes reported
    in `removed_scenes` from `source_presence`, refreshes its signature, and may
    auto-start playback per §5.
  - Manual `SetupResult` / `SourceRemoved` do not immediately trigger a resync; changing
    settings (route, source name, auto switch, exclusions) or a natural
    OBS/presence/plugin-kind trigger does. Turning `auto_manage_obs_source` off leaves
    existing sources/items in non-excluded scenes in place and stops automatic placement/
    cleanup, except that excluding a scene still triggers a cleanup-only sync (see above)
    to remove the active source from excluded scenes.
  - Top-level scene items only: items inside OBS groups are never seen, added or changed.
- **OBS source presence watch:** while connected the worker runs `ObsCommand::WatchSource
  { route }`: input presence every 1.5 s (`SOURCE_POLL_INTERVAL`); top-level scene-item
  presence is scanned on the first poll, after a route/scene-list change, and every 4th
  poll (`SOURCE_PRESENCE_SCAN_EVERY` ≈ 6 s); the next poll is scheduled after the current
  one finishes; one bounded 2 s overall poll budget (`SOURCE_POLL_BUDGET`) aborts
  remaining scene scans on the first timeout/failure; 750 ms per request; no polling while
  disconnected; cached scene list. `WatchSource` uses the §7 route resolution, caches the
  resolved input name and forces a fresh presence scan if that resolved name changes; it
  survives deferred/session loss and
  reconnect (engine re-sends it on `Connected`); a scene-list refresh triggers an
  immediate presence poll. Emits `SourceObserved { route, source_found, present_scenes,
  disabled_scenes }` only when the observed state changes. The engine updates runtime-only
  `ObsState.source_presence` (`ObsSourcePresence`, never persisted; present = at least one
  top-level item, disabled = present but every matching item disabled) which drives the
  per-scene status UI and re-reconciles when presence changes; no-op observations do not
  republish or write settings. UI: Settings → OBS has two separate cards — the switch-only
  Automatic source management card (`obs-auto-source-card`, switch `obs-auto-source-manage`,
  error row from `auto_source_error`, paused hint from `auto_source_suppressed`) and,
  after it in Manage & details, the Scene exclusions card (`obs-scene-exclusions-card`
  with title/description/count keys `obs-scene-exclusions-title/desc/count`,
  offline/stale handling `obs-scene-exclusions-offline`): **collapsed by default** behind a
  header toggle (`obs-scene-exclusions-toggle`, `role=button`, Enter/Space) showing the
  title + exclusion summary count (`AppState.obs_scene_exclusions_open` defaults false);
  expanding reveals description, offline hint, divider and card-like rows with scene name,
  track-count/no-songs subline (`obs-source-tracks-*`), live status badge **Present /
  Disabled in OBS / No songs — skipped / Not present / Excluded / Not in OBS** (stale
  saved exclusions kept so they can be un-included), and an **Include switch**
  (`role=switch`, `obs-source-exclude-*`, checked/on by default = scene included; off =
  excluded; visible `Included`/`Excluded`, accessible label `Include <scene>`). Persisted
  semantics are unchanged: `source_excluded_scenes` still stores excluded names, empty =
  none excluded. Summary copy separates stale saved
  exclusions from OBS scene totals (`No scenes excluded` / `1 of 4 scenes excluded` /
  `All N scenes excluded`; with stale names e.g. `1 of 4 scenes excluded · 1 not in OBS`,
  stale-only `1 saved exclusion not in OBS` / `2 saved exclusions not in OBS`), offline copy
  "Connect to OBS to list scenes." vs connected-empty "No scenes reported by OBS."
- `Connected { version }` carries the **obs-websocket** version from the WebSocket Hello
  frame (not the OBS Studio version): the status bar shows `OBS connected · WebSocket
  {version}`, Settings → OBS shows `Connected to OBS (WebSocket {version})`, and the Log
  records `Connected to OBS (WebSocket {version})`. The demo log fixture reads
  `Connected to OBS (WebSocket 5.5.0)`.
- OBS config change (host/port/password/source name) triggers a fresh `Connect`.
- Scene discovery (`Scenes` / `CurrentScene` events) drives playlist auto-creation: every
  discovered scene gets its one playlist (§4, §5).

### 7.1 OBS plugin (direct audio) lifecycle

- **Manual trigger only — no auto-install/auto-upgrade.** Discovery, install, upgrade,
  cleanup and uninstall start only from explicit Settings → OBS actions:
  `Command::InstallOrUpdatePlugin` (button label follows state: **Install plugin** /
  **Update plugin** / **Reinstall plugin**),
  `Command::UninstallPlugin` (after **Uninstall plugin?** confirmation, button
  **Uninstall plugin**), and `Command::RestartObsForPlugin` (**Restart OBS now** to finish
  a staged update). `SetObsInstallPath` (validated **Choose OBS folder…**) only stores the
  path. Nothing installs or upgrades because OBS is detected, the app starts, the route
  changes or an old plugin handshakes. Staged/deferred actions are remembered in
  `<config>/plugin-pending.json` (§ Staging below); automatic completion at app startup or
  after OBS exits only honors that marker and only when no elevation is needed — it never
  triggers a UAC prompt automatically; if access is denied the action stays pending with
  its marker/staging and `NeedsElevation` until the user clicks **Install plugin** /
  **Update plugin** (state label) or **Restart OBS now**. Duplicate queued explicit action commands
  (Install/Upgrade/Restart/Uninstall) are coalesced after an explicit action (no double OBS
  close/relaunch or spurious toast). `NeedsElevation` guidance is action-aware: pending
  Uninstall → click **Uninstall plugin** (or **Restart OBS now** if enabled); pending
  Install/Upgrade → Install/Upgrade wording; pending None → generic retry the action you
  clicked (never auto-finishes).
- **Periodic health detection (detect & guide only):** the installer worker
  (`omm-plugin-install`) runs an idle health poll every 2 s (`HEALTH_POLL_MS = 2000`): while
  OBS is closed only a cheap OBS-process check runs (no discovery/filesystem/plugin probes);
  on OBS open/close transitions it rescans discovery; while OBS is running it rebuilds the
  plugin view cheaply (target DLL presence) and emits a `View` only when changed. A health
  tick never stages/applies plugin changes, writes, logs, shows notices, elevates or
  restarts OBS — install/update/uninstall/restart + UAC stay manual-only — but it keeps
  running read-only checks while a pending action is blocked on `NeedsElevation` (it is only
  skipped on shutdown or before the first scan); `rescan()` updates `obs_running_last` so an
  engine-triggered `Scan` does not cause an extra discovery pass on the next health tick.
  `Scan`, `Context` and `SetObsPath` only refresh status/view. The OBS worker probes `GetInputKindList` right
  after connect and every 2 s while connected (`PLUGIN_KIND_POLL_INTERVAL`, bounded
  per-request timeout) and emits `ObsEvent::PluginKindObserved { available }` only on
  change/first probe; `UnknownRequestType` disables the probe for the session and emits
  `false` once; generic failures/timeouts are silent. `ObsState.plugin_kind_available:
  Option<bool>` is runtime-only (`None` unknown/disconnected, `Some(true)` OBS lists the
  plugin kind, `Some(false)` connected but not listed) and clears on disconnect. The engine
  handles `PluginKindObserved` (visible only on change; retries auto-sync because
  `plugin_kind_available` is part of readiness, pinned out while the link is Connected),
  resets it on Connected/Disconnected, sends read-only `InstallCommand::Scan` on
  connect/disconnect only for a real transition (`was_connected || reason_changed`, not
  repeated identical `Disconnected` backoff retries), and skips publishing for
  duplicate/unchanged installer `View` events (full-view compare). UI plugin
  details/wizard/checklist/Done tile use one coherent health summary combining installed
  files, OBS plugin-kind detection and pipe communication, with a shared health chips row
  in the details card and wizard plugin step (`Files: …`, `OBS: plugin loaded` / `OBS:
  plugin not loaded` / `OBS: checking…` / `OBS: connect to check`, `Source: connected` /
  `Source: waiting for a source` / older-plugin variants etc.), shown behind the shared
  collapsed-by-default `Show details`/`Hide details` toggle; the listening state shows
  `Loaded in OBS — waiting for a source` when files are ready and OBS lists the kind. The
  setup-progress plugin step is complete when a healthy current handshake has ready files
  OR OBS reports the plugin kind loaded and files are ready (Current/NewerCompatible/
  NoHandshake, no unhealthy handshake), so setup can advance before a source creates the
  pipe handshake. A healthy current handshake with no pending action overrides lagging
  installer discovery (`Missing`/`NoHandshake`/`Outdated`): the plugin step is done, the
  Done tile pill is `Connected` (Ok), Continue is unblocked, while the Files chip stays
  `Files: installed` (`plugin_files_chip` behavior preserved); unhealthy/outdated/
  incompatible/error/working/pending states keep their own status, and an older handshake
  still needs the plugin update. The `NoHandshake` button label is `Reinstall plugin` (not
  `Install plugin`) and non-primary when not actionable; incompatible guidance is `Update
  the app, or uninstall and reinstall the plugin` (helper/tooltip aligned). The plugin
  details card shows a primary status row (+ essential error/warn detail and callouts/notes);
  secondary content — health chips, bundled version meta, non-error link detail, target
  folders/OBS installations, folder picker and Uninstall row (`obs-plugin-uninstall-row`) —
  sits behind a collapsed-by-default `Show details`/`Hide details` toggle
  (`obs-plugin-details-toggle`, shared with wizard Step 3); error/warn link detail stays
  visible outside the toggle.
- **Discovery (`omm-plugin-install` worker):** read-only scan of running `obs64.exe`
  image paths, Windows uninstall registry entries, default
  `%ProgramFiles%\obs-studio\bin\64bit\obs64.exe`, and persisted `settings.obs_install_path`;
  validate the OBS 33+ folder/`obs64.exe` and version; classify Regular (target
  `C:\ProgramData\obs-studio\plugins\obs-music-manager\`) vs Portable (target
  `<OBS folder>\plugins\obs-music-manager\`). The regular ProgramData target is always
  included in `PluginInstallView.targets` even when no supported OBS install is discovered
  (presence = target DLL present), so Uninstall cleanup works for leftover ProgramData
  files; Uninstall is enabled for a present target even with an empty OBS list. An
  invalid/rejected user folder keeps the raw
  path in `PluginInstallView.selected_obs_path = Some(raw)`, sets `state = Error` and
  `detail = "Invalid OBS folder: <path> — <reason>"`, and stays across scans/context updates
  until changed/cleared; the UI marks it `(not valid)`, disables Install with
  use-automatic/choose-valid guidance and offers **Use automatic discovery**
  (`SetObsInstallPath(None)`); a valid/cleared folder resets automatic-apply blocking. An
  explicit `InstallOrUpdate` clears the stale path-error override and falls back to the
  discovered/previous valid target (it does not keep showing `Invalid OBS folder` after a
  successful install). `NoHandshake` detail is exactly `Plugin files are installed — click
  Set up OBS source to add it (or restart OBS to load the plugin).` OBS
  `ObsState.streaming`/`recording` are fed by `ObsEvent::Activity`: the initial query runs
  before `Connected` is emitted (event order `Activity → Connected → Scenes`), then polls
  every 500 ms while connected; timeout/generic failures retain the last known
  streaming/recording value (so an active OBS never briefly looks idle); 204
  (`UnknownRequestType`) disables that request and forces its value false.
- **Bundled payload:** `plugin\` beside the app exe containing exactly
  `obs-music-manager.dll`, `LICENSE`, `README.txt` (regular non-empty files; missing/extra/
  reparse rejected before any write). Expected plugin version 0.1.0 and protocol 1 are
  compiled into the app; there are **no SHA-256, manifest or hash checks**.
- **Version truth:** the plugin's spoken `HELLO` version/protocol is the installed-version
  truth. Equal version + protocol 1 → current; older spoken version/protocol → outdated
  (AUDIO not allowed, install/upgrade offered); newer protocol-1 version → compatible and
  kept (never downgraded); other protocol → incompatible (AUDIO refused, update-app
  message); older/outdated handshake never auto-upgrades. Audio is allowed only for
  protocol 1 with spoken version ≥ expected.
- **Staging/apply/rollback/uninstall:** stage payload under
  `config/plugin-staging/0.1.0/` when needed; backups under `config/plugin-backup/`; apply
  only when OBS is not running (or after the consented graceful restart) using temp →
  backup → atomic move; roll back to the old state on any failure; clean exact app-owned
  legacy copies (`obs-music-manager.dll`/owned data folders under the old OBS plugin paths)
  during install/upgrade/uninstall. Uninstall removes only owned files/staging/legacy copies
  and never touches OBS scenes, sources or config. **Pending marker:** every staged/deferred
  action writes `<config>/plugin-pending.json` (`{ "action": "install"|"upgrade"|
  "uninstall", "version": "0.1.0" }`, atomic tmp+rename) outside staging; `version` is
  required and must equal `0.1.0`, and a corrupt, version-mismatched or unknown-action marker
  is ignored, removed once and logged. Scheduling a pending Uninstall clears staging so a
  superseded install cannot auto-apply after restart. Startup/after OBS exits, and
  `RestartObs` (which can complete a pending Uninstall even when no supported OBS install is
  found), only auto-apply the action recorded in that marker, directly and only without
  elevation (staged install/upgrade or pending uninstall cleanup); access denied keeps the
  pending state/marker/staging plus `NeedsElevation` until an explicit click and never
  triggers UAC automatically.
- **Running-OBS guards:** never replace a loaded DLL in place and never force-kill OBS.
  If OBS is connected and idle, an explicit install/upgrade/uninstall click may gracefully
  close OBS (`WM_CLOSE`, wait ≤15 s), apply, and relaunch the same exe (command line
  preserved when readable); timeout/failure aborts without killing. If OBS is streaming or
  recording, defer without prompting/closing (`UpdateDeferred`); if streaming state is
  unknown/disconnected, do not close OBS — stage/mark `RestartRequired` and offer
  **Restart OBS now**. **Restart OBS now** is enabled for a pending action even while OBS
  is offline (the worker applies/completes the pending change, with elevation if needed);
  it is blocked while the installer is `Working` or OBS is connected and streaming/
  recording, and hidden while `Working` (including `Working` with a pending action).
  Pending staged work can be finished by clicking **Restart OBS now**, or may apply itself
  at startup/after OBS exits only when recorded in `plugin-pending.json` and no elevation
  is needed (never auto-UAC; denied access stays pending with marker/staging until an
  explicit click).
- **UAC helper:** if a direct write is denied (ProgramData/Program Files), launch
  `obs-music-manager.exe --plugin-helper <install|upgrade|uninstall> <obs-folder>
  <payload-dir> [config-dir]` elevated (`runas`). Dispatch happens at the very start of
  `main` before core/UI/single-instance; the app always passes its config dir as the
  optional 4th argument so the elevated helper's log/backups/staging validation use the
  app's config dir even with a custom `OMM_CONFIG_DIR`; `spawn` absolutizes/normalizes a
  relative `OMM_CONFIG_DIR` (and the helper default config dir) so the elevated helper
  always receives an absolute path; the 3-argument manual form works with the default
  config dir. The helper re-validates the fixed op, validated OBS 33+
  folder, config dir (absolute, no `..`, no reparse), app-owned payload folder (or staging),
  and targets strictly inside the allowed ProgramData or `<obs folder>\plugins` roots
  (normalized, no `..`/reparse escapes); no hashes. Windows argument quoting doubles
  trailing backslashes in paths/roots (e.g. config dir `C:\cfg\`). Elevated `uninstall`
  does not require the payload folder (payload argument ignored; root/target/reparse
  validation kept). Only
  a cancelled UAC prompt is `NeedsElevation`; helper validation/I/O failures surface as
  `Error` with the helper log path (`<config>/plugin-helper.log`). The app re-scans files
  after the helper returns and verifies the handshake on the next start.
- **Status views:** `Snapshot.plugin_link` (`PluginLinkState::{Listening, Connected,
  Incompatible, Error}`, spoken version/protocol/OBS version, detail, stats) and
  `Snapshot.plugin_install` (`PluginInstallState::{Idle, Working, Missing, NoHandshake,
  Current, Outdated, NewerCompatible, Incompatible, RestartRequired, UpdateDeferred,
  NeedsElevation, UnsupportedObs, Error}`, discovered OBS rows, `selected_obs_path`,
  `bundled_plugin_version`, `detail`, `targets`, `pending`), plus runtime-only
  `ObsState.plugin_kind_available` from the periodic detection above. `selected_obs_path` may hold
  the raw invalid/rejected path with `state = Error` and the `Invalid OBS folder: …` detail
  above. The UI reuses `crate::plugin::PROTOCOL_VERSION` (no local duplicate) and compares
  link versions with `crate::plugin::compare_spoken_version`; protocol mismatch reads
  `Plugin protocol {p} is incompatible — update Obs Music Manager.` (or `Plugin protocol
  unknown is incompatible — update Obs Music Manager.` when protocol is omitted), while
  an unrecognised/empty protocol-1 spoken version reads `Plugin reports an unrecognised
  version — reinstall or update the plugin.` Transitions and results log; worker events
  surface as generic notices/toasts.
- **Release packaging:** `.github/workflows/release.yml` (tag `v*`) checks tag/version and
  plugin version constants, builds the release exe and the plugin DLL (`plugin\build.ps1
  -StubObsImportLib`, CTest 2/2), then `scripts/package-release.ps1` produces
  `dist\obs-music-manager-<version>-windows-x64.zip` (exe, `README.md`,
  `THIRD_PARTY_NOTICES.md`, `plugin\obs-music-manager.dll`, `plugin\LICENSE`,
  `plugin\README.txt`) and `dist\obs-music-manager-plugin-<version>.zip`
  (`obs-music-manager\obs-music-manager.dll`, `LICENSE`, `README.txt`), publishing both as
  assets on the GitHub Release.

## 8. UI requirements

- Dark, compact styling; **11 built-in palette themes** — dark: Graphite (`graphite`),
  Macchiato (`macchiato`), Mocha (`mocha`), Frappe (`frappe`), Ember (`ember`), Mosslight
  (`mosslight`), Foundry (`foundry`); light: Latte (`latte`), Nordic Frost
  (`nordic-frost`), Oatgrass (`oatgrass`), Lavender Haze (`lavender-haze`) — default
  `graphite`, plus user custom themes loaded from `config/themes/*.json` using the same
  palette token template (§4). The built-in palette hex table is single-source in
  `api::BUILTIN_PALETTES`/`api::BUILTIN_THEME_IDS` (11 entries) and consumed by both the
  UI resolver and the custom-theme template (Graphite). `muted` and `faint` meet
  >= 4.5:1 WCAG AA contrast on `bg`, `panel`, `panel_deep`, `card` and `card_hover` for
  every built-in palette including Latte, keeping the text > muted > faint hierarchy
  (unit-tested; the card/hover surfaces are checked for all palettes, not skipped for
  light ones). The light semantic inks (`accent_text`, `purple_text`, `amber_text`,
  `red_text`) also meet AA on light surfaces. Latte tokens: `text #3A3D52`, `muted
  #414459`, `faint #484B62`. The selected theme id persists in `settings.theme`; an
  unknown or deleted selection falls back to Graphite and resets the setting. The optional
  `themes/` folder is a separate 14-theme importable pack (9 dark + 5 light; not built in)
  with `themes/README.md` and `themes/preview.html`; the six promoted themes (Ember,
  Mosslight, Foundry, Nordic Frost, Oatgrass, Lavender Haze) are built in instead.
- **Spacing and layout tokens (MUST).** All spacing, padding, gaps, corner radii and
  control heights come from the tokens in `src/ui/theme.rs`; no raw geometry numbers for
  these outside `theme.rs` / the tokens:
  - `Space`: `XXS` 2 · `XS` 4 · `SM` 6 · `MD` 8 · `LG` 12 · `XL` 16 · `XXL` 24
  - `Radius`: `SM` 4 · `MD` 6 · `LG` 8 · `XL` 10 · `XXL` 14 · `PILL` 999
  - `Heights`: `TOP_BAR` 40 · `PANEL_HEADER` 34 · `ROW` 34 · `BUTTON_SM` 26 ·
    `BUTTON_MD` 30 · `TRANSPORT` 78 · `TRANSPORT_BUTTON` 38 · `STATUS` 28 ·
    `COVER_LIST` 28 · `COVER_GRID` 112 · `COVER_CARD_W` 124 · `MIN_PANE` 220 · `DIVIDER` 1 ·
    `DIALOG_LOG_H` 480 · Settings ladder `SETTINGS_BUTTON` 38 · `SETTINGS_BUTTON_SM` 34 ·
    `SETTINGS_BUTTON_LG` 40 · `SETTINGS_ICON_BUTTON` 38 · `SETTINGS_NAV_ROW` 40 ·
    `WIZARD_CTA` 44 · `WIZARD_BADGE` 44 · `WIZARD_DONE_BADGE` 48 · `SETUP_ROW` 36 ·
    `DIALOG_BUTTON` 28. `COVER_GRID` equals `COVER_CARD_W - 2 * Space::SM` (124 - 12 = 112),
    so a Box card's square cover fills its content box with equal `card_pad` padding on all
    four sides at every item scale (Mid card 124×188, Large 155×235). Outer Box cards use
    `Radius::XL` (10); inner covers/rows use `Radius::MD` (6). Main-app `Heights::BUTTON_SM`
    stays 26 px; dialog action buttons and the dialog header close use `DIALOG_BUTTON` 28 px
    (`make_kit`); `settings_kit(k)` applies the Settings ladder (standard 38, small/quiet 34,
    icon 38, quiet rows 36, nav/Back-Continue/Large 40, primary CTAs 44) to every Settings tab.
  - `Widths`: `SETTINGS_NAV` 176, `SETTINGS_CONTENT` 760, fields, selects, theme cards
    (`THEME_CARD` 160 so 11 built-ins lay out 4+4+3 in the 4-column grid at 1280 px),
    sliders, time/duration, index, help columns, status log, toast max (560), icon-button
    hit targets (26 px), `CAPTION_BUTTON` 40, `DIALOG_SM` 440, `DIALOG_LOG_W` 760,
    `PLAYLIST_ON_ENTER` 210, `GROUP_INDENT` 11 (ungrouped header indent matching the group
    disclosure chevron).
- **Item scaling (`ItemScale` / `ItemMetrics`).** One shared `settings.item_scale` chooses
  **Small / Mid / Large** (default **Mid**; serialized `small`/`mid`/`large`; factors
  0.85 / 1.0 / 1.25) for both the Library and Scene Playlist panels together.
  `theme::ItemMetrics::new(scale)` centralizes the token-derived scaled metrics
  (rows/cards, covers, titles, format tags, metadata, durations, pills/badges, padding
  and gaps) and scales text styles; `ui/track_widgets.rs` renders the shared rows/cards
  for both panels. The setting applies immediately and persists; transport, panel headers
  and other chrome are unchanged. Demo scenes: `demo-scaled` (Large), `demo-box-scaled`
  (Large), `demo-scaled-small` (Small).
- **Keyboard activation & focus.** Every custom interactive control has a keyboard path:
  Settings tabs (Enter/Space activates; Up/Down/Left/Right moves to the adjacent tab and
  focuses it), theme cards (Enter/Space), Playback scene-entry radio rows (Enter/Space;
  arrows move between choices), Library/Playlist rows and cards (Enter/Space activates;
  on a Library item a plain activation selects and previews it or stops its active preview,
  like a click), scene cards, group collapse toggles, the transport error chip (Enter/Space
  opens the Log), toast close and titlebar caption buttons. A focused Scene Playlist item
  can be reordered from the keyboard with Alt+↑ / Alt+↓ in both List and Box views (List
  rows additionally have Move up / Move down buttons). Shared helper
  `widgets::key_activate` / `is_activate_key`; focus-visible styling comes from the kit.
  **Delete key** (fixed, main screen only): ignored on Settings/Help/Shortcuts, while any
  overlay/menu/confirmation/Log is open, while text editing or recording a shortcut, and
  when nothing is selected; configurable shortcuts retain precedence. Context precedence
  when both a Library selection and a selected Scene Playlist item exist follows the
  selected pane (`ui/mod.rs::delete_action`): Library opens the existing
  `Confirm::RemoveTracks` confirmation dialog (same as the footer **Delete** button); Scene
  Playlist removes the selected item from that scene's playlist immediately (same as the ×;
  the library track and its file are untouched); the Scenes pane deletes nothing.
- Custom titlebar/top bar (`Heights::TOP_BAR`) with a full-width 1 px bottom divider
  (`Heights::DIVIDER`): `File` menu → Settings, Help, Keyboard shortcuts, Exit; `Docks`
  menu → Reset docks, Fullscreen selected pane (the Guide item was removed; the Help &
  Guide screen remains available from File → Help, `F1`, Settings → About, and the Help
  button); window minimize/maximize/close. (A plain window with an in-app top bar is an
  acceptable fallback if custom chrome blocks the release.)
- **Dock workspace** (rune-kit `Dock` + `DockLayout`): panels **Library**, **Scene
  Playlist**, **Scenes**; panes can be dragged to redock/split; minimum pane width
  `Heights::MIN_PANE` (220 px). **Click a pane to select it** (subtle accent outline); press
  `~` (default binding = unshifted backquote key `` ` ``, displayed `~`; configurable) to
  maximize/restore the selected pane (also `Docks` → Fullscreen selected pane). Per-pane
  maximize buttons are removed. Layout persists to `config/dock_layout.json`; **Reset
  docks** restores the default layout. Default layout (picked 2026-12-21): **V2 — Scenes
  first** (Scenes 22% · Scene Playlist 46% · Library 32%); v1 (sketch), v3 and v4 stay
  selectable via `OMM_UI_LAYOUT=v1..v4`.
- **Library panel**: search; **Import files** (native multi-file dialog) and **Import
  folder** (native folder dialog), plus drag/drop files or folders anywhere on the window
  (recursive folder scan on a worker; path-only references, never copied/moved; supported
  formats `mp3`/`wav`/`flac`/`ogg`/`m4a`/`aac`/`aiff`/`aif`/`mp4`/`mkv`, no Opus; duplicates
  skipped; local durations probed from metadata with the Symphonia fallback); Add URL (inline YouTube URL field); groups
  as collapsible sections with rename/delete + an Ungrouped section; "New group" from
  selection; multi-select (click, Ctrl+click, Shift+click range; a plain click or Enter/Space
  selects only that track and toggles its Library preview — clicking the already-previewing
  selected track stops it, while Ctrl/Cmd/Shift selections never start or stop a preview);
  bulk selection footer with
  **Add to {Scene}** (primary, when the selected scene has a playlist), **Add to…** (menu of
  every non-excluded scene's playlist; disabled placeholder `No visible scene playlists` when
  playlists exist but all are excluded, still `No playlists yet` when none), **New group**, and **Delete** (removes the selected tracks from
  the library after a confirmation; files on disk are untouched) — bulk actions, no per-item
  add/remove menu; pressing `Delete` with a Library selection opens the same confirmation
  dialog; kind tag (YT/FILE, or `?` for missing), duration, and a shared **playing/selected
  highlight** (playing rows/cards get the accent wash + soft accent border; selection gets
  the accent border; selection wins). No tiny indicator glyph or indicator column; the
  transport Play/Pause icon shows playback state. Library List highlights the playing row
  like Scene Playlist. Two layouts via `settings.library_view` (Settings → Appearance):
  **List** (default, rows with a `COVER_LIST` thumbnail) and **Box** (cover-card grid with
  `COVER_GRID` art; covers centered; fixed two-line title area via
  `ItemMetrics::title_height`, titles wrap to max 2 lines, remove X consistently placed and
  aligned; equal card heights across a row; cover fills the card content box with equal
  padding on all four sides — cover 112 px, card 124 px wide at 100%, Mid 124×188, Large
  155×235; outer card radius `Radius::XL`, inner cover radius `Radius::MD`). A track row/card (or the current selection)
  can be dragged onto the Scene Playlist panel to add it. Clicking empty space in the panel
  or pressing `Esc` clears the Library selection and stops any active preview (`StopPreview`);
  removing the previewed track also stops it. Missing local files show a warning and do not
  start preview/playback; preview failures/device errors show warnings. If the chosen Show
  group is deleted, the
  filter resets to All; deleting the filtered group or an empty filter shows a clear
  fallback empty state. Cover art is lazy: a temporary placeholder shows while loading; when
  no real art exists the engine supplies a deterministic showcase gradient (8 styles, stable
  per track, not disk-cached; real art preferred on reload). Rows/cards report
  viewport visibility via `on_visible` and clean up via `on_unmount` into per-panel
  `AppState.cover_visible` (`CoverVisibility { library, playlist }`).
- **Scene Playlist panel** (edits the selected scene's playlist; default = live scene;
  every OBS scene has one auto-created playlist; excluded scenes are never selectable and
  an excluded selected scene behaves like no selection, with copy "Select a scene in the
  Scenes panel to edit its playlist. Excluded scenes are managed in Settings → OBS."):
  read-only header showing the scene /
  playlist name once (no rename, pencil or inline edit, no duplicate binding row);
  per-playlist on-enter selector (Fresh / Resume / Restart); items in List or Box layout
  via `settings.playlist_view` (cover thumbnails; Box cards centered cover filling the
  content box with equal padding, outer card radius `Radius::XL`, inner cover radius
  `Radius::MD`, fixed two-line title area, equal row heights, remove X aligned); click an
  item to select/highlight it
  (accent border) — clicking blank space or pressing `Esc` clears the selection, and
  selection clears when the selected scene changes; playing items use the shared highlight
  (accent wash + soft border; selection wins) with no tiny indicator glyph; remove item
  (× button or pressing `Delete` with that item selected — playlist only, library track
  untouched);
  reorder by dragging rows/cards up/down, with the List rows' Move up / Move down (↑/↓)
  buttons, or from the keyboard with Alt+↑ / Alt+↓ on a focused item (List and Box);
  "Add selected (N)" from the library lives in this panel's footer; drop target for library
  drags; LIVE badge when it is the active scene's playlist.
  No paused badge (the transport play/pause icon conveys state). Mode (Shuffle/Ordered) and
  Play/Pause live in the transport bar only and are NOT duplicated here (no separate paused
  toggle). No create/delete/assign/unbind/rename controls.
- **Scenes panel**: lists non-excluded OBS scenes in OBS order with each scene's track
  count only (`♪ Empty` / `♪ N tracks`) — the playlist name is not repeated because it
  equals the scene; header count and search skip excluded scenes; excluded scenes are not
  selectable; when every reported scene is excluded the panel shows the empty state "All
  scenes are excluded" (with guidance to manage exclusions in Settings → OBS); saved
  playlists for excluded scenes live only in Settings → OBS exclusions, while playlists
  for missing non-excluded scenes still surface; live scene highlighting; selected scene
  outline; click or keyboard-activate (scene cards are focusable; Enter/Space) selects for
  editing. The duplicate OBS connection indicator is
  removed (connection status lives in the status bar only; the offline empty-state remains).
  OBS disconnect clears `obs.scenes`/`obs.current_scene`, so no stale scene cards or false
  LIVE badge remain; LIVE highlighting also requires `obs.connected`. Reconnect repopulates.
  No assign/unassign/create/delete-playlist actions.
- **Transport bar** (`Heights::TRANSPORT`): top row is a full-width seek/progress row
  (elapsed/total; a real seek slider when duration is known — local durations come from
  metadata/container probe and startup backfill — otherwise an inert bar; a drag/seek
  target is held in `ScrubOverride { track_id, target_ms }` tied to that track and shown
  instead of the reported position until playback reaches the target (< 1500 ms), and is
  cleared immediately when playback stops/fails, the track changes/disappears, or the
  target is reached); bottom row has three columns —
  now-playing title + labelled scene subtitle left (`Scene: <name>`, or
  `No active scene playlist` when none; a playlist name is only added if it ever differs
  from the scene), prev / play-pause / stop / next **exactly centered**
  (`Heights::TRANSPORT_BUTTON` = 38 px buttons with larger icons), mode (Shuffle/Ordered)
  toggle + master volume slider right. Play/Pause controls pausing (toggle it to pause or
  resume; there is no separate paused toggle); the transported Play/Pause icon shows the
  state. Play is disabled when the active playlist has no tracks to play. The selected
  Shuffle/Ordered segment has a high-contrast accent fill with inverse text (light palettes
  use the `accent_text` fill). When no scene playlist is active (`active_playlist_id` is
  `None`), the Shuffle/Ordered segmented control is built with no selected segment, both
  segments `State::Disabled`, `aria_disabled(true)` and no pick handler, so it renders and
  behaves disabled in the offline/empty state; active playlists behave normally. No paused
  badge. When `playback.last_error` is set, the
  error chip shows "Playback error" with the full text in its tooltip/aria label and opens
  the Log on click or Enter/Space. On the plugin route, when the link is not `Connected`
  (`Plugin link: waiting` / `Plugin link: incompatible` / `Plugin link: error`) a compact
  chip shows with full detail and a single click instruction in its tooltip and click →
  Settings → OBS; its hit height is at least 24 px (`Heights::BUTTON_SM`, 26 px); it stays
  hidden when connected or on the cable route.
- **Toasts**: transient notifications float at the top-right below the titlebar,
  responsive up to 560 px wide, wrapping long text without overflowing at 960 px, dismissed
  by click or the close button. Kinds: Success 3.2 s (check icon, accent), Info 4.5 s
  (music-note icon, purple), Warning 8 s (triangle icon, amber), Error 9.5 s (a **distinct
  error glyph** separate from Warning's triangle, red border/fill) — each kind has its own
  icon, tone and fill; errors use the full message text. Engine notices
  (`Snapshot.recent_notices`, latest 8, oldest→newest, includes `Snapshot.notice`) are shown
  once per `seq` (`unseen_notices`) with the matching kind; the UI queues toasts (bounded,
  higher severity kept over lower) so a burst does not overwrite a visible toast. Demo
  scenes include `demo-toast-error` / `demo-toast-warning`.
- **Keyboard shortcuts**: all app shortcuts are configurable in the File → Keyboard
  shortcuts screen (separate from F1 Help): a working Play/Pause button, one row per
  action with its current binding and a **Change** button that records the next key
  combination (Esc cancels recording), an Enabled switch for the global Play/Pause
  shortcut, **Reset to defaults**, an error banner, and a fixed reference for the
  hardware media keys. Recording rejects Escape (reserved), invalid combinations,
  unmodified global bindings (global requires Ctrl/Alt/Win, or a standalone F-key), and
  conflicts with another enabled action; conflict comparisons canonicalize both sides
  through the single `api::canonical_shortcut_binding` parser, so modifier/key aliases and
  different modifier order (e.g. `control+alt+p` vs `alt+ctrl+p`) are treated as the same
  chord. Enabling the Global Play/Pause switch runs the same
  conflict validation against every other enabled action (empty binding, or a binding
  already used locally, is rejected with the inline error and the setting stays off).
  Changes save immediately via `UpdateSettings`; `ShortcutSettings::normalize` stores valid
  bindings in canonical form and the UI shortcut code delegates parsing/formatting to the
  API helpers. While a text field is focused, configured shortcuts whose binding carries a
  command modifier (Ctrl/Alt/Super) or is a standalone non-text key (`F1`–`F24`,
  `Print Screen`) still fire; plain typing keys (Space, letters, backquote, Delete) stay
  blocked for that field. This guard (`ui/shortcuts.rs::binding_allowed_while_editing`)
  applies to Quit, Settings, Help and Keyboard shortcuts.
  The global Play/Pause shortcut is registered at runtime with
  `AppHandle::register_shortcut`/`unregister_shortcut` (headless runs skip OS hooks);
  registration errors appear on the shortcuts screen and as an error toast. Hardware
  media keys (Play/Pause, Next, Previous) are fixed and not rebindable.

  | Key (default, configurable unless noted) | Action |
  | --- | --- |
  | `Space` (window focused) | Play / pause |
  | `Ctrl+Alt+P` (global, works while hidden to tray) | Play / pause |
  | Media Play/Pause · Next · Previous (fixed) | Play/pause · next · previous |
  | `Ctrl+Left` · `Ctrl+Right` | Previous · next track |
  | `Ctrl+.` | Stop |
  | `~` (unshifted backquote `` ` ``) | Maximize / restore the selected pane |
  | `Ctrl+,` | Settings |
  | `F1` | Help |
  | `F2` | Open this Keyboard shortcuts screen |
  | `Ctrl+Q` | Quit |
  | `Delete` (fixed) | Remove selected Library tracks (after confirmation) or the selected Scene Playlist item |
  | `Esc` (fixed) | Close overlay/dialog/log, leave screen, or clear selection |

  `Esc` hierarchy: close an open menu/dropdown/confirm/log dialog (and the Theme maker when
  it is open on Settings → Appearance) → leave Settings/Help/Shortcuts back to Main → on
  Main clear the Scene Playlist item selection and the Library selection. Leaving
  Appearance with the Theme maker open keeps the draft (only Cancel/Save discard it). `Delete` acts only on Main with no overlay/dialog/Log open, no text editing and
  no shortcut recording; configurable shortcuts keep precedence; the selected pane decides
  when both selections exist.
- **Status bar** (`Heights::STATUS`): OBS status, current scene, audio device + health,
  active jobs, last log line prefixed `Last log:` (or `No log lines yet`) rendered by a
  friendly formatter (`friendly_log_line`): the internal `info` level label is omitted and
  `warn`/`error`/`debug`/`trace` become `Warning: …` / `Error: …` / `Debug: …` (raw lowercase
  level keys are never shown; the Log dialog still renders uppercase level labels), Log
  button (dialog titled "Log" with the last ~200 lines, padded body, full lines wrap), Settings button. While
  connected the OBS status reads `OBS connected · WebSocket {version}` — the obs-websocket
  version from the Hello frame, not the OBS Studio version. On the plugin route the audio
  indicator/text reflects plugin link state for the non-Connected states (e.g. `plugin
  link waiting/incompatible/error`; no idle/no-flow indicator since `stats.streaming` is
  app-state echo); the cable route keeps device health. The
  status button, dialog title and Help all call it the Log.
- **Settings rework (unified compact tabs):** the Settings screen is six compact tabs
  (OBS, Audio, Playback, YouTube, Appearance, About) in a left navigation column
  (`Widths::SETTINGS_NAV`) with a **Help & Guide (F1)** button (`settings-open-help`) at
  the bottom; no per-tab page headings and reduced copy/hints — the Help & Guide (F1)
  holds the detailed explanations. `settings_kit(k)` scales Settings controls on the
  button ladder (standard 38, small/quiet 34, icon 38, quiet rows 36, nav/Back-Continue/
  large 40, primary CTAs 44; dialog buttons 28; the main app keeps `Heights::BUTTON_SM`
  26). All Settings tabs share `ui/settings/common.rs` helpers.
- **Settings → OBS (blended guided tab):** one top guided card blends a numbered
  checklist, an inline step-by-step wizard panel (current step expanded, Back / Continue
  nav buttons, one primary CTA, round step badge/checklist marks, step slug keys
  `obs-wizard-step-<slug>`), large audio-route tiles, and a lean Done summary card showing
  only a badge + title **"You're all set up"** (`obs-done-title`) + an **Edit setup** button
  (the route subtitle `obs-done-summary` and setup result callout were removed from the
  Done card; the wizard Source step still shows the setup/removal result message
  `obs-setup-message`) plus
  quiet **Manage & details** cards. The wizard is Connect → Route → Plugin (plugin route
  only) → Source → Done. **The plugin step is complete when** a healthy current handshake
  has ready files, OR OBS reports the plugin kind loaded (`plugin_kind_available ==
  Some(true)`) and files are ready (Current/NewerCompatible/NoHandshake) with no unhealthy
  handshake — so setup can advance before a playback source creates the pipe handshake;
  outdated/incompatible/error handshakes never count as done. A healthy current handshake
  with no pending action also overrides lagging installer discovery (`Missing`/`NoHandshake`/
  `Outdated`): plugin step done, Done tile pill `Connected` (Ok), Continue unblocked, while
  the Files chip stays `Files: installed` (`plugin_files_chip` behavior preserved);
  unhealthy/outdated/incompatible/error/working/pending states keep their own status.
  **Done derives from live
  presence too:** the source step is complete when `source_presence.source_found` and every
  non-excluded song-bearing scene has the active source present and enabled (with zero
  song-bearing scenes `source_found` alone is enough), OR a successful manual **Set up OBS
  source** message exists; this is snapshot-driven so it persists across
  restart/reconnect (fixture `demo-wizard-live-done`). Manage & details is rendered
  **below the wizard in every state**, skipping only the single card matching the
  currently expanded wizard step (Connect→Connection, Route→Audio route, Plugin→Plugin
  details), so scene exclusions are reachable before Done. Route tiles: **OBS plugin
  (direct)** (default, recommended,
  VB-Cable optional copy; compact Audio route checklist status `OBS plugin (direct) ·
  default`) and **VB-Cable (optional)**; the VB-Cable tile's "needs the plugin" hint is
  conditional (hidden for installed/current/idle plugin states, shown for non-ready plugin
  states); selecting applies immediately via `SetAudioRoute` (optimistic overlay).
  Manage & details cards: Connection (collapsed when connected; header shows
  `127.0.0.1:4455` + Save, Save hidden until the fields are expanded with Edit/Done;
  fields host/port/masked password/source name + Reconnect/Refresh scenes), Audio route,
  Plugin details (health status + install/upgrade/uninstall/restart; below),
  **Automatic source management** switch card (`obs-auto-source-card`, switch-only with
  `obs-auto-source-manage`, error row from `obs.auto_source_error`, paused hint from
  `obs.auto_source_suppressed`), a separate **Scene exclusions** card
  (`obs-scene-exclusions-card`, after the auto card) with title/description/count keys
  `obs-scene-exclusions-title/desc/count`: **collapsed by default** behind a header toggle
  (`obs-scene-exclusions-toggle`, `role=button`, Enter/Space) showing the title + exclusion
  summary count (`AppState.obs_scene_exclusions_open` defaults false;
  `demo-source-exclusions-collapsed`; existing OBS demos expand it explicitly for list
  coverage). Expanded reveals
  the description, offline hint, divider and rows: one row per OBS scene in order then stale
  saved exclusions (`obs-source-scene-*`), scene name, track count / `No songs yet` / `Not in
  OBS` subline (`obs-source-tracks-*`), status badge **Present / Disabled in OBS / No
  songs — skipped / Not present / Excluded / Not in OBS** (`obs-source-status-*`),
  **Include switch** (`role=switch`, `obs-source-exclude-*`: checked/on by default = scene
  included, off = excluded; visible label `Included`/`Excluded`, accessible label
  `Include <scene>`, updated tooltip; persisted `source_excluded_scenes` still stores
  excluded names, empty = none excluded), summary
  `No scenes excluded` / `1 of 4 scenes excluded` / `All N scenes excluded` with stale
  saved exclusions counted separately (e.g. `1 of 4 scenes excluded · 1 not in OBS`;
  stale-only `1 saved exclusion not in OBS` / `2 saved exclusions not in OBS`), and offline
  copy `OBS is offline — showing saved exclusions only.` (`obs-scene-exclusions-offline`)
  vs empty-state copy "Connect to OBS to list scenes." / "No scenes reported by OBS.";
  exclusions are hidden from the Scenes panel, Scene Playlist selection/panel and
  Library "Add to…" playlist menu, play silence, and the app's source is removed from
  them (`src/ui/settings/source_management.rs`; `fix_selected_scene` runs once per poll,
  borrowing the resolved scene without per-poll allocation, and `scene_has_songs` derives
  from `scene_track_count > 0`), and source actions (**Set up OBS
  source** disabled offline, **Remove source from all scenes** with confirmation dialog
  `Confirm::RemoveObsSource` for the current route that also notes automatic placement
  pauses after removal while automatic management is on; result message
  `obs.setup_message` + `setup_ok`; offline note `OBS is offline — reconnect first`). The
  wizard source step also shows the auto-source error inline ("The last automatic source
  change failed — check the error below, then try again.") and the checklist shows
  **Automatic source sync failed**. Plugin details keeps all F-01 behaviour plus periodic
  health detection with a **lean hierarchy**: its primary status row is a context-aware
  status (combining files, OBS plugin-kind detection and the handshake, e.g. `Plugin
  connected (v0.1.0)`, `Loaded in OBS — waiting for a source`, `Installed — connect to OBS to
  check`); essential error/warning detail and callouts/notes stay visible. Secondary content
  sits behind a collapsed-by-default **Show details** / **Hide details** toggle
  (`obs-plugin-details-toggle`, shared `AppState.obs_install_details_open` with wizard Step
  3 `plugin_step`): the shared health chips row (`obs-plugin-files-status`,
  `obs-plugin-kind-status`, `obs-plugin-comm-status`: `Files: …`, `OBS: plugin loaded` /
  `plugin not loaded` / `checking…` / `connect to check`, `Source: connected` / `waiting for
  a source` / older plugin / handshake rejected / connection error), bundled version meta,
  non-error link detail, **Target folders** / **OBS installations** sections, folder picker
  and the **Uninstall** row (`obs-plugin-uninstall-row`); the same chips row and toggle appear
  in wizard Step 3 (`demo-wizard-install-details`). Error/warn link detail stays visible
  outside the toggle. Rendered tiny/redundant labels were removed ("Install details"
  heading, "Uninstall removes the plugin files from OBS.", header bundled meta). Bundled
  version (0.1.0, GPL-2.0-or-later, protocol 1), discovered OBS rows (path, version,
  Regular/Portable, Running pill), selected OBS folder (invalid/rejected: `(not valid)`
  next to the raw path plus **Use automatic discovery** (`obs-plugin-clear-folder`, sends
  `SetObsInstallPath(None)`)), **Choose OBS folder…** (native folder picker,
  `obs-install`, validated with inline error, saved as `obs_install_path`), install
  status/detail callout (missing, no handshake, current, outdated, newer compatible,
  incompatible, restart required, update deferred, needs administrator permission, OBS
  33+ required, error), **Install plugin / Update plugin / Reinstall plugin** (label
  follows install state; `NoHandshake` uses `Reinstall plugin`, not `Install plugin`, and is
  non-primary when not actionable; `obs-plugin-install`, explicit trigger only), **Uninstall
  plugin** (`obs-plugin-uninstall`, opens confirmation `Uninstall plugin?` / **Uninstall
  plugin**; enabled for a present target even with an empty OBS list), **Restart OBS now**
  (`obs-plugin-restart-obs`, hidden while `Working` including `Working`+pending; enabled
  for a pending action even offline, blocked while `Working` or while OBS is connected
  and streaming/recording), and a pending-action line. Invalid-folder remediation (Choose
  OBS folder… / Use automatic discovery) is inline within the first viewport at both
  sizes. The install card shows `Bundled plugin v0.1.0` metadata within the details toggle,
  reduces repeated pending/restart
  detail, keeps the password field accessible name verified via the labelled outer
  `obs-password` wrapper plus descendant `password-input` role (Rune redacts secure node
  internals in headless trees), and reuses `crate::plugin::PROTOCOL_VERSION` and
  `crate::plugin::compare_spoken_version` (no local duplicate SemVer/protocol parser).
  Protocol mismatch reads `Plugin protocol {p} is incompatible — update Obs Music
  Manager.` (or `Plugin protocol unknown is incompatible — update Obs Music Manager.`),
  while an unrecognised/empty protocol-1 version reads `Plugin reports an unrecognised
  version — reinstall or update the plugin.` Incompatible guidance is `Update the app, or
  uninstall and reinstall the plugin` (helper/tooltip aligned). NoHandshake suppresses the
  inline note (link/detail already guide to Set up OBS source). Set up OBS source leaves OBS audio
  tracks at OBS defaults; Remove source resolves the current route's source via §7 (plugin:
  exact derived name else first plugin-kind input; cable: exact name). Demo fixtures include
  the wizard/route/source/management scenes:
  `demo-settings`, `demo-settings-obs`, `demo-settings-obs-expanded`, `demo-settings-cable`,
  `demo-wizard-connect`, `demo-wizard-route`, `demo-wizard-route-cable`,
  `demo-wizard-install`, `demo-wizard-source`, `demo-wizard-cable-source`,
  `demo-wizard-done`, `demo-wizard-cable-done`, `demo-wizard-live-done`,
  `demo-wizard-edit`, `demo-wizard-done-details`, `demo-wizard-connect-error`,
  `demo-wizard-source-offline`, `demo-wizard-install-details`, `demo-settings-source-management`,
  `demo-settings-source-management-offline`, `demo-source-no-scenes`,
  `demo-source-stale-exclusion`, `demo-source-exclusions-collapsed`, `demo-source-paused`,
  `demo-auto-source-error`,
  `demo-wizard-auto-source-error`, `demo-excluded-main`, `demo-plugin-loaded-waiting`,
  `demo-confirm-remove-obs-source`, `demo-confirm-remove-obs-source-cable`, plus the
  plugin/OBS scenes `demo-settings-audio-plugin`, `demo-setup-message`, `demo-setup-failed`,
  `demo-plugin-route-offline`, `demo-plugin-route-missing`, `demo-plugin-connected`,
  `demo-plugin-upgrade`, `demo-plugin-elevation`, `demo-plugin-deferred`,
  `demo-plugin-error`, `demo-plugin-rejected`, `demo-plugin-incompatible`,
  `demo-plugin-working`, `demo-plugin-outdated`, `demo-plugin-nohandshake`,
  `demo-plugin-unsupported`, `demo-plugin-selected-folder`,
  `demo-confirm-uninstall-plugin`. Theme-maker/theme demos: `demo-settings-appearance`,
  `demo-custom-theme`, `demo-theme-maker`, `demo-theme-maker-edit`,
  `demo-theme-maker-error`; plus built-in theme card demos. UI smoke is currently **72
  scenes / 144 runs** (1280×800 and 960×600; all pass; list in `scripts/ui-smoke.ps1`,
  latest verified run in `plan.md`). `demo-audio-tracks-empty` was removed with the audio
  tracks feature.
- **Settings tabs:** six compact tabs in the left nav (OBS, Audio, Playback, YouTube,
  Appearance, About) with no per-tab page headings (copy is trimmed across Settings
  Playback/Audio/YouTube/About/Appearance, theme maker tooltips, Scenes/Library/Scene
  Playlist empty states and transport/log tooltips; keys preserved):
  OBS (the unified guided tab above: checklist + wizard + route tiles, lean Done summary,
  Manage & details cards for Connection, Audio route, Plugin details, Automatic source
  management, collapsed Scene exclusions with Include switches and source actions; no
  audio-track controls),
  Audio (master volume; output device picker loaded lazily when the Audio tab opens or
  **Refresh devices** is pressed, via the worker `audio::list_output_devices()` + Windows
  default — the picker's selected output device includes Windows default; changing it is an
  explicit persisted choice (`output_device_selected`, schema v6) so choosing Windows default
  survives restarts, while fresh settings still auto-select CABLE Input when present; the
  output device picker is **disabled on the OBS plugin route** (`route == ObsPlugin`) with a
  VB-Cable-only note `audio-route-note`, since main playback bypasses it there; a
  **Library preview** card with a preview output device picker
  (`settings-preview-device`; System default + output devices, persisted as `preview_device` /
  `preview_device_name`; changing it stops an active preview) and a preview volume slider
  (`settings-preview-volume-slider`, 0–100%, default 50%, live via `SetPreviewVolume` and
  persisted as `preview_volume`); previews never use the OBS cable/plugin),
  Playback (default on-enter as interactive radio
  rows — click or Enter/Space; arrow keys move between choices; Cut/Crossfade + shared
  duration slider 0–2000 ms, default 500 ms; **Play / Pause** crossfade switch and **Track
  changes** crossfade switch, both default on; 0 ms disables fades / scene switches cut
  immediately), YouTube (yt-dlp path field, **Install yt-dlp** / **Reinstall yt-dlp**
  button + progress/result),
  Appearance (`Widths::THEME_CARD` 160; the **11 built-ins** render in a balanced 4-column
  swatch-card grid — 4+4+3 rows, no orphan at 960/1280 px; each card shows a single display
  title — no id subtitle — and cards are equal height with a fixed `Heights::BUTTON_SM`
  title row; selected theme check; **Create theme** primary button `theme-create` opens the
  Theme maker, and custom themes appear as compact **Custom themes** rows below the grid
  (they are not duplicated as cards) with **Use** when not active (the active custom row
  shows only an **Active** pill), an **Edit** button (`theme-edit-<id>`) and a separate
  delete control outside any card row — clicking delete opens a confirmation dialog
  (`Delete theme?` / **Delete theme**) whose confirm sends `DeleteCustomTheme` for
  `config/themes/{id}.json`; also **Import theme…** JSON file dialog, **Create JSON
  template** (creates `config/themes/custom-theme.json` if absent), **Reload** (picks up
  hand edits).
  **Theme maker** (`src/ui/theme_editor.rs`, inline `theme-editor` card titled "Theme
  maker" for new / "Edit theme" while editing): **Save theme** and **Cancel** live in the
  editor header (visible without scrolling at 960×600); **Reset colours** sits in the
  footer; Theme name (required on save), **Start from** any built-in or custom palette,
  Dark/Light segmented control, 16 `#RRGGBB` colour inputs grouped with live swatches
  plus a live preview mockup and non-blocking **Text contrast** hints
  (`theme-editor-contrast`; invalid tokens fall back in the preview; hints never block
  saving). Colour rows show the technical token text only where it differs from the
  friendly label (`panel_deep`, `card_hover`, `border_soft`, `accent_soft`) and keep
  `label (token)` in every row tooltip. The draft **survives navigation** (switching tabs
  or screens and coming back); **Esc closes the editor only on Settings → Appearance**
  (a second Esc goes back; other screens keep the draft); Cancel discards it. Validation
  happens only on Save: non-empty name + 16 valid hex; new theme id = slug from the name,
  unique against built-ins/custom ids (`-2`, `-3`, …); editing keeps the id. The editor is
  **draft-only**: no command or disk write happens per keystroke; only Save sends one
  `SaveCustomTheme`, and the editor **stays open with a pending state** (buttons disabled,
  repeated presses ignored) until the snapshot confirms the saved theme is stored and
  selected; an engine error keeps the draft open with the message inline; an 8 s timeout
  clears pending and keeps the draft with an inline error (retry keeps the generated id).
  Saves write once, reload and select the theme; identical saves are skipped; saving the
  already-selected theme does not rewrite `settings.json`. Saved theme toasts:
  `Saved custom theme "…"` Success / `Could not save theme: …` Error. Library view
  List/Box, Playlist view List/Box; a single **Item scale** segmented control
  (`settings-item-scale`, label "Item scale", choices **Small / Mid / Large**, default Mid;
  factors 0.85 / 1.0 / 1.25) that scales item rows/cards/covers/titles/tags/metadata in
  both panels together, applying immediately and persisting to `settings.item_scale`;
  tray/start toggles),
  About (version, repo, one credits card with grouped sections; credits include the
  bundled GPL-2.0-or-later plugin as **Bundled OBS plugin** / "Obs Music Manager OBS
  plugin", separate from the MIT app). Changes apply via
  `UpdateSettings`/`SetVolume`/`SetPreviewVolume` (and theme commands / `InstallYtdlp` for the
  download). **Draft sync:** the OBS host/port/password/source drafts and the YouTube
  yt-dlp path draft sync from saved settings through a per-app saved-value baseline
  (`DraftBaseline`/`sync_draft_texts`): the first sync populates every field; later
  periodic snapshots update only an unfocused draft whose saved setting actually changed,
  and focused drafts are never overwritten (the baseline still advances), so multi-field
  edits in progress are not wiped by playback/retry snapshots.
  **Optimistic settings overlay:** while a settings change is in flight the UI reads
  `AppState::settings()`, which returns `pending_settings: Option<PendingSettings { settings, at }>`
  when present, else the snapshot settings. `AppState::update_settings(f)` composes `f` on
  top of the current optimistic settings, normalizes, mirrors the engine rule that changing
  `output_device` sets `output_device_selected = true`, stores the pending overlay and sends
  `UpdateSettings`; `set_volume`/`set_preview_volume` update the overlay alongside
  `SetVolume`/`SetPreviewVolume`, and theme choice, OBS save, yt-dlp path apply and shortcut
  save/toggle compose through it. UI reads (Settings tabs, transport volume, shortcuts, Help
  shortcuts, the minimize-to-tray close decision, library/playlist view and item scale) use
  optimistic settings. The overlay clears when a snapshot matches it or after 1 s;
  `load_demo` clears it. Rapid edits within one 200 ms poll window therefore compose instead
  of overwriting each other.
- **Lifecycle & shutdown**: `AppState::flush_and_shutdown` saves the dock layout and calls
  `CoreHandle::shutdown(2 s)` (`Command::Shutdown { ack }`) on every real quit path — File
  → Exit, Ctrl+Q/quit shortcut, window close when not hiding to tray, tray Exit, and
  `on_quit` — after which the engine has flushed pending debounced saves, stopped/cancelled
  voices and preview, and sent audio/OBS shutdown. Minimize/hide to tray only saves layout
  and keeps the core and playback running. Dock layout is written synchronously and
  atomically (sibling temp + rename); Reset docks removes `config/dock_layout.json`
  synchronously.
- **Credits / licenses (About)**: **one** credits card with grouped sections inside it —
  User interface, Audio, Networking & data, External tools (not bundled) — each component
  with a license pill; the credits include the **Bundled OBS plugin** ("Obs Music Manager
  OBS plugin", GPL-2.0-or-later) as a separate component; the license sentence states that
  license identifiers and dependency notices are listed in `THIRD_PARTY_NOTICES.md` and full
  license texts live in each package's repository (the file is a summary table, not bundled
  license texts) and stays in sync with `Cargo.lock`. (The app version/repo card sits above
  the credits card.)
- **Help/Guide**: OBS WebSocket setup with **truthful intro wording** — the app changes
  OBS automatically only for source management when **Automatic source management** is on
  (adding the active route's source to non-excluded scenes whose playlist has music,
  keeping an existing placed source when a playlist later becomes empty, swapping sources
  on an audio-route change, and removing the active source from excluded scenes). It also
  changes OBS when the user clicks **Set up OBS source**, **Remove source from all
  scenes** (after confirmation), the plugin **Install / Update / Reinstall** button,
  confirms **Uninstall plugin**, or clicks **Restart OBS now**; automatic management never
  installs the plugin, and the app never changes OBS audio tracks. Sections cover audio
  routing: OBS plugin (direct), the default, and VB-Cable; automatic source management (on
  by default, placement/cleanup, target scenes need songs, excluded scenes never
  auto-managed/cleaned/auto-started, hidden from the Scenes/Scene Playlist panels and
  Library playlist menu, silent during playback (exclusions live in the `Scene exclusions`
  card under Manage & details — collapsed by default behind its header toggle; each row's
  **Include** switch is on by default and off = excluded), and the app's source is removed from them;
  live status **Present / Disabled in OBS / Not present / No songs - skipped / Excluded**
  plus **Not in OBS** for stale saved exclusions that can still be un-included, manual
  actions still work, a manual removal pauses automatic placement until **Set up OBS
  source** / route switch / toggling automatic management, auto-sync failures show in the
  card and wizard source step), OBS source presence monitoring (1.5 s checks while
  connected update per-scene presence status; a disabled item is never re-enabled;
  top-level scene items only), **Remove source from all scenes** (resolved
  source per route — plugin exact derived name else existing plugin source, cable exact
  name — names the actual resolved input, top-level items only, inputs/other route
  untouched, pauses automatic placement while auto management is on), **OBS plugin (direct
  audio)** (manual-only
  install/update/reinstall, secondary health/file/folder details behind the collapsed
  `Show details` toggle, periodic detect-and-guide health checks of files/OBS
  loaded/source communication that never install or restart anything, UAC prompt,
  running-OBS restart/defer behavior, install locations, portable **Choose OBS folder…**,
  invalid-folder `(not valid)` / **Use automatic discovery**, version handshake, manual
  copy fallback, Uninstall, route/source setup, when to use VB-Cable), adding
  music (files + folders + drag/drop + YouTube/yt-dlp, auto-install, durations/seek),
  one playlist per scene & scene/pause/track crossfades, groups/multi-select, selection
  clearing, Library preview (device/volume behavior and stopping), unavailable-file
  warnings, views/covers/item scaling, 11 built-in + custom themes, the Theme maker
  (draft-only, Create theme / Edit, Save theme/Cancel in header, Reset colours, draft
  survives tab/screen switches, Esc closes it only on Appearance, pending save inline
  error, Text contrast hints), docks & pane fullscreen, configurable keyboard shortcuts,
  keyboard controls (including `Delete` for the selected Library tracks after
  confirmation or the selected Scene Playlist item; Esc closes the Theme maker first only
  in Settings → Appearance), toasts and the Log. Help copy matches the UI: cover
  placeholder then deterministic showcase gradient when no real art exists (not
  disk-cached), Shuffle/Ordered and Play/Pause in the transport bar with the Play/Pause
  icon showing paused state and no separate paused toggle/badge, and the **Install
  yt-dlp** / **Reinstall yt-dlp** button labels.
- **Tray**: colored app icon (32 px; the window/taskbar uses the same artwork), menu Show/Hide,
  Play/Pause, Exit; close-to-tray when `minimize_to_tray`.
- **Covers**: lazy cover art for tracks in the Library and Scene Playlist panels in both
  List (small square) and Box (large square) views; a temporary placeholder shows while
  loading, and when no real art exists the deterministic showcase gradient fallback is
  shown (8 styles keyed by track source identity + title, stable across restarts/eviction,
  never written to `config/covers/`; real art is preferred and cached). The UI requests covers with `Command::RequestCover(track_id)` and renders
  `Snapshot.covers`; it never reads or decodes image files itself. Row/card widgets report
  viewport visibility through `.on_visible` and clear it with `.on_unmount` into
  per-panel `AppState.cover_visible` (`CoverVisibility { library, playlist }`; a track shown
  in both panels stays wanted until both release it); stale ids are pruned when the library
  or selected playlist changes. Desired covers are the visible selected-playlist ids
  (intersected with the current playlist's items) followed by visible library ids in
  display order (capped at 64); the UI keeps an LRU of requested and pixel entries and
  evicts off-screen covers (re-requesting on scroll/filter), and the core re-emits cached
  covers on `RequestCover` after UI eviction. Cached covers persist across restarts under
  `config/covers/` and are cleaned up when the last library track sharing a source's cache
  prefix is removed (§3, §4).
- Headless verification is mandatory for UI work: `--snap` PNGs + `--tree` checks from
  debug builds; never claim a UI feature works without a snapshot/manual check.

## 9. Post-MVP

See `docs/BACKLOG.md`: F-01 native OBS source plugin (landed 2026-12-23; **default audio
route on fresh installs since 2026-12-26**, with VB-Cable optional and pre-v7 settings
migrating to VB-Cable), F-24 per-track + per-scene volume
(spec in `docs/BACKLOG.md` §4; current schema is now v9, so its bump will be v10),
F-12/F-13 Streamer.bot integration + local control HTTP
API, and the rest. Delivered from the backlog into the MVP: F-03 configurable keyboard
shortcuts (all app bindings in File → Keyboard shortcuts; runtime-registered global
Play/Pause; hardware media keys remain fixed), F-14 built-in + custom palette themes
(`config/themes/{id}.json`), and F-02 scene-switch transition plus pause/track crossfades
(remaining: gapless/pre-open track chaining). Review round 4 also delivered universal
item-scale presets (Small / Mid / Large, default Mid, shared by Library and Scene Playlist;
new F-25), storage schema bumped to v4, async local import scanning and duration backfill (lofty tags plus
Symphonia container probe fallback, including MKV) with seekable local tracks, generic
engine notices/toasts (duplicate-only imports report Info with pluralized counts), Windows
GUI-subsystem release builds, WCAG AA palette contrast, keyboard activation/focus across
custom controls, canonical shortcut binding parsing/alias comparison, Library List
playing highlights with shared track surfaces, fixed-height Box cards, and viewport-driven
per-panel cover LRU loading (`CoverVisibility` + `on_unmount`). Review round 5 (after the
blind Critic review) delivered: hidden-idle memory via `EmptyWorkingSet` trim + lazy
Settings → Audio device enumeration (measured ~3.5 MB hidden, ~15 MB window idle,
~17.5–17.9 MB streaming), obs-websocket version wording, live-playlist-only playing
highlight, YouTube duplicate/outcome notices + clear AAC/MP4-only failure + resolve
timeout, `SetupSource` disabled-item re-enable, theme deletion moved outside equal-height
cards with a confirmation dialog, Box/list Alt+↑/↓ keyboard reorder, all-surface WCAG AA
palette/light-ink contrast, track-id-reuse cover invalidation, voice-token audio-event
race protection, bounded `recent_notices` history + queued toasts + distinct Error icon,
Condvar-based first-snapshot wait, top-level symlink-folder skip reporting, pluralized
playlist notices, and docs/screenshot refresh. A subsequent feature update delivered:
Library preview playback (independent lazily spawned preview mixer/source; commands
`PreviewTrack` / `StopPreview` / `SetPreviewVolume`; `Snapshot.preview` / `PreviewView`;
Settings → Audio Library preview device + volume card), preview fields added in schema v5,
deterministic showcase fallback covers when no real art exists (8 shared styles, not
disk-cached), unavailable-local-file / playback-failure / all-failed warning and error
notices, and removal of the Docks → Guide item (Help & Guide remains File → Help / F1).
The UI fix round added the fixed `Delete` key on the main screen (Library selection →
`Confirm::RemoveTracks`; selected Scene Playlist item → removed from that playlist only;
selected-pane precedence, ignored off Main/overlays/editing) and standardized Box cards
(`COVER_GRID` 112 so the cover fills the content box with equal 6 px padding on all sides;
outer card radius `Radius::XL`, inner cover `Radius::MD`; Mid 124×188, Large 155×235).
The latest Critic-fix round delivered: preserved multi-field Settings drafts across
snapshots (`DraftBaseline` saved-value sync; only an unfocused draft whose saved field
changed is updated), deterministic exit/flush (`CoreHandle::shutdown`/`Command::Shutdown`
handshake flushing pending saves and stopping voices/preview/workers; UI
`flush_and_shutdown` on every real quit path), synchronous atomic dock-layout writes and
synchronous Reset docks, clearing stale OBS scenes/current scene (and false LIVE badge) on
disconnect while playback continues, explicit persisted output-device selection
(`settings.output_device_selected`, schema v6 — choosing Windows default survives restarts
instead of reverting to CABLE; fresh defaults still auto-select CABLE), track-scoped
`ScrubOverride` seek display cleared on stop/failure/track change/target reach, padded Log
body, coherent `demo-settings-audio` fixture (CABLE Input selected with matching name), and
source cancellation tokens (`spawn_stream_with_cancel`; cancellable yt-dlp pipe reads via
`PeekNamedPipe`, `--socket-timeout 20`, child reaped and stderr drain joined on drop,
bounded sends poll cancellation) so stopped/replaced voices release quietly with no failure
toast. F-01 **Phase 0 proof** (2026-12-22): the separate GPL-2.0-or-later C++17 OBS source plugin
in `plugin/` loads in portable OBS 33.0.3, registers `obs_music_manager_source`
("Obs Music Manager (Direct)"), completes the protocol v1 named-pipe handshake
(`plugin 0.1.0, protocol 1, OBS 33.0.3`) and delivers a 440 Hz tone that OBS records with no
WASAPI/cable path (OBS recording mean −15.1 dB / max −11.4 dB over 6 s; plugin-internal
handshake→first-output latency 26 ms). The plugin is split into pure C++17 helpers
(`protocol.h`, `ring.h`, `playout.h`) with host tests (`plugin-tests.exe`, 1175 checks) and
a host named-pipe integration test (`plugin-pipe-tests.exe`, 4 scenarios: valid
handshake/credit/PONG exits 0; missing PONG, wrong nonce and plugin ERROR exit non-zero;
private `OMM_PIPE_NAME` pipe, no OBS); CTest runs 2 tests (`plugin_tests`,
`plugin_pipe_tests`). The handshake is app-first (the app/server creates the pipe and sends
its app `HELLO` first; the plugin client rejects any first frame that is not `HELLO`,
validates the app `HELLO`, then sends its own `HELLO`, `CREDIT(8)`, periodic `STATUS` and
answers `PING` with `PONG`); playout uses a resynchronizable 100 Hz clock and a
high-resolution waitable timer (coarse fallback only), pipe lifetime cancels pending
overlapped I/O (`CancelIoEx`) and joins threads before closing the handle, and
`plugin-tone.exe` validates plugin HELLO/CREDIT/STATUS/PONG/ERROR concurrently with
CREDIT-based flow control for runs up to 300 s, requiring at least one matching `PONG`
(750 ms wait at the end) and exiting non-zero on a missing/mismatched `PONG`, plugin
`ERROR`, credit/timeout, write or reader failure. CI has a separate `plugin` job (OBS
33.0.3 headers + stub `obs.lib`; builds DLL, tone client, host tests and pipe integration
test; runs CTest's 2 tests). **Phases 1–4 landed 2026-12-23:** app-side named-pipe server
and `PluginSink` route (v7 added `audio_route`/`obs_install_path` with `cable` the default
then; schema v8 switched the default to `obs_plugin` on 2026-12-26 while pre-v7 files
still migrate to `cable`), route switching restarts at the saved position, OBS
plugin source setup (`"<source name> (Direct)"`, enabled in every scene, monitoring NONE),
manual installer worker `omm-plugin-install` + UAC helper `--plugin-helper` (staging under
`config/plugin-staging/0.1.0/`, backups under `config/plugin-backup/`, spoken HELLO version
0.1.0/protocol 1 as truth, no hashes), Settings → OBS route/link/install UI and Help, and
release packaging of both the app zip with `plugin\` payload and a standalone plugin zip
(see §7.1, §8, §10).

The second Critic-fix round delivered: fade-safe source cancellation (outgoing sources keep
decoding for the whole fade via deferred cancellation with a 50 ms guard, flushed
immediately on instant changes/stop/seek/device change/error/shutdown; preview stays
immediate), preview audio session tagging (`PreviewAudio { session, event }` ignores stale
events from an older preview mixer), early startup settings publication
(`CoreHandle::startup_settings`, 400 ms bounded; core still resolves output/capture devices
at startup while only the Settings → Audio picker list stays lazy), an optimistic UI
settings overlay (1 s timeout; rapid edits compose and mirror `output_device_selected`),
function keys and command-modifier chords firing while a text field is focused
(`binding_allowed_while_editing`; plain typing keys stay blocked), a friendly status ticker
(`info` omitted, `Warning:`/`Error:`/`Debug:` prefixes, Log dialog still uppercase), a
disabled non-interactive Shuffle/Ordered mode segment when no playlist is active, corrected
Help copy (cover placeholder/showcase wording, Shuffle/Ordered + Play/Pause in the transport
bar with the icon showing paused state and no separate paused toggle/badge, Install
yt-dlp/Reinstall yt-dlp labels), the `Widths::GROUP_INDENT` token, expanded UI smoke
coverage (17 scenes × 2 sizes = 34/34 runs), and F-01 Phase 0 hardening (app-first handshake
obliging the app to send its HELLO first, `plugin-tone` requiring a matching PONG and
accepting `OMM_PIPE_NAME`, and the 4-scenario pipe integration test alongside the
1175-check host tests in CTest's 2 tests).
**Unified settings / automatic source / theme pass (2026-12-26; audio tracks and two-way track sync were later removed in schema v9 — see the 2026-12-29 pass below):** fresh installs default
to the OBS plugin (direct) audio route (`AudioRoute::ObsPlugin`; pre-v7 settings without
`audio_route` migrate to Cable, explicit v7+ values stay; preview/tone mixers stay on the
Cable path; `Snapshot::demo()` pinned to Cable), storage schema bumped to **v8** with
`auto_manage_obs_source` (default true), `source_excluded_scenes` (default empty) and
`obs_source_audio_tracks` (default `[1]`, 1–6 sorted/deduped, empty allowed), manual
`Command::RemoveObsSource` / `ObsCommand::RemoveSource` / `ObsEvent::SourceRemoved { ok,
changed, message }` (exact-name top-level scene-item removal per route; success Success,
no-op Info, failure Warning), automatic source management (`SyncAutoSources` /
`AutoSourcesSynced` with generation guards, pending exact cleanup sources incl. route
swaps and source renames, start-playing rule when auto-added to the live scene while
stopped and not after a manual Stop, excluded scenes untouched, runtime
`auto_source_error` with deduped Warning + `auto_source_suppressed` pause after manual
removal) and two-way sync (`WatchSource` / `SourceObserved` 1.5 s input/track poll, scene
presence scan first/changed/every 4th poll, 2 s poll budget, pending/confirmed track
lifecycle with one retry and revert-to-observed, `ApplySourceAudioTracks` /
`SourceTracksApplied { ok, route, audio_tracks, source_found, message }`, runtime
`ObsSourcePresence`, lenient tracks deserializer, top-level-only limitation; `SetupSource
{ route, audio_tracks }` applies tracks), compact six-tab Settings rework with the
blended OBS checklist/wizard/route tiles/Done summary (live-presence Done)/Manage &
details cards (reachable below the wizard before Done, skipping only the matching
expanded-step card) and the button ladder (`settings_kit`; settings 38, small 34, icon
38, rows 36, nav/wizard 40, primary CTAs 44, dialog 28; main `BUTTON_SM` 26), **11
built-in palettes** (adding Ember, Mosslight, Foundry dark + Nordic Frost, Oatgrass,
Lavender Haze light; 4-column card grid `THEME_CARD` 160), the in-app draft-only **Theme
maker** (`Create theme` / `Edit`; header Save/Cancel, footer Reset colours, distinct
token text only where different, draft survives navigation, Esc only on Appearance,
pending save confirmation with engine error / 8 s timeout inline, `Command::SaveCustomTheme
{ id, palette }` → `storage::save_custom_theme`; identical saves skipped, saving the
selected theme does not rewrite settings), and the 14-theme importable `themes/` pack
(9 dark + 5 light, 14/14 validated, 1573 checks, `themes/README.md` +
`themes/preview.html`; `themes/README.md` custom-theme steps fixed).
**Bugfix + speedup pass (33a5f60; state at that time):** `cargo test --lib` **791
passed, 5 ignored**; `tests/mvp_flow.rs` **1 passed, 1 ignored**; doc tests 0; UI smoke
**69 scenes / 138 runs** (1280×800 + 960×600, all pass); `cargo fmt --check` and `cargo
clippy --all-targets -- -D warnings` clean. Final post-fix release-build measurements are
recorded in §1.1; the idle-repaint fix skips snapshot allocate/publish for stats-only
plugin-link updates, stale preview/source chatter, unchanged Activity and no-op/
wrong-route observations. No per-poll disk writes/settings dirtying on no-op
observations; auto polling only while connected; Theme maker drafts write nothing.

**Audio tracks removed / periodic plugin health / exclusions pass (2026-12-29):** schema
**v9** removed `Settings.obs_source_audio_tracks` and the entire OBS audio-track feature
(no audio-track controls/keys, no `SetInputAudioTracks`/`GetInputAudioTracks` calls, no
two-way track sync; the source keeps OBS's default tracks); v8 and older settings still
load (unknown `obs_source_audio_tracks` ignored/dropped on next save), future v10 files are
quarantined. Plugin health detection became periodic and detect-and-guide only (installer
worker `HEALTH_POLL_MS = 2000` cheap OBS-process check when closed, view rebuild only when
OBS is open and changed; OBS worker `GetInputKindList` probe every 2 s while connected →
`PluginKindObserved`; `ObsState.plugin_kind_available: Option<bool>` runtime-only; manual
install/update/uninstall/restart + UAC unchanged, no writes from detection). Settings → OBS
now has coherent health summary + chips (files / OBS loaded / source communication),
status `Loaded in OBS — waiting for a source`, setup-progress plugin step completes from a
healthy handshake with ready files OR OBS reporting the loaded plugin kind with ready
files, and a reworked plugin details card; the Automatic source management switch and
Scene exclusions moved into two separate cards (card rows with status badges and
switch-style Include/Exclude). Excluded scenes are now hidden from the Scenes panel,
Scene Playlist and Library "Add to…" menu, play silent when OBS switches to them, and the
active source is removed from them via `SyncAutoSources.excluded_scenes` (including a
cleanup-only sync when automatic management is off and exclusions exist). Automatic
placement keeps an existing placed source when a playlist later becomes empty.
**Blind-review fixes in the same 2026-12-29 pass:** excluded live scene
`live_playlist_id()` is `None` so transport commands/media keys/tray/shortcuts no-op
(`Stop` leaves `playback.scene` unset); plugin-route auto-sync waits for the first
`PluginKindObserved` or Connected plugin handshake (kind pinned out of the signature while
Connected) so initial connect sends one sync; successful sync optimistically marks all sent
`target_scenes` present (auto-start still only genuinely `added_scenes`; poll-reported
missing scenes resend); cleanup and excluded-scene cleanup failures set `cleanup_failed`,
clear the signature, dedupe repeated identical warn logs, keep the deduped warning/error,
and arm an automatic retry after ~3 s (`AUTO_SYNC_CLEANUP_RETRY`, cleared on success,
route/name change, disconnect, suppression or invalidation); repeated identical
`Disconnected` retries no longer send installer context/`Scan` (only `was_connected ||
reason_changed`); the installer health tick keeps doing read-only checks while a pending
action is blocked on `NeedsElevation` and `rescan()` updates `obs_running_last`; a healthy
current handshake with no pending action overrides lagging installer discovery
(`Missing`/`NoHandshake`/`Outdated`) for the plugin step, Done tile `Connected` (Ok) and
Continue while the Files chip stays `Files: installed`; `NoHandshake` button label is
`Reinstall plugin` (non-primary when not actionable) and incompatible guidance is `Update
the app, or uninstall and reinstall the plugin`; exclusions summary counts stale saved
exclusions separately (`1 of 4 scenes excluded · 1 not in OBS`; stale-only `1 saved
exclusion not in OBS` / `2 saved exclusions not in OBS`), Library Add-to… placeholder is
`No visible scene playlists` when playlists exist but all are excluded; `fix_selected_scene`
runs once per poll (borrowing, no per-poll allocation), `scene_has_songs` derives from
`scene_track_count > 0`, and Help says exclusions live in the `Scene exclusions` card under
Manage & details. Gates: `cargo test --lib` **812 passed / 5 ignored**, `tests/mvp_flow.rs`
**1 passed / 1 ignored**, doc tests 0, UI smoke **70 scenes / 140 runs** pass, fmt/clippy
clean; release idle not yet re-measured on this build (earlier measurements above are
labeled previous build).

**Unified source resolution / lean OBS UI / Include exclusions pass (2026-12-29, final):**
plugin-route source resolution is unified across `SetupSource`, `RemoveSource`,
`SyncAutoSources` and `WatchSource`/presence — exact derived
`obs_source_name(base, ObsPlugin)` wins when present (a wrong-kind input with that exact name
is still a collision/failure), else the alphabetically first existing
`obs_music_manager_source` plugin-kind input is reused (legacy/custom names like `Obs Music
Manager (Direct)` work consistently); cable route remains exact-name only; remove messages
name the actual resolved input; pending exact `CleanupSource { route, name }` entries have no
plugin fallback and never touch the active resolved source. After an `ok` manual
`RemoveSource` the worker drains queued commands into deferred and skips/drops queued
`SyncAutoSources` (emitting one `AutoSourcesSynced { ok: true, changed: false, skipped... }`
per dropped sync); the engine's `Command::RemoveObsSource` handler calls
`invalidate_sync_requests()` immediately; `WatchSource` caches the resolved input name and
forces a fresh presence scan if it changes. OBS UI lean hierarchy: wizard Step 3 and Plugin
details put secondary content (health chips, bundled version meta, non-error link detail,
target folders, OBS installations, folder picker, Uninstall action) behind a
collapsed-by-default `Show details`/`Hide details` toggle (`obs-plugin-details-toggle`,
shared `AppState.obs_install_details_open`); primary status, essential error/warning detail
and callouts/notes, and primary action stay visible; tiny redundant labels removed. Done
summary card shows only badge + `You're all set up` (`obs-done-title`) + `Edit setup`; route
subtitle (`obs-done-summary`) and setup callout removed from the Done card (wizard Source
step still shows `obs-setup-message`). Scene exclusions switches are **Include switches**
(checked/on by default = scene included, off = excluded; visible `Included`/`Excluded`,
accessible label `Include <scene>`); persisted `source_excluded_scenes` still stores
excluded names (empty = none excluded); the card is collapsed by default behind a header
toggle (`obs-scene-exclusions-toggle`, `role=button`, Enter/Space) with title + summary
count (`AppState.obs_scene_exclusions_open` false; `demo-source-exclusions-collapsed`;
existing OBS demos expand it explicitly); Help updated. General copy trimmed across Settings,
theme maker tooltips, Scenes/Library/Scene Playlist empty states and transport/log tooltips
(keys preserved). New tests cover legacy plugin-name remove/watch/auto-sync, exact-name
precedence, wrong-kind derived collision sync, queued sync races around removal and engine
invalidation. Gates: `cargo test --lib` **822 passed, 0 failed, 5 ignored**,
`tests/mvp_flow.rs` **1 passed, 1 ignored**, doc tests 0, UI smoke **72 scenes / 144 runs**
(1280×800 + 960×600) all pass, fmt/clippy clean; release idle not yet re-measured on this
build (earlier baseline labeled previous build).

Feature work follows the playbook in that file.

## 10. Settled decisions (do not re-litigate)

| Decision | Detail |
| --- | --- |
| Audio transport | Two explicit routes (`settings.audio_route`, introduced in schema v7; OBS plugin default since schema v8 / 2026-12-26): **OBS plugin (direct) default** (`obs_plugin`, fresh installs: `PluginSink` → named pipe `\\.\pipe\obs-music-manager-audio-v1` → separate GPL-2.0-or-later OBS source plugin in `plugin/`, source id `obs_music_manager_source`, display `Obs Music Manager (Direct)`, version 0.1.0, protocol 1, 48 kHz stereo f32 PCM, `AUDIO` payload 3860 B) and **VB-Cable optional** (`cable`: WASAPI `CABLE Input` → OBS Audio Input Capture `Scene Music` on `CABLE Output`). Fresh installs default to `ObsPlugin`; pre-v7 settings files without `audio_route` migrate to `Cable` (those users were on VB-Cable); explicit v7+ values stay (unknown/missing falls back to `ObsPlugin`). The main mixer starts on the saved route via `audio::spawn_with_link(link, initial_route)`; preview/tone (`audio::spawn()`) stay on the Cable mixer path; `Snapshot::demo()` is pinned to Cable. No silent fallback between routes or to speakers. Route switch restarts the active voice at its crossfade-safe position on the new sink, preserving playlist state/paused; pausing during an in-flight crossfade replaces the pending transition with a fresh paused voice at the incoming track's base offset (frames reset) so pause/unpause position is correct even with pause fade off; link loss never stops playback/errors/auto-switches. Plugin server construction/thread-spawn failure degrades to an Error view + safe no-op handle; rejected-handshake states reset to Listening only after a quiet period with no rejected handshake (default 1.5 s `ServerConfig::reject_quiet_period`) so a retrying-every-1s plugin keeps Incompatible/Error visible without flicker/log spam (valid handshake overrides). SetupResult goes through engine notices (Success ok / Warning failure) plus obs.setup_message/log; obs.setup_message is cleared on route change, OBS disconnect and fresh connect/session; Set up OBS source is disabled offline (`OBS is offline — reconnect first`). On plugin route transport/status show a compact chip/state only for non-Connected links (waiting/incompatible/error; no no-audio-flow/idle arm because stats.streaming is app-state echo), chip hit >= 24 px (`Heights::BUTTON_SM` 26 px) with single click instruction + click → Settings → OBS; active-playback drops and switching route onto ObsPlugin with active voice + already-unhealthy link publish one Warning notice (`OBS plugin link lost — OBS is not receiving audio` or variants) then Info `OBS plugin reconnected — OBS is receiving audio` on reconnect (same-route/idle/cable silent). Position uses voice-token truth: mixer current_voice_token (Play sets new token incl. paused load, Transition keeps old token during fade and switches at actual swap, drop/stop/end/device error clears to 0, paused retains token), engine swap_pending_for = mixer token != current voice token, elapsed 0 while differing else frames_ms; wall-clock deadline heuristic removed. Plugin is shipped separately (payload folder `plugin\` beside the app exe + standalone plugin zip), never linked into the MIT exe. Phase 0 proof 2026-12-22 (portable OBS 33.0.3, 26 ms plugin-internal latency, 440 Hz tone recorded); CTest runs 2 tests: `plugin_tests` (1175 checks) and `plugin_pipe_tests` (4 scenarios: valid handshake/credit/PONG exits 0; missing PONG, wrong nonce, plugin ERROR exit non-zero; private `OMM_PIPE_NAME` pipe, no OBS). Handshake is app-first: app/server creates the pipe and sends app `HELLO` first; plugin rejects a non-`HELLO` first frame, validates app `HELLO`, then sends plugin `HELLO`, `CREDIT(8)`, periodic `STATUS` and answers `PING` with `PONG`; `plugin-tone.exe` requires a matching `PONG` (750 ms wait) and fails non-zero on missing/mismatched PONG, plugin ERROR, credit/timeout, write or reader failure; `OMM_PIPE_NAME` overrides the pipe name for tests |
| OBS plugin install & route (F-01) | **Manual trigger only** for discovery and new installs/upgrades — no auto-install/auto-upgrade on detection, startup, route change or handshake, and no `plugin_auto_install` setting: Settings → OBS **Install plugin / Update plugin / Reinstall plugin** (state-dependent label, `Command::InstallOrUpdatePlugin`), **Choose OBS folder…** (`SetObsInstallPath`, validated OBS 33+ folder; invalid/rejected keeps raw `selected_obs_path` + `Error` + `Invalid OBS folder: <path> — <reason>` across scans, UI shows `(not valid)` + **Use automatic discovery** = `SetObsInstallPath(None)` and disables Install with use-automatic/choose-valid guidance; an explicit `InstallOrUpdate` clears the stale path-error override and falls back to the discovered/previous valid target; valid/cleared resets auto-apply blocking), confirmed **Uninstall plugin** (`UninstallPlugin`) and **Restart OBS now** (`RestartObsForPlugin`, only while a staged action is pending and OBS is connected+idle). Staged/deferred actions write `<config>/plugin-pending.json` (`action` install/upgrade/uninstall + required `version` 0.1.0, atomic); corrupt/version-mismatched/unknown-action markers are ignored, removed once and logged; scheduling pending Uninstall clears staging so a superseded install cannot apply later. Startup/after OBS exits (and `RestartObs`, which can complete a pending Uninstall even when no supported OBS install is found) auto-apply only the marker action, directly and only without elevation (staged install/upgrade or pending uninstall cleanup); never triggers UAC automatically (access denied keeps pending/marker/staging + `NeedsElevation` until explicit click). `NoHandshake` detail is "Plugin files are installed — click Set up OBS source to add it (or restart OBS to load the plugin)." Regular OBS target `C:\ProgramData\obs-studio\plugins\obs-music-manager\` (always present in PluginInstallView.targets when the target DLL exists, even with no supported OBS discovered, so Uninstall cleanup works for leftover files; Uninstall enabled when present even with empty OBS list), portable `<OBS folder>\plugins\obs-music-manager\`; payload `plugin\` beside the exe = exactly `obs-music-manager.dll` + `LICENSE` + `README.txt`; staging `config/plugin-staging/0.1.0/`, backups `config/plugin-backup/`, helper log `config/plugin-helper.log`; atomic apply with rollback, legacy owned-copy cleanup, uninstall leaves OBS scenes/config untouched. Spoken HELLO version is the installed-version truth (0.1.0, protocol 1); no SHA-256/manifest checks; equal = current, older = outdated (AUDIO refused), newer protocol-1 = compatible/kept, other protocol = incompatible. Running OBS is never force-killed; graceful WM_CLOSE (≤15 s) + relaunch only from an explicit click while connected+idle; streaming/recording defers updates; unknown state does not close OBS; `ObsEvent::Activity` initial query runs before `Connected` is emitted (event order `Activity → Connected → Scenes`), polls every 500 ms while connected, timeout/generic failure retains last-known streaming/recording, and 204 disables that request/forces false. UAC helper `obs-music-manager.exe --plugin-helper <install|upgrade|uninstall> <obs-folder> <payload-dir> [config-dir]` dispatched at the very start of `main`; the app always passes its config dir (custom `OMM_CONFIG_DIR` supported), relative `OMM_CONFIG_DIR` and helper default config dir are absolutized/normalized so the elevated helper gets an absolute path, the 3-arg manual form uses the default config dir, and the config dir is validated absolute/no `..`/no reparse; the helper re-validates args/roots/payload itself; elevated uninstall does not require the payload folder (arg ignored, root/target/reparse checks kept); helper validation/IO failures surface as `Error` with the helper log path, only UAC cancel is `NeedsElevation`. Plugin-route source resolution is unified across `SetupSource`, `RemoveSource`, `SyncAutoSources` and `WatchSource`/presence: the exact derived plugin-kind input `"<base> (Direct)"` (default `Scene Music (Direct)`, kind `obs_music_manager_source`) wins when present; a wrong-kind input with that exact name is still a collision/failure; otherwise the alphabetically first existing plugin-kind input is reused (legacy/custom names like `Obs Music Manager (Direct)` work everywhere); cable route remains exact-name only; remove messages name the actual resolved input; pending exact `CleanupSource { route, name }` entries have no plugin fallback and never touch the resolved active source. `SetupSource { route }` plugin path creates the derived-name input only when no plugin input exists, enabled in every scene, monitoring NONE best effort, source keeps OBS's default audio tracks (the app never calls `SetInputAudioTracks`/`GetInputAudioTracks`), cable input untouched; a successful setup clears auto-source suppression/error and reconciles. Periodic detect-and-guide health: installer worker idle health poll `HEALTH_POLL_MS = 2000` (cheap OBS-process check while closed; discovery rescan on OBS open/close; while open rebuilds the view cheaply from target DLL presence and emits `View` only when changed; never stages/applies/logs/notices/elevates/restarts, but keeps doing read-only checks while a pending action is blocked on `NeedsElevation`; `rescan()` updates `obs_running_last` so an engine-triggered `Scan` doesn't add a discovery pass), OBS worker probes `GetInputKindList` right after connect and every 2 s while connected (`PLUGIN_KIND_POLL_INTERVAL`, bounded timeout), emits `PluginKindObserved { available }` only on change/first probe (`UnknownRequestType` disables for the session and emits false once; generic failures silent); runtime-only `ObsState.plugin_kind_available: Option<bool>` (None unknown/disconnected, Some(true) listed, Some(false) connected not listed; cleared on disconnect), part of auto-sync readiness; engine sends read-only `InstallCommand::Scan` on connect/disconnect only for a real transition (`was_connected || reason_changed`, not repeated identical `Disconnected` retries), retries auto-sync on change (`plugin_kind_available` pinned out while the link is Connected), and skips duplicate/unchanged `View` snapshots. UI plugin details/wizard/checklist/Done use one health summary + shared chips row (`Files: …`, `OBS: plugin loaded` / `plugin not loaded` / `checking…` / `connect to check`, `Source: connected` / `waiting for a source` / older plugin) behind the collapsed-by-default `Show details`/`Hide details` toggle shared by Plugin details and wizard Step 3 (`obs-plugin-details-toggle`, shared `AppState.obs_install_details_open`); primary status row, essential error/warning detail and callouts/notes, and primary action stay visible (error/warn link detail stays outside the toggle); secondary content behind the toggle also includes bundled version meta, non-error link detail, target folders/OBS installations, folder picker and the Uninstall row (`obs-plugin-uninstall-row`); redundant labels ("Install details" heading, "Uninstall removes the plugin files from OBS.", header bundled meta) removed. Status `Loaded in OBS — waiting for a source`, setup plugin step complete from healthy current handshake + ready files OR OBS loaded plugin kind + ready files (Current/NewerCompatible/NoHandshake, no unhealthy handshake); a healthy current handshake with no pending action overrides lagging installer discovery (`Missing`/`NoHandshake`/`Outdated`) for the plugin step, Done tile `Connected` (Ok) and Continue while the Files chip stays `Files: installed` (`plugin_files_chip` preserved; unhealthy/outdated/incompatible/error/working/pending unchanged); `NoHandshake` button label is `Reinstall plugin` (not `Install plugin`, non-primary when not actionable) and incompatible guidance is `Update the app, or uninstall and reinstall the plugin`. Crossfade-safe engine position helper (`position_of`/`current_position_ms`) feeds UI position, Prev/Stop/Pause, saved resume points and route/device switches. Release workflow builds the plugin DLL and publishes `obs-music-manager-<version>-windows-x64.zip` (with `plugin\` payload) + `obs-music-manager-plugin-<version>.zip` (`obs-music-manager\` folder). NeedsElevation guidance is action-aware (pending Uninstall → Uninstall plugin or Restart OBS now if enabled; pending Install/Upgrade → Install/Upgrade wording; pending None → generic retry the action you clicked; never auto-finishes). Restart OBS now is enabled for a pending action even with OBS offline (worker applies/completes pending change, elevation if needed), blocked while Working or while OBS is connected and streaming/recording, and hidden while Working (including Working+pending). Duplicate queued explicit action commands (Install/Upgrade/Restart/Uninstall) are coalesced after an explicit action (no double close/relaunch or spurious toast). Helper argument quoting doubles trailing backslashes in paths/roots (e.g. config dir `C:\cfg\`). UI uses `crate::plugin::PROTOCOL_VERSION` and `crate::plugin::compare_spoken_version` (no local duplicate); protocol mismatch message is `Plugin protocol {p} is incompatible — update Obs Music Manager.` (or `Plugin protocol unknown is incompatible — update Obs Music Manager.`) while an unrecognised/empty protocol-1 version says `Plugin reports an unrecognised version — reinstall or update the plugin.`; the install card shows `Bundled plugin v0.1.0` metadata within the Show details toggle, reduces repeated pending/restart detail, keeps the password accessible name on its outer labelled wrapper (`obs-password`) plus descendant `password-input` role, and shows invalid-folder remediation inline in the first viewport; the blended guided OBS tab renders Manage & details below the wizard in every state (skipping only the card matching the currently expanded step), the lean Done summary card shows only badge + `You're all set up` (`obs-done-title`) + `Edit setup` (route subtitle `obs-done-summary` and setup result callout removed; wizard Source step still shows `obs-setup-message`), Done derives from live presence or the successful manual setup message, and fixtures include demo-settings clean disconnected first-run, demo-setup-message coherent plugin-route result, demo-plugin-working pending Upgrade hiding Restart OBS now, demo-wizard-live-done, demo-wizard-install-details; NoHandshake suppresses inline note |
| OBS link & setup | `Connected` version is the **obs-websocket** version from the WebSocket Hello frame (not the OBS Studio version): status bar `OBS connected · WebSocket {version}`, Settings → OBS and Log `Connected to OBS (WebSocket {version})`, demo log `Connected to OBS (WebSocket 5.5.0)`; `SetupSource` ensures `Scene Music` is an **enabled** scene item in every scene, re-enabling an existing disabled item with `SetSceneItemEnabled` and reporting added/re-enabled/present counts + failures; `Disconnected` clears `obs.scenes`/`obs.current_scene` (stale scene cards and false LIVE badge disappear) while playback/`live_scene` continue, and reconnect repopulates |
| Output device selection | Fresh/default settings (`output_device_selected: false`, `output_device: None`) auto-select the CABLE render endpoint when present; changing the output device in Settings → Audio marks `output_device_selected: true` (including choosing Windows default `None`) and persists across restarts; settings echoes/unrelated edits keep the flag; output must never fall back to speakers when a cable exists; schema v6 added `output_device_selected = false` (v1–v5 load with false). Changing the cable-only output device while on the plugin route only remembers the endpoint without restarting/interrupting the active plugin voice; route changes and cable-route device changes restart at the crossfade-safe position. The Settings → Audio output device picker is disabled on the plugin route with a VB-Cable-only note |
| Automatic OBS source management & exclusions | `auto_manage_obs_source` default true, `source_excluded_scenes` (exact trimmed case-sensitive names, default empty) — schema v9; `obs_source_audio_tracks` was removed in schema v9 (older v8 files carrying it load cleanly; unknown field ignored/dropped on next save; no `SetInputAudioTracks`/`GetInputAudioTracks`, source keeps OBS default tracks). Managed scenes = OBS scenes minus exclusions; target scenes = managed scenes with a bound playlist that has ≥ 1 item; cleanup scenes = all managed scenes. Automatic placement adds the source to non-excluded scenes as soon as their playlist gets music and keeps an existing placed source when the playlist later becomes empty (does NOT remove the active source from non-excluded scenes); never re-enables disabled items, never duplicates; top-level scene items only (OBS group children untouched). Excluded scenes are hidden from the Scenes panel, Scene Playlist selection/panel and Library "Add to…" menu (saved playlists stay, visible only in Settings → OBS exclusions; Library Add-to… placeholder `No visible scene playlists` when playlists exist but all are excluded, else `No playlists yet`), play silent when OBS switches to them (save old position, fade/stop old voice with scene-transition semantics, clear playback scene/playlist/track bindings + active runtime, keep `live_scene` internally, never start excluded playlist; while the live scene is excluded `live_playlist_id()` is `None` so transport commands/media keys/tray/shortcuts cannot activate or retain its playlist and `Stop` leaves `playback.scene` unset; un-excluding the live scene reactivates per its `on_enter` rule; unrelated settings edits do not reactivate; auto-start skips excluded scenes), and never auto-changed/auto-started/cleaned up on route change. Engine reconciles with `ObsCommand::SyncAutoSources { generation, route, target_scenes, cleanup_scenes, cleanup_sources, excluded_scenes }` only when its signature changes (route, target/cleanup scenes, pending cleanup, filtered excluded scenes, plugin readiness incl. `plugin_kind_available` pinned out while the plugin link is Connected, missing targets; on plugin route the sync waits for first `PluginKindObserved` or Connected plugin handshake, whichever first, so initial connect sends one sync; idempotent/deduped; monotonic generation; stale/superseded `AutoSourcesSynced` ignored and superseded queued syncs skipped; failed signature retried on input changes/PluginKindObserved, and cleanup/excluded-scene cleanup failures set `cleanup_failed`, clear the signature, dedupe repeated identical warn logs and arm an automatic retry after ~3 s `AUTO_SYNC_CLEANUP_RETRY` cleared on success/route/name change/disconnect/suppression/invalidation) and emits one `AutoSourcesSynced { generation, route, ok, changed, added_scenes, removed_scenes, cleanup_failed, message }`. `excluded_scenes` is filtered to current OBS scenes in OBS order (stale names never sent); while auto is ON the full sync carries the excluded list, while OFF and exclusions exist the engine sends a cleanup-only sync (empty target/cleanup/cleanup_sources + excluded list) so exclusion removes the active source without placing it anywhere, and with OFF and no exclusions it sends nothing. Worker resolves the active source via the unified rules (plugin: exact derived `obs_source_name` `"<base> (Direct)"` wins when present, wrong-kind exact name is a collision, else alphabetically first existing `obs_music_manager_source` plugin-kind input; cable exact name only) and removes the active resolved source's top-level items from excluded scenes without creating/deleting inputs (never creates an input just to remove it; works with empty targets; `GetSceneItemList`/`RemoveSceneItem` failures collected as ok=false while remaining attempted), reports them in `removed_scenes`/`changed`/failures, skips excluded targets defensively; engine clears removed excluded scenes from `source_presence`. Pending cleanup is exact `CleanupSource { route, name }` entries (bounded 8, deduped, never active route+name; no plugin fallback and never touching the resolved active source): route changes and `obs_source_name` renames queue old exact names for both routes, rapid switches/renames accumulate, returning to a route cancels its pending cleanup; cleanup runs once the active source is ensured‑or‑not‑needed (runs even with empty targets without creating inputs), failures set `cleanup_failed: true` and keep entries for retry, and confirmed entries are dropped. Limitation: stale inactive-route/old-name items in scenes excluded at cleanup time (or appearing later) are not retroactively cleaned after confirmation (excluded cleanup applies the active resolved source to current OBS excluded scenes). Active-route success confirms cleanup, clears `auto_source_error`, optimistically marks all scenes in the sent request's `target_scenes` present (not just `added_scenes`; disabled items keep the flag; failed/poll-reported missing scenes still resend), drops excluded removals from presence, refreshes signature and may auto-start playback (only when source was genuinely in `added_scenes` for the live scene, playback `Stopped` not `Paused`, not after a manual Stop via `manual_stopped`, scene not excluded, playlist non-empty and not paused; normal on-enter path; playing/paused untouched). Worker ensures the active route's source via the unified resolution above (plugin route requires plugin kind in `GetInputKindList` else ok=false changed=false no modifications/no cleanup; exact derived name wins when present, else alphabetically first existing plugin-kind input; creates the derived-name input only in a target scene, none when target list empty; cable exact-name only), sets monitor NONE best effort, adds an enabled top-level item only where missing (existing/disabled items left alone — never re-enables, never duplicates); cleanup removes each cleanup source's exact kind-verified top-level items from non-excluded scenes (inputs never deleted; missing input confirmed no-op; foreign-kind/foreign-name left alone). Manual `Command::RemoveObsSource { route }` → `ObsCommand::RemoveSource { route }` → `ObsEvent::SourceRemoved { ok, changed, message }`: plugin uses the same unified plugin resolution (exact derived name wins, wrong-kind exact name collision, else alphabetically first plugin-kind input — so legacy/custom names like `Obs Music Manager (Direct)` remove consistently), cable is exact-name only; messages name the actual resolved input; removes all matching top-level scene items in all scenes (disabled/duplicates included), never inputs, leaves OBS group children; engine sets `obs.setup_message` + `setup_ok` and posts Success on ok+changed, Info on ok+!changed no-op, Warning on failure; `changed` true iff an item was removed; collisions ok=false; per-scene/item failures collected while continuing. After an `ok` `RemoveSource` the worker drains queued commands into deferred and skips/drops any queued `SyncAutoSources`, emitting one `AutoSourcesSynced { ok: true, changed: false, skipped... }` per dropped sync; engine `Command::RemoveObsSource` also calls `invalidate_sync_requests()` immediately so an in-flight sync cannot optimistically rewrite presence. A successful removal sets runtime `auto_source_suppressed = true`: automatic placement/cleanup pauses (no re-add/cleanup from presence polls) until explicit Set up OBS source / successful setup result, route change, auto-manage toggle/reconnect, or disconnect/reconnect; auto-sync failures set runtime `auto_source_error` with one deduped Warning per distinct message and clear on success/auto off/route change/disconnect-connect/successful setup. Manual SetupResult/SourceRemoved do not immediately resync. `SetupSource { route }` leaves OBS audio tracks at defaults and a successful setup clears suppression/error then reconciles. `WatchSource { route }` uses the route resolution, caches the resolved input name and forces a fresh presence scan if it changes, and polls while connected (`SOURCE_POLL_INTERVAL` 1.5 s input presence; scene-item presence scan on first poll / route or scene change / every 4th poll ≈ 6 s; next poll scheduled after completion; 2 s overall `SOURCE_POLL_BUDGET` aborting remaining scans on first failure; 750 ms per request; cached scene list; no polling disconnected; survives deferred/session loss/reconnect and re-sent on `Connected`) and emits `SourceObserved { route, source_found, present_scenes, disabled_scenes }` only on change; engine updates runtime-only `ObsState.source_presence` (`ObsSourcePresence`, never persisted) which drives UI status/reconcile; no-op polls don't publish. Settings → OBS renders two separate cards: switch-only `obs-auto-source-card` (`obs-auto-source-manage`, error/paused rows) and separate `obs-scene-exclusions-card` after it (title/desc/count; **collapsed by default** behind header toggle `obs-scene-exclusions-toggle` `role=button` Enter/Space showing title + summary count, `AppState.obs_scene_exclusions_open` false, demo `demo-source-exclusions-collapsed`; expanded reveals description, offline hint, divider and card-like rows with scene name, track/no-songs subline `obs-source-tracks-*`, status badge Present / Disabled in OBS / No songs — skipped / Not present / Excluded / Not in OBS, Include switch `obs-source-exclude-*` role=switch checked/on by default = scene included, off = excluded, visible label `Included`/`Excluded`, accessible label `Include <scene>`, persisted `source_excluded_scenes` still stores excluded names / empty = none excluded, summary `No scenes excluded` / `1 of 4 scenes excluded` / `All N scenes excluded` with stale saved exclusions separate e.g. `1 of 4 scenes excluded · 1 not in OBS` and stale-only `1 saved exclusion not in OBS` / `2 saved exclusions not in OBS`, offline `obs-scene-exclusions-offline`) |
| Settings UI rework | Six compact tabs (OBS, Audio, Playback, YouTube, Appearance, About) with no per-tab page headings, left nav + **Help & Guide (F1)** button (`settings-open-help`), reduced copy/hints (Help holds detail; final copy trim across Settings Playback/Audio/YouTube/About/Appearance, theme maker tooltips, Scenes/Library/Scene Playlist empty states and transport/log tooltips, keys preserved). Button ladder in `src/ui/theme.rs`: standard Settings 38 (`SETTINGS_BUTTON`), small/quiet 34 (`SETTINGS_BUTTON_SM`), icon 38 (`SETTINGS_ICON_BUTTON`), quiet rows 36 (`SETUP_ROW`), nav/wizard Back-Continue/Large 40 (`SETTINGS_BUTTON_LG`, `SETTINGS_NAV_ROW`), primary CTAs 44 (`WIZARD_CTA`), dialog buttons 28 (`DIALOG_BUTTON`); main app `Heights::BUTTON_SM` stays 26; `settings_kit(k)` applies the ladder to Settings. Settings → OBS blends numbered checklist + step-by-step wizard (Connect → Route → Plugin → Source → Done) + large route tiles + lean Done summary card showing only badge + title **"You're all set up"** (`obs-done-title`) + **Edit setup** button (route subtitle `obs-done-summary` and setup result callout removed; wizard Source step still shows `obs-setup-message`) + quiet **Manage & details** cards rendered below the wizard in every state (skipping only the card matching the currently expanded wizard step: Connect→Connection, Route→Audio route, Plugin→Plugin details) so scene exclusions are reachable before Done: Connection collapse/Save (Save hidden until fields expanded; collapsed when connected); Audio route (plugin tile default + conditional VB-Cable plugin hint, compact checklist status `OBS plugin (direct) · default`); Plugin details (primary status row + essential error/warn detail and callouts/notes visible; secondary health chips, bundled meta, non-error link detail, Target folders/OBS installations, folder picker and Uninstall row behind collapsed-by-default `Show details`/`Hide details` toggle `obs-plugin-details-toggle` shared with wizard Step 3; error/warn link detail stays outside the toggle; install button label follows state: Install plugin / Update plugin / Reinstall plugin); separate switch-only Automatic source management card (`obs-auto-source-card`, `obs-auto-source-manage`, error row `auto_source_error`, paused hint `auto_source_suppressed`); separate Scene exclusions card (`obs-scene-exclusions-card` collapsed by default behind header toggle `obs-scene-exclusions-toggle` `role=button` Enter/Space showing title + summary count, `AppState.obs_scene_exclusions_open` false; expanded rows with scene name, `obs-source-tracks-*` subline, status Present / Disabled in OBS / No songs — skipped / Not present / Excluded / Not in OBS, Include switch `obs-source-exclude-*` role=switch checked/on by default = scene included / off = excluded with visible `Included`/`Excluded` and accessible `Include <scene>`, persisted `source_excluded_scenes` still stores excluded names, summary separating stale saved exclusions e.g. `1 of 4 scenes excluded · 1 not in OBS` / `1 saved exclusion not in OBS`, offline/stale handling); source actions incl. Set up/Remove source with confirm dialog noting the automatic-placement pause when auto management is on; plugin step complete from healthy current handshake + ready files OR OBS loaded plugin kind + ready files (no unhealthy handshake), with a healthy current handshake and no pending action overriding lagging discovery (`Missing`/`NoHandshake`/`Outdated`) for step/Done tile `Connected` (Ok)/Continue while the Files chip stays `Files: installed` (`plugin_files_chip` preserved; unhealthy/outdated/incompatible/error/working/pending unchanged), `NoHandshake` label `Reinstall plugin` non-primary when not actionable, and incompatible guidance `Update the app, or uninstall and reinstall the plugin`; Done derives from live presence (`source_found` + all non-excluded song-bearing scenes present+enabled, zero song-bearing scenes needs `source_found`) OR successful manual setup, persisting across restart/reconnect; output picker disabled on plugin route; About credits include bundled GPL plugin; Help intro truthful (auto-changes OBS only for source management placement/cleanup when enabled, excluded scenes hidden/silent with active source removed, placement keeps an existing source when playlist becomes empty; the app never changes OBS audio tracks; manual actions remain explicit; auto never installs the plugin; periodic plugin health detection is read-only) |
| UI demos & smoke | `scripts/ui-smoke.ps1` currently runs **72 demo scenes × 2 sizes = 144 runs** (1280×800 and 960×600, all pass), covering wizard steps incl. `demo-wizard-live-done` and `demo-wizard-install-details`, route tiles, plugin states incl. `demo-plugin-loaded-waiting`, source management (online/offline) incl. `demo-source-no-scenes`, `demo-source-stale-exclusion`, `demo-source-exclusions-collapsed`, `demo-source-paused`, `demo-auto-source-error`, `demo-wizard-auto-source-error`, `demo-excluded-main`, remove-source confirmations (plugin + cable), theme maker (new/edit/error), built-in theme cards, Help, Log, appearance/about/youtube/playback tabs. `demo-audio-tracks-empty` was removed with the audio tracks feature. Latest verified run recorded in local `plan.md` |
| Test & tool state (2026-12-29) | `cargo test --lib`: **822 passed, 0 failed, 5 ignored**; `tests/mvp_flow.rs`: 1 passed, 1 ignored; doc tests 0; UI smoke **72 scenes / 144 runs** all pass; `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` clean; plugin CTest still 2 tests (`plugin_tests` 1175 checks, `plugin_pipe_tests` 4 scenarios). Release idle has **not** been re-measured on this build yet; §1.1's numbers are an earlier previous-build baseline (hidden tray idle 15.69 MB WorkingSet64 / ~0% CPU; visible window idle 48.96 MB WorkingSet64 / 19.35 MB private / ~0.033% all-core CPU). No per-poll disk writes/settings dirtying on no-op observations; auto polling only while connected; stats-only plugin link updates, duplicate/unchanged installer views and no-op observations skip snapshot publish/repaint; periodic plugin health checks are read-only; Theme maker drafts cause no writes; mock OBS supports GetInputKindList, SyncAutoSources, GetSceneItemList etc. |
| One playlist per scene | Every OBS scene always has exactly one auto-created exclusive playlist (name = trimmed scene, never renamed; no rename path or command; Shuffle, default on-enter, empty, not paused); no create/delete/assign/unbind/rename UI; empty = silence; legacy unbound playlists dropped on load; normalization sets name = scene |
| On scene enter | Per-playlist option with all three choices; default = fresh track |
| Paused playlist | Stays paused across scene switches until the user unpauses; `Next`/`Prev` and unpause/Play clear `paused`, while `Stop` and `Seek` preserve it; held voice silent (not consumed), pause/resume never emits `TrackEnded` |
| Scene-switch transition | `Crossfade` default 500 ms (range 0–2000 ms) with `Cut` option; sequential fade old out then new in; scene-switch choice applies to OBS scene switches; held paused outgoing voice is cut/dropped silently; duration shared with pause/track crossfades |
| Pause & track crossfades | Round 3: `pause_crossfade` and `track_crossfade` toggles default on, share `scene_transition_ms` (default 500); pause fades out / resume fades in via gate fades; Next/Prev and playing-track removal fade old out then new in; a natural end only fades the next track in (the old voice already ended); Seek, device changes, failed-track skips and held-paused replacements stay instant; 0 ms or off = instant; sequential only. Outgoing source cancellation is deferred for the fade duration + 50 ms guard (`deferred_cancels`, processed on tick with `process_deferred_cancels`; tests use explicit deadlines, no sleeps) so the whole fade is audible; immediate replacement (`Play`), Stop/Cut/ms=0, Seek, device change, DeviceError, shutdown and Drop flush deferred cancels at once; Library preview cancellation stays immediate. Pausing during an in-flight crossfade replaces the pending transition with a fresh paused voice at the incoming track's base offset (drops pending swap, resets `frames_played`), so pause/unpause position is correct even with pause fade off; position uses voice-token truth: mixer `AudioHandle.current_voice_token` publishes the voice owning `frames_played` (Play sets new token incl. paused load; Transition keeps old token during fade then switches at actual swap; drop/stop/end/device error clears to 0; paused retains token), engine `swap_pending_for(cur)` = mixer token != current voice token, elapsed 0 while differing else `frames_ms()`; wall-clock deadline heuristic/field removed; pausing just after swap keeps real base+frames |
| Mode & pause controls | Shuffle/Ordered toggle and Play/Pause (pause/resume — no separate paused toggle) live in the transport bar only (no paused badge — the play/pause icon conveys state); transport bottom row centers prev/play/stop/next; when no scene playlist is active the Shuffle/Ordered segment has no selected segment, both segments `State::Disabled`, `aria_disabled(true)` and no pick handler (visibly disabled, non-interactive offline/empty state) |
| Library preview | Plain click or Enter/Space on a Library item selects it and toggles its preview: `PreviewTrack(id)` starts a separate, independent preview audio path (same stream-only decoder/source; preview audio events carry a preview mixer session id via `InternalEvent::PreviewAudio { session, event }`, `preview_audio_session` increments per fresh preview mixer and voice tokens reset to 0 per mixer, so stale events from an older mixer are ignored even if a token repeats) or `StopPreview` when that track is already previewing; Ctrl/Cmd/Shift selection never starts/stops preview; blank Library click/Esc clears selection and sends `StopPreview`; removing the previewed track stops it. Preview output defaults to Windows system default (`preview_device: None`), selectable in Settings → Audio (`settings-preview-device`, persisted with `preview_device_name`), and volume defaults to 50% (`preview_volume`, live `SetPreviewVolume`, persisted, finite clamped 0..=1). It never routes through the OBS cable and never pauses/stops/changes OBS/main playback; changing preview device stops an active preview. Preview workers/mixer are lazily spawned on first preview and shut down on stop/end/failure; missing local file/unknown track or decoder/device errors publish Warning notices (`"<title>" is unavailable: file not found on disk (<path>)`, `Preview failed...`, `Preview unavailable...`); `Snapshot.preview` exposes `PreviewView { track_id, title, state }`; commands `PreviewTrack`, `StopPreview`, `SetPreviewVolume` |
| Unavailable files & playback failures | Missing local files are unplayable at pick time (`path.is_file()`) and skipped with log `Skipped N unavailable file(s) in playlist "<name>"`; when nothing is playable because local files are missing, Warning notice `Playlist "<name>" has nothing playable: N local file(s) not found on disk` (plain log otherwise). Decoder/source failure sets `playback.last_error`, logs and publishes Warning `Playback failed: "<title>": <message>`, and skips immediately (no fade) within a bounded retry limit; when all playable items fail in a row, playlist goes silent and Error notice reports `All tracks failed in playlist "<name>" (N consecutive failures)`; never retries endlessly |
| Group select | Multi-select **and** Discord-style library groups, both in MVP |
| YouTube URLs | Single videos and playlist URLs (playlists expand at add time; pluralized notices, e.g. `Added 1 track from YouTube playlist "…"`); duplicate/already-resolving URLs and 0-new playlists publish Info notices, added tracks/playlists Success (UI does not pre-announce "queued"), failures Error; format MUST be AAC/MP4 only (`bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4][acodec^=mp4a]`, **no `/best` fallback**; Opus/WebM-only sources fail with `No AAC/MP4 audio stream is available for this video (Opus/WebM is not supported)`); yt-dlp dump-JSON/resolve calls are bounded by a timeout, killed on expiry with a readable timeout error; yt-dlp auto-installs from Settings → YouTube into `config/tools/yt-dlp.exe` (button **Install yt-dlp**, becomes **Reinstall yt-dlp** once installed), never bundled |
| Covers | Lazy track art in Library and Scene Playlist (List small, Box large), local embedded/folder art or YouTube thumbnail; real covers cached under `config/covers/{hash16}-{size}.rgba` (source-only hash prefix shared by sizes; read from cache first; persists across restarts; corrupt regenerates); when no real cover exists the engine supplies a deterministic showcase gradient (`covers::showcase_cover_for_track`/`showcase_cover`: 8 styles, FNV-1a of normalized source identity + title, stable across restarts/eviction, generated on demand and never written to the disk cache; real art still checked/preferred); demo fixtures use the same shared generator in List and Box; `RemoveTrack` deletes a source's cached files when no remaining track shares the prefix; bounded memory caches (core ~64 oldest-first, UI viewport-driven LRU of 64 requested/pixel entries; per-panel `CoverVisibility { library, playlist }` updated by `.on_visible` / `.on_unmount`, wanted covers = visible selected-playlist items ∩ current playlist first then visible library display order, stale ids pruned; core re-emits cached/loaded covers on `RequestCover`); temporary loading placeholder |
| List vs Box views | `library_view` and `playlist_view` (`List` default, `Box` cover cards), toggled in Settings → Appearance, persisted; Box cards use centered covers that fill the card content box with equal padding on all four sides (`COVER_GRID` 112 = `COVER_CARD_W` 124 − 2×`Space::SM` 6; Mid card 124×188, Large 155×235), outer card radius `Radius::XL`, inner cover radius `Radius::MD` (both panels), a fixed two-line title area, max 2 title lines, equal row heights and consistently aligned remove buttons; playing/selected items share the `track_widgets::track_surface` highlight (selection wins; no tiny indicator glyph) |
| Item scaling | Round 4 (F-25): one universal `settings.item_scale: ItemScale` (`Small` / `Mid` / `Large`, serialized `small`/`mid`/`large`, default `Mid`, `#[serde(default)]`; introduced in v4, persisted in current schema v9; factors 0.85 / 1.0 / 1.25), shared by both panels; edited in Settings → Appearance via one segmented control (`settings-item-scale`, label "Item scale", choices Small / Mid / Large), applied immediately and persisted; scales item rows/cards, covers, titles, format tags, metadata/durations, pill heights, padding and gaps in Library and Scene Playlist (List & Box) together via `theme::ItemMetrics`; transport/panel chrome unchanged; demo scenes `demo-scaled` (Large), `demo-box-scaled` (Large), `demo-scaled-small` (Small) |
| Storage schema | Schema v9 (`{ "version": 9, ... }`) for `settings.json`, `library.json`, `playlists.json`; older v1-v8 files load with defaults for fields added since (v4 added `item_scale = "mid"`; v5 added `preview_device = None`, `preview_device_name = ""`, `preview_volume = 0.5`; v6 added `output_device_selected = false`; v7 added `audio_route` + `obs_install_path = null`; v8 added `auto_manage_obs_source = true`, `source_excluded_scenes = []`; v9 **removed** `obs_source_audio_tracks` — older v8 files carrying it load cleanly and the unknown field is ignored/dropped on the next save; there is no audio-track setting; no `plugin_auto_install`). `audio_route` defaults to `obs_plugin`; pre-v7 files without the key migrate to `cable`, v7+ explicit values stay; unknown/missing falls back to `obs_plugin`; `source_excluded_scenes` trimmed/deduped. A file with `version > SCHEMA_VERSION` (v10+) is quarantined to `.corrupt` on load and on save (never overwritten or rotated over a good `.bak`) |
| Clean exit & cancellation | `Command::Shutdown { ack }` runs `Engine::shutdown()` (flush pending debounced saves, cancel/stop main + preview voices, send audio/OBS `Shutdown`), acknowledges, exits; `CoreHandle::shutdown(timeout)` is serialized and repeatable-safe; UI `flush_and_shutdown` saves layout + calls core shutdown on File → Exit, Ctrl+Q/quit shortcut, window close when not hiding to tray, tray Exit and `on_quit`; minimize-to-tray/close-to-tray only saves layout and keeps core/playback running; dock layout writes are synchronous and atomic (sibling temp + rename) and Reset docks removes the file synchronously; engine voices carry cancellation tokens (`spawn_stream_with_cancel`) set on stop/replace/device change/failure/preview stop/replace — for main-voice fade crossfades the token is cancelled when the fade ends (+50 ms guard) instead of eagerly; cancelled streams end quietly (`End`, no failure notice); yt-dlp pipe reads are cancellable on Windows (`PeekNamedPipe` 5 ms poll, broken pipe → EOF, `Drop` kills/reaps child and joins stderr drain), all yt-dlp network commands pass `--socket-timeout 20`, and bounded channel sends poll cancellation |
| Async workers & notices | Local import folder scanning on `omm-import` (`LocalScanReady`) and missing local-duration backfill on `omm-durations` (`LocalDurations`); output-device friendly-name lookup on `omm-devices` (`OutputDeviceResolved`); yt-dlp resolve (`omm-yt-resolve`, timeout-bounded) and cover loads (`omm-cover`) on workers; generic `Snapshot.notice` (`Notice { seq, level: NoticeLevel, message }`) plus a bounded `Snapshot.recent_notices` history (latest 8, oldest→newest) surfaces theme actions, import outcomes (Success with counts; Info `Already in library: N duplicates` when only duplicates skipped; Error for unsupported/missing when nothing added; Info when nothing supported found), YouTube add outcomes (Info for duplicate/already-resolving/0-new playlist; Success for added tracks/playlists; Error for resolve failures), unavailable-file/playback-failure (`Playback failed: ...` Warning, `All tracks failed...` Error) and preview warning notices, and pluralized playlist/group notices as toasts once per `seq`, matching toast kind, queued in the UI so bursts are not lost; failures also logged; audio events carry a voice token so device errors cannot stop a newer voice; local durations probed by `local_audio_duration_ms` (`lofty` tags first, then Symphonia `source::probe_file_duration_ms` fallback for containers such as `.mkv`; no audio decoded) so all supported local formats are seekable |
| Packaging & accessibility | Release exe uses Windows GUI subsystem (`windows_subsystem = "windows"` under `not(debug_assertions)`, no console window); debug/headless keeps console logging. Built-in palettes single-source in `api::BUILTIN_PALETTES` (`muted`/`faint` >= 4.5:1 WCAG AA on bg/panel/panel_deep/card/card_hover for every built-in palette including Latte, hierarchy preserved, light semantic inks `accent_text`/`purple_text`/`amber_text`/`red_text` AA on light surfaces; Latte `text #3A3D52`, `muted #414459`, `faint #484B62`); keyboard activation via `widgets::key_activate` on Settings tabs (Enter/Space + arrow navigation), theme cards, Playback radio rows (Enter/Space + arrows), Library/Playlist rows/cards, scene cards, group toggles, error chip, toast close and caption buttons, plus Alt+↑ / Alt+↓ keyboard reorder of a focused Scene Playlist item in List and Box, and the fixed main-screen `Delete` key (Library selection opens `Confirm::RemoveTracks`; selected Scene Playlist item is removed from that playlist only; selected-pane precedence, ignored off Main/overlays/editing/shortcut recording/empty selection); Transport subtitle `Scene: <name>`/`No active scene playlist`; status ticker `Last log:`; Log naming unified; Refresh scenes disabled offline; Play disabled when the active playlist has no tracks; selection clears on scene change; stale Show group resets to All with fallback empty states; truthful About license wording (notices table, full texts in package repositories) |
| Startup & background footprint | The Settings → Audio picker device list loads lazily only when Settings → Audio is opened or **Refresh devices** is pressed (never at startup in the background; the same list feeds both the OBS output and preview device pickers). The core still resolves the selected output device and the CABLE capture endpoint once during bootstrap (`find_cable_render_device`, `audio::list_output_devices` for the name, `find_capture_device`). The engine publishes normalized loaded settings early on a `Condvar`-backed `StartupSettingsSlot` before spawning workers/device enumeration; the UI's `CoreHandle::startup_settings` (bounded 400 ms) decides `start_minimized` without waiting for device enumeration or the first full snapshot; `CoreHandle::wait_for_first_snapshot` (Condvar-based, bounded) remains available. Hiding to the tray or starting minimized calls `EmptyWorkingSet` to trim resident pages while playback and the engine keep running; Library preview mixer/decoder are spawned only on first preview and torn down afterwards so idle/streaming budgets are unchanged |
| Pane fullscreen | Click a pane to select it, `~` (default binding = unshifted backquote key labelled `~`, configurable) or Docks → Fullscreen selected pane toggles maximize/restore; no per-pane maximize button; minimum pane width 220 px |
| Menus | File → Settings, Help, Keyboard shortcuts, Exit; Docks → Reset docks, Fullscreen selected pane only (Guide item removed; Help & Guide opens via File → Help, F1, Settings → About, or the Help button) |
| Configurable shortcuts | File → Keyboard shortcuts (default F2) edits every non-media binding (Play/Pause, Global Play/Pause + enabled toggle, Prev, Next, Stop, Fullscreen, Settings, Help, Keyboard shortcuts, Quit) with recording, canonical binding parsing via `api::canonical_shortcut_binding` (modifier/key aliases resolved, modifiers ordered, lowercase) used by storage normalization, UI shortcuts and conflict checks, validation via shared `ShortcutSettings::enabled_conflict` comparing canonical forms (Esc reserved; conflicts/invalid/unmodified-global rejected), Global Enabled also rejected with inline error when its binding is empty or conflicts with an enabled local action; Reset to defaults; global shortcut runtime-registered via Rune `register_shortcut`/`unregister_shortcut` (headless skips OS hooks); hardware media keys Play/Pause/Next/Previous fixed; while a text field is focused, command-modifier chords (Ctrl/Alt/Super) and standalone non-text keys (`F1`–`F24`, `Print Screen`) still fire (`ui/shortcuts.rs::binding_allowed_while_editing`, applied to Quit/Settings/Help/Keyboard shortcuts), plain typing keys stay blocked |
| Custom themes | **11 built-in palettes** — dark: `graphite`, `macchiato`, `mocha`, `frappe`, `ember`, `mosslight`, `foundry`; light: `latte`, `nordic-frost`, `oatgrass`, `lavender-haze` — plus user themes in `config/themes/{id}.json` using the same 16-token template (`name` optional, `light`, hex colours; SoundDeck-compatible); id = file stem 1–64 chars lowercased `[a-z0-9_-]+`, built-in ids reserved, 256 KB guard, atomic writes; built-in palette hex single-source in `api::BUILTIN_PALETTES`/`api::BUILTIN_THEME_IDS` (template uses Graphite); core owns all theme disk I/O (load/import/delete/template/reload/save via `storage::save_custom_theme` and `Command::SaveCustomTheme { id, palette }`); **in-app Theme maker** (Settings → Appearance **Create theme** / **Edit** on a Custom themes row): name required in the editor, Dark/Light, Start from any built-in/custom, 16 hex inputs with live swatches + preview + non-blocking **Text contrast** hints, **Save theme + Cancel in the editor header** (visible at 960×600) and **Reset colours** in the footer; colour rows show technical token text only where it differs from the label (`panel_deep`, `card_hover`, `border_soft`, `accent_soft`) with `label (token)` tooltips; new id is a slug from the name made unique (`-2`, `-3`, …), editing keeps the id; the editor is draft-only (no commands or disk writes per keystroke; Start from/Reset/Cancel/preview local; only Save sends one command; draft survives tab/screen switches; Esc closes it only on Settings → Appearance; editor stays open in a pending state with buttons disabled until snapshot confirmation; engine error keeps draft with inline error; 8 s timeout keeps draft with inline error and retry keeps the id; identical saves skipped; overwriting an unselected theme does not change settings — save selects it and dirties settings only when the selected id changes); invalid/unsaved drafts show an inline error and stay open; `save_custom_theme` validates id/hex/size atomically, overwrites a custom id, allows an empty display name with `display_name` falling back to the id; custom themes appear as compact rows in the **Custom themes** list below the 4-column built-in card grid (`Widths::THEME_CARD` 160, 4+4+3; all built-in cards equal height with a `Heights::BUTTON_SM` title row, no nested button in a `role=button` card) with Use (when not active; active custom row shows only an Active pill), Edit and a separate delete control; clicking delete confirms via `Delete theme?` / **Delete theme** before sending `DeleteCustomTheme`; **Create JSON template** replaces the old template label; invalid files skipped with warnings; unknown/deleted selection falls back to Graphite and resets the setting; UI resolves palettes in memory only; built-in `muted`/`faint` meet >= 4.5:1 WCAG AA contrast on `bg`/`panel`/`panel_deep`/`card`/`card_hover` (all 11 palettes incl. Latte); the separate `themes/` folder ships 14 importable user themes (9 dark + 5 light) with `themes/README.md` + `themes/preview.html`, validated 14/14 (1573 checks); the six promoted themes are built in and removed from that pack |
| Local imports | Import files, Import folder, and drag/drop files or folders anywhere on the window; directories scanned recursively on `omm-import` (multiple roots, deterministic order, symlink/junction loops skipped, depth cap 32, unreadable skipped); local durations probed by `local_audio_duration_ms` (`lofty` tags + Symphonia container probe fallback for e.g. `.mkv`) on import (`Track.duration_ms` real, seek slider works for all supported formats) and missing durations backfilled at startup by `omm-durations`; only the original path is stored — never copied/moved; supported `mp3`/`wav`/`flac`/`ogg`/`m4a`/`aac`/`aiff`/`aif`/`mp4`/`mkv` (no Opus); duplicates skipped and counts logged; completion/failure surfaced as a generic `Snapshot.notice` toast (Success with pluralized added/skipped counts; Info `Already in library: N duplicates` when only duplicates were skipped; Error with skipped counts and example paths when nothing added for unsupported/missing reasons; Info when nothing supported found) |
| Feedback & readability | Toasts top-right below the titlebar, responsive up to 560 px, wrap full text without overflow at 960 px, dismiss on click/close; kinds Success 3.2 s (check icon/accent) / Info 4.5 s (music-note icon/purple) / Warning 8 s (triangle/amber) / Error 9.5 s (distinct error glyph, separate from Warning's triangle; red border/fill) with full error text; engine `Snapshot.notice` (`seq`/`level`/`message`) plus bounded `Snapshot.recent_notices` history (latest 8) drives theme, import, YouTube, playback/preview failure and playlist/group outcome toasts once per `seq`, queued in the UI rather than overwriting a visible toast; transport error chip shows "Playback error" with full tooltip/aria label and opens the Log on click or Enter/Space; transport shows `ScrubOverride { track_id, target_ms }` while dragging/after a seek, cleared on stop/failure/track change/target reached (< 1500 ms); log dialog has padded body and wraps full lines; status ticker prefixed `Last log:` rendered by `friendly_log_line` (`info` omitted, `warn`/`error`/`debug`/`trace` shown as `Warning:`/`Error:`/`Debug:`, no raw lowercase keys; Log dialog still uppercase); transport subtitle labelled `Scene: X` or `No active scene playlist`; Shuffle/Ordered mode segment visibly disabled and non-interactive when no scene playlist is active; Help copy matches the UI (cover placeholder/showcase wording, Shuffle/Ordered + Play/Pause in the transport bar with the icon showing paused state and no separate paused toggle/badge, Install yt-dlp/Reinstall yt-dlp labels); Scenes cards show track count only; no duplicate OBS status or repeated scene/playlist labels |
| Settings drafts & optimistic updates | OBS host/port/password/source and yt-dlp drafts keep a last-synced saved-value baseline (`DraftBaseline`/`sync_draft_texts`): first sync populates all fields; later snapshots only update an unfocused draft when that field's saved value changed; focused drafts are preserved (baseline still advances), so multi-field edits survive playback/retry snapshots. Optimistic overlay: `AppState.pending_settings: Option<PendingSettings { settings, at }>` (1 s timeout) is returned by `AppState::settings()`; `update_settings(f)` composes on the current optimistic settings, normalizes, mirrors `output_device_selected = true` when `output_device` changed, stores the overlay and sends `UpdateSettings`; `set_volume`/`set_preview_volume` update it alongside `SetVolume`/`SetPreviewVolume`; UI reads (Settings tabs, transport volume, shortcuts, Help shortcuts, minimize-to-tray close decision, views/scale) use optimistic settings; clears on matching snapshot or after 1 s; rapid edits within one 200 ms poll window compose instead of overwriting |
| UI spacing & scaling | All spacing/padding/gaps/radii/control heights come from `src/ui/theme.rs` tokens (`Space`, `Radius`, `Heights`, `Widths` incl. `GROUP_INDENT` 11 for the ungrouped header indent); no raw numbers outside the tokens; item panels scale through `theme::ItemMetrics` (shared `ui/track_widgets.rs` primitives; one shared `item_scale` preset Small/Mid/Large, current schema v9) |
| Volume layering | Master volume now for OBS/playlist output; Library preview has its own persisted `preview_volume` (0.0..=1.0, default 0.5); per-scene × per-track multipliers planned as F-24 (effective = master × scene × track, each 0..=1, default 1) |
| UI layout | 4 variants offered (`OMM_UI_LAYOUT`); **V2 — Scenes first picked as default** (v1 = original sketch stays available) |
| Name | `ObsMusicManager` working title (final name later) |
| Repo | Public GitHub `Mantuoum/ObsMusicManager`, `master`; commit & push completed units; MVP done only when pushed |
| Secrets | Never in the repo: credentials only in runtime `config/settings.json`; `.gitignore` covers `/config/`, `/target/`, `/dist/`, logs; `plan.md`/`context.md` are local-only; never commit `yt-dlp.exe` or `config/covers/` |
| Licensing | Every OSS dependency and external tool listed with license in `THIRD_PARTY_NOTICES.md` + an in-app About credits **card** with grouped sections (User interface, Audio, Networking & data, External tools (not bundled)) and license pills (F-23); includes `image` (MIT OR Apache-2.0), `lofty` (MIT OR Apache-2.0), yt-dlp (Unlicense/public domain); the separate `plugin/` OBS source plugin component is GPL-2.0-or-later with its own `plugin/LICENSE` (not linked into the MIT app exe); build-time only: `winres` (MIT), `toml` (MIT/Apache-2.0); icon artwork is original (generator uses Python + Pillow, dev-time only); the About copy states the notices file lists identifiers/notices and full license texts live in each package's repository (the notices file is a summary table, not bundled texts) |
| Feature playbook | Written spec → core logic + tests → commands/events → UI + headless snapshot → docs → gates + memory check (`docs/BACKLOG.md`) |
