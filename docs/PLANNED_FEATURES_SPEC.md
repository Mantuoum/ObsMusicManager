# Planned Features — Implementation Spec (DRAFT v2 for confirmation)

**Status:** DRAFT v2 — awaiting final user confirmation. Feature code has NOT started.
**Baseline:** `HEAD c58019b` (Obs Music Manager MVP; schema v6).
**Decision source:** user answers dated 2026-12-22. This file is the proposed implementation contract; shipped `SPEC.md` remains authoritative until features land.

---

## 1. Feature selection (per user)

### Selected for the next implementation batch
1. **F-01 — Native OBS plugin integration, Phases 1–4** (manual install/upgrade button; no auto-install detection)
2. **F-24 — Per-track + per-scene volume** (master × scene × track; popover/menu-style controls with an easy-to-find UX)
3. **F-06 — Relink moved local files** (merge/remove duplicate if relink target already exists) *(confirm inclusion)*
4. **F-07 — Rename track title shown in the library only** (no artist editing, no audio-file metadata writes)
5. **F-15 — OBS source self-check** (obvious warning when the route's source is missing/detached/disabled)
6. **F-17 — YouTube network/buffer tuning** (Simple mode default with three presets; Advanced mode toggle reveals all controls)
7. **F-19 — Backup/restore bundle** (includes custom themes; restore supports Replace and Merge)
8. **F-22 — Optional update check** *(confirm inclusion)*

### Deferred / planned, not implemented in this batch
- **F-08 — Manual "Play next" queue** — keep planned; do not rush into this batch.
- **Future widget feature (replaces F-10):** OBS now-playing **widget integration** — app hosts
  a script/webpage served for an OBS Browser Source overlay (instead of a now-playing text
  file). Save as a future planned item; do not implement F-10 or the widget now.
- **F-21 — Accessibility audit** — parked until after the first public release / app matures.
- **F-02 leftover gapless/pre-open chaining** — not in this batch.
- Replay-gain analysis/auto-normalization — future.

### Excluded / parked from this batch (not now)
- **F-12 Streamer.bot integration** — ignore for now.
- **F-13 Local control API** — ignore for now (paired with F-12).
- **F-20 Streamer.bot / OBS event-driven playlist switching** — ignore for now.
- **F-04 Scene override / pin playlist** — ignore for now.
- **F-05 Playlist import/export (M3U/M3U8/JSON)** — ignore for now.
- **F-10 Now-playing text file** — scrapped; replaced by the future OBS widget idea above.
- **F-18 Diagnostics export** — not wanted yet; park.
- **F-21 Accessibility audit** — parked until later (see deferred).
- Already delivered: F-02 crossfades, F-03 global hotkeys/media keys, F-09 superseded,
  F-11 groups, F-14 custom themes, F-16 YouTube playlist URLs, F-23 notices, F-25 item scale,
  F-01 Phase 0 proof.

### Data/schema approach
- One consolidated **schema v7** for all selected feature fields (serde defaults, normalize/clamp,
  v1–v6 load tests); no per-feature intermediate schema bumps.
- No new dependencies unless unavoidable; licensing notices updated if any tool is added.

---

## 2. F-01 — Native OBS plugin integration (Phases 1–4)

Authoritative detailed protocol/architecture: `docs/BACKLOG.md` §5. Changes from draft v1:
- **No automatic detection-triggered install/update.** The app never installs/updates the plugin
  merely because it detects OBS, starts up, changes route, or sees an old handshake.
- **Manual button in Settings → OBS:** **Install / Upgrade plugin for OBS** (single explicit
  action). Only clicking that button triggers the automatic setup sequence:
  discovery/validation of OBS, staging the bundled payload, install/update + owned legacy
  cleanup, UAC helper if needed, running-OBS handling/restart as required (see open question
  on automatic vs confirm restart), and final status/verification.
- **Plugin version:** keep `PLUGIN_VERSION = "0.1.0"` and app expected plugin version `0.1.0`
  (protocol 1). Spoken HELLO version remains the source of truth; **no SHA-256/manifest/hash
  checks**.
- **Release packaging (confirmed):** release folder + zip(s); **no MSI**. Main app release
  payload includes `obs-music-manager.exe`; plugin payload folder `plugin\` contains
  `obs-music-manager.dll`, `LICENSE`, `README.txt` (GPL-2.0-or-later separate from MIT app).
- **VB-Cable default/fallback:** `audio_route = cable` default; explicit plugin route; no silent
  fallback to cable or default speakers; never close OBS while streaming/recording; UAC helper
  (`--plugin-helper`) validated args/roots for ProgramData; never commit DLLs/config/secrets.

### Phase 1 — AudioSink + Rust pipe server
- `src/plugin/{mod.rs, protocol.rs, server.rs, tests.rs}`: named-pipe server
  `\\.\pipe\obs-music-manager-audio-v1` (current-user DACL, `PIPE_REJECT_REMOTE_CLIENTS`, single
  active client), app-first handshake sending app HELLO first, spoken plugin
  `plugin_version`/`protocol`/`obs_version` parsing + version policy (equal current; older
  outdated/no audio; newer protocol-1 compatible; incompatible protocol refused; no down/upgrade
  automatic action), credits, bounded 3-packet outbound queue (drop oldest, local credit return),
  reader/writer threads, 3 s liveness timeout, PING 1 Hz/PONG, reconnect/repost pipe,
  `LinkHandle::offer_audio` non-blocking, `PluginEvent` → `InternalEvent::Plugin` pump.
- `src/audio/{sink.rs, plugin_sink.rs, mixer.rs, mod.rs}` + `wasapi.rs` as `CableSink`:
  exclusive sink supervision, `AudioCommand::SetRoute(AudioRoute)` stops/joins old sink, clears
  ring, starts new sink, drops active/pending voice silently (no TrackEnded/DeviceError); plugin
  pump = pure 48 kHz stereo f32 100 Hz/480-frame schedule (high-res waitable timer, idle sends
  nothing, zero-pad short read, never blocks); label `"OBS source plugin (direct)"`; link loss
  never stops playback / no auto-route switch; cable device remembered while on plugin route.
- Engine: `plugin::spawn()` always-on listener (confirm); `Command::SetAudioRoute { route }`
  persists; if playing/paused restart current track at saved `audio.position_ms()` with no
  playlist state change/no TrackEnded/no crossfade; same-route no-op. Settings fields
  `audio_route`, `obs_install_path`, `plugin_auto_install`? **No auto-install setting needed under
  the manual-button model** (remove from schema; ask confirm); `Snapshot.plugin_link`
  (`PluginLinkView` state/version/protocol/obs version/detail/stats).
- C++ plugin: keep `plugin/` Phase 0 source/protocol v1; align version constant 0.1.0; host
  tests/CTest/CI remain; add real plugin pipe/state test coverage as feasible.

### Phase 2 — OBS setup + route UI
- `ObsCommand::SetupSource { route }`: cable path unchanged; plugin path checks
  `GetInputKindList` for unversioned `obs_music_manager_source`, reuses existing plugin input
  (prefer exact derived name else sorted) or creates `"<cable source name> (Direct)"` (default
  `Scene Music (Direct)`) in current scene, wrong-kind collision error, monitor NONE best effort,
  ensures enabled scene item in every scene via existing create/re-enable logic, never touches
  cable input, actionable missing-plugin error with install instructions/restart, no scene
  modifications on failure.
- Settings → OBS:
  - Audio route control: **VB-Cable (default)** / **OBS plugin (direct)** immediate persist.
  - **Install / Upgrade plugin for OBS** manual button + status/progress (missing/current/
    outdated/newer compatible/incompatible/restart required/needs elevation/OBS unsupported/
    error), optional Uninstall explicit confirm, detected OBS path/version/kind, **Choose OBS
    folder…** for portable/custom OBS (persisted `obs_install_path`, inline invalid error).
  - Plugin link status/statistics from `Snapshot.plugin_link`.
  - Setup button targets route selected at click time; result messages name route.
- Settings → Audio: note device picker applies to VB-Cable route only.
- Help: new "OBS plugin (direct audio)" section (manual install/upgrade button, UAC, restart
  behavior, portable OBS folder, manual fallback, uninstall, cable default, source setup).
- Demo fixtures + headless snapshots/trees + UI smoke for plugin route/link/install states.

### Phase 3 — Bundled payload + manual installer + packaging
- `src/plugin/install.rs` worker (`omm-plugin-install`, single-flight, all registry/process/FS
  on worker; engine only settings/views):
  - OBS discovery: running `obs64.exe` image path, registry (HKLM/WOW6432/HKCU OBS Studio),
    default `%ProgramFiles%\obs-studio\bin\64bit\obs64.exe`, persisted `obs_install_path`;
    validate path/obs64.exe/version ≥33; classify Regular (ProgramData plugin store) vs Portable
    (`<obs folder>\plugins\obs-music-manager\`); optional folder picker path validation.
  - Legacy cleanup: exact app-owned names only across current + legacy roots; never other
    plugins/OBS config/scenes.
  - Payload: bundled `plugin\` beside exe (DLL/LICENSE/README.txt); expected version 0.1.0 +
    protocol 1 compiled in; no hash/manifest; missing payload error no writes.
  - Apply: stage under `config/plugin-staging/0.1.0/` when OBS running; never replace loaded DLL
    in place/never force kill; if OBS running: install non-loaded new files if possible / mark
    RestartRequired; if streaming/recording: defer, no prompt/close/apply; if disconnected: no
    auto-close, mark restart required. When OBS closed or after consented/authorized graceful
    restart: temp files in target → backup owned files `*.old-<ts>` → move new into place →
    remove backup/legacy → rollback restores backup on any failure. Uninstall explicit confirmed
    removes owned target/legacy/staging only; idempotent.
  - Graceful restart: WM_CLOSE to OBS main window, wait ~15 s for exit, abort without killing on
    timeout, relaunch same exe path (command line preserved when readable); verify next handshake.
  - UAC helper `--plugin-helper <install|upgrade|uninstall> <obs-folder> <payload-dir>` early
    dispatch in main/lib before single-instance/UI; validate op/payload/roots/normalized paths,
    same apply; app re-scans files + verifies handshake; UAC cancel → NeedsElevation.
  - Manual button flow: **only clicking Install / Upgrade plugin** invokes discovery/install/
    update. No auto-trigger on startup/detection/route change/old handshake.
- Settings → OBS install block + states + snapshots per Phase 2; docs/licenses/about update.
- Release packaging: script/CI builds app release exe + plugin DLL, assembles release folder/zip
  (`obs-music-manager.exe` + plugin payload folder) and standalone plugin zip.

### Phase 4 — E2E, soak, budgets
- E2E matrix §5.11 on OBS 33.0.3 (clean manual button install into ProgramData, portable folder,
  running/streaming guards, upgrade/rollback/cleanup, plugin route recording with cable/default
  silent, scene/crossfade/pause/seek/YouTube behavior, reconnect, uninstall, uninstall leaves OBS
  untouched), ~1 h soak, latency/memory/CPU measurements recorded and budgets §1.1 verified, docs
  updated, all gates green.

**F-01 open confirmation points:** (see questions) automatic graceful OBS restart inside button
click vs extra confirm; always-on listener; route switch restart-at-position; optional Uninstall
button / choose OBS folder retained; remove `plugin_auto_install` setting.

---

## 3. F-24 — Per-track + per-scene volume

- **Data (schema v7):** `Track.volume: f32` default 1.0 clamp finite 0..=1 in normalize
  (`library.json`); `Playlist.volume: f32` default 1.0 clamp finite 0..=1 (`playlists.json`);
  deleting/re-adding resets 1.0.
- **Mix:** effective gain = master (`settings.volume`) × scene (`Playlist.volume`) × track
  (`Track.volume`). Mixer retains master; core sends per-voice gain via
  `AudioCommand::SetVoiceGain(f32)` (or Play/Transition gain) + multiplier; gain ramps over one
  5 ms chunk without restarting voice or emitting TrackEnded; 0 = silent but timeline advances;
  incoming/outgoing voices keep own gain across crossfades; pause/resume/seek/device switch keep
  gains.
- **Commands/state:** `Command::SetTrackVolume { track_id, volume }`,
  `Command::SetPlaylistVolume { playlist_id, volume }`; core clamps/ignores non-finite, updates
  active voice gain if affected, publishes snapshot, debounced save. Snapshot exposes track and
  playlist volumes + active effective gain.
- **UX (proposed discoverable popover design):** a visible compact **speaker icon + percentage**
  button on every Library row/card and Scene Playlist row/card (near existing row metadata/actions,
  always visible at normal scales, dimmed when at 100% but still clickable; keyboard reachable).
  Clicking/Enter opens a small **popover slider** (0–100% + numeric percentage + Reset to 100%)
  anchored to the control; click-outside/Esc closes. Scene Playlist header gets a visible **scene
  gain** speaker/percentage button opening the same popover for that playlist's volume. Master
  volume remains in transport bar and Settings → Audio. All controls use theme tokens, accessible
  labels/values, no hidden-only hover requirement.
- **Tests:** v6→v7 migration + clamp, pure gain math (zero/non-finite), mixer ramp/no TrackEnded,
  engine commands/active voice update, UI popover snapshots/tree/smoke List & Box.

---

## 4. F-06 — Relink moved local files

- Keep duplicate skip at import (normalized path / YouTube URL; existing notices).
- Library local-track action **Relink…** (item menu, also offered from missing-file failure
  notice/log guidance if feasible): native file picker selects replacement existing audio file
  (supported extensions); UI sends path to core; core updates track path, probes duration, clears
  cached cover for old prefix if unshared, retains track id so playlists/history keep working.
- **Confirmed:** if chosen file already belongs to another library track (same normalized path),
  **merge/remove duplicate** — keep the existing target track, fold playlist references/group?
  from relinked track into target and remove old duplicate entry (confirm details in spec review:
  proposed redirect playlist items to target track preserving order/duplicates cleaned, move
  group if target ungrouped, drop old track/cover cache); show clear summary toast.
- Invalid/missing/non-audio path error toast; no file move/copy/delete.
- Tests: relink updates path/duration/cover invalidation; duplicate merge updates playlists and
  removes old track; UI menu/snapshot/smoke key.

---

## 5. F-07 — Track title rename (display only)

- **Data (schema v7):** `Track.title_override: Option<String>` default None; trimmed blank →
  None; no artist override; no file tags or audio files modified.
- Display title everywhere (Library, Scene Playlist, transport now-playing, Help/notifications,
  app search/filter? search matches displayed title + source metadata) uses override when
  present else existing derived title; reset-to-auto clears override.
- UI: Library/Scene Playlist item menu **Rename title…** opens inline/dialog edit prefilled with
  current displayed title; Save updates `Command::SetTrackTitleOverride { track_id, title }`
  (or metadata command); Esc cancels; keyboard accessible, no inline focus trap.
- Core snapshot/library changes, debounced save; deleted track drops override; duplicate/re-add
  starts fresh.
- Tests: storage normalize/migration, display/search/playlist/nauto names update, UI edit
  snapshot/keyboard.

---

## 6. F-15 — OBS source self-check

- Event-driven re-check (OBS connect/reconnect, scene list/current scene changes, scene
  collection change, source setup result, settings source name/route changes; no poll loop) on
  worker/engine; never edits scenes automatically.
- Checks per active route:
  - Cable: OBS input named `settings.obs_source_name` kind `wasapi_input_capture` configured to
    expected CABLE Output capture endpoint where known; enabled scene item present in every scene.
  - Plugin: input kind `obs_music_manager_source` exists; enabled scene item present in every
    scene.
- Results exposed in snapshot (`source_check` ok/missing/detached/disabled scenes + detail) and
  as deduplicated Warning notice/log on state change only (clears when fixed). UI shows a clear
  warning indicator (status chip/banner with tooltip, action to open Settings → OBS / run setup)
  and no false warning when OBS offline/not configured.
- Tests: mock OBS worker responses for missing/disabled/detached/ok; engine dedup notices; UI
  snapshot warning/clear.

---

## 7. F-17 — Network / buffer tuning

- Settings → YouTube gains a **Network tuning** section with a **Simple / Advanced** toggle;
  default = Simple; Advanced controls hidden in Simple mode.
- **Simple presets (default Balanced):**
  - **Low latency:** smallest HTTP media buffer + smallest bounded stream channel capacity,
    shorter yt-dlp socket timeout/retries (fast start, less tolerance).
  - **Balanced (default):** matches current/default behaviour (HTTP buffer 64 KB, channel 8
    chunks, yt-dlp `--socket-timeout 20`, retries current default).
  - **Stable:** larger HTTP media buffer + larger bounded stream channel capacity, longer socket
    timeout, more retries (more tolerance, slightly more memory/latency, still bounded).
- **Advanced controls:** HTTP media buffer (KB, bounded range), bounded stream channel chunks
  (bounded range), yt-dlp socket timeout (seconds), yt-dlp retries; all persisted in schema v7
  settings; defaults reproduce current behaviour; changing applies to new stream/source starts
  (no restart of current playback necessary unless user plays next).
- Exact preset values/ranges finalized in this spec (proposed in questions/summary); no arbitrary
  freeform yt-dlp args. Tests for settings clamp/normalize, yt-dlp args, HTTP/channel capacity
  wiring, bounded memory; docs explain tradeoff.

---

## 8. F-19 — Backup / restore bundle

- **Bundle:** single JSON file (versioned bundle format + schema v7) containing **settings,
  library, playlists, and custom themes**; no audio files copied/moved; local paths/YouTube URLs
  remain references; missing files reported on restore.
- **UI:** Settings → About or a General/Data area: **Export backup…** and **Restore backup…**
  using native file dialogs; restore validation preview/summary + confirmation.
- **Restore modes (confirmed):**
  - **Replace all** — after confirmation, replaces settings/library/playlists/themes with bundle
    contents (normalized/migrated to current schema); atomic writes + rollback on failure; app
    state reloads/publishes; invalid/corrupt/future bundle rejected without changing current
    state.
  - **Merge** — merge library (dedupe by normalized path/URL, preserve existing ids where
    possible, add missing), merge groups/overrides/volumes, merge playlists per scene/order
    rules, merge custom themes by id (conflict policy confirm), merge settings? (see question:
    merge non-destructive data vs settings only keep current / overlay from bundle).
- **Export** includes current auto-saved state; sensitive fields? (OBS password/Streamer.bot/
  API tokens—F-12/13 excluded, so only OBS password; should backup include OBS password? likely
  yes portable backup of local settings, warn plain text local; or exclude secrets? ask/define in
  spec confirmation). Use confirmation.
- Tests: round-trip export/import replace & merge, corrupt/future bundle rejection, unresolved
  files warning, themes/groups/playlists merge, atomic rollback.

---

## 9. F-22 — Optional update check

- **Off by default** (`settings.auto_update_check = false`). When enabled, bounded background
  check of GitHub Releases latest API (`Mantuoum/ObsMusicManager`) at app startup + manual
  **Check for updates** button in Settings → About; compare app semver; if newer show persistent
  status/notice with release version + **Open release page** (browser external); no auto-download,
  no telemetry; failures logged silently/once; zero network when disabled.
- Tests: semver comparison, mock HTTP release JSON, disabled means no request, UI state/snapshot.

---

## 10. Parked / future notes (do not implement now)

- **Future OBS now-playing widget (replaces F-10 now-playing text file):** user plans a whole
  widget integration where the app hosts a script/webpage accessible by OBS as a Browser Source
  overlay for the now-playing widget. Keep as future backlog idea; F-10 scrapped.
- **F-08 manual Play next queue:** planned, deferred to a later batch.
- **F-04 scene override, F-05 import/export, F-12/F-13/F-20 Streamer.bot/local API, F-18
  diagnostics, F-21 accessibility audit:** not in this batch (parked for later).
- F-02 gapless/pre-open chaining: future.

---

## 11. Open confirmation points for user
1. **Selected list confirmation:** F-01, F-24, F-06, F-07 (title-only), F-15, F-17, F-19, F-22;
   deferred/parked as listed.
2. **F-01 button behavior:** does one click on **Install / Upgrade plugin for OBS** automatically
   gracefully close/restart idle OBS as part of the click (still deferring while streaming/
   recording), or should it install/stage and then ask for a separate "Restart OBS now" click?
   Also confirm always-on pipe listener, route switch restart-at-position, optional Choose OBS
   folder/Uninstall, and removing `plugin_auto_install` setting.
3. **F-24 UX confirmation:** visible speaker-icon + percentage button on every Library/Scene
   Playlist item + Scene Playlist header opening a slider popover with % + reset.
4. **F-06 relink duplicate merge details:** redirect playlists to target track / remove duplicate
   entry / move group if target ungrouped.
5. **F-19 backup details:** include OBS password in local backup? (recommended yes, export file
   contains config secrets—warn; or exclude?); merge settings keep current vs overlay bundle
   settings; custom theme id conflict keep existing vs overwrite.
6. **F-17 exact presets/controls:** proposed ranges/values in spec (Low latency buffer 32 KB /
   channel 4 / socket 10 s / retries 1; Balanced 64 KB / 8 / 20 s / default retries; Stable
   256 KB / 16 / 30 s / retries 5; Advanced ranges buffer 16–1024 KB, channel 2–32, timeout
   5–120 s, retries 0–10) — confirm or adjust.
7. **F-22 inclusion** confirm.
8. **Release 0.1.0:** wait for user README rewrite before tagging? tag name `v0.1.0`?
   release assets (app zip only vs also standalone Phase 0 plugin zip)?
