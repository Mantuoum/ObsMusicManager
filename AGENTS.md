# AGENTS.md — Obs Music Manager

Windows tray app (Rust, crate `obs-music-manager`): follows the OBS program scene over
obs-websocket and plays that scene's playlist into **one OBS source** — app → VB-Cable
`CABLE Input`, OBS Audio Input Capture "Scene Music" on `CABLE Output`, added to every
scene. UI is [Rune](https://github.com/anomalyco/rune) (`rune` + `rune-kit`, pinned git rev
in `Cargo.toml`).

**Read order:** `context.md` (local handoff) → `plan.md` (local current work list) →
`SPEC.md` (behaviour contract: §1 constraints/budgets, §3 architecture, §4 data model,
§5 playback rules, §6 YouTube, §7 OBS setup, §8 UI, §10 settled decisions). `context.md`
and `plan.md` are gitignored — never commit them. Post-MVP backlog, the Streamer.bot spec
and the feature playbook are in `docs/BACKLOG.md`; audio rationale in
`docs/AUDIO_ROUTING.md`.

## Commands & gotchas

- Build: `cargo build`. The first build compiles Rune from git; it takes 5–15+ minutes
  (hundreds of crates) — do not kill it early or assume it hung.
- Focused tests: `cargo test audio::`, `cargo test source::`, `cargo test obs::`,
  `cargo test core::`, `cargo test storage::`.
- Gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`
  → expect **255 lib tests** (4 ignored = live YouTube) + **`tests/mvp_flow.rs` 1 passed**
  (1 ignored = YouTube through the core) + doc tests. `mvp_flow` needs VB-Audio Virtual Cable.
  Live YouTube on demand: `cargo test --test mvp_flow -- --ignored --nocapture`,
  `cargo test --lib source:: -- --ignored --nocapture`.
- PowerShell can report exit code 1 for cargo even on success (progress on stderr). Trust
  the output, or check with `cmd /c "cargo test > nul 2>&1 & echo %ERRORLEVEL%"`.
- **Review build for the user:** `cargo build --release` (incremental ~3 min; first build
  ~10 min) then `Copy-Item target\release\obs-music-manager.exe review\obs-music-manager.exe -Force`.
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
  SPEC §8/§10 and `docs/layouts/compare.html` (previews `docs/layouts/v1..v4.png`).
- UI is verified **headlessly** (debug builds include Rune's CLI):
  `target\debug\obs-music-manager.exe --snap target\ui-main.png --size 1280x800`,
  `--tree out.json`, `--list-scenes`. Never claim UI works without a snapshot; never leave
  a GUI window/test instance running.
- Config dir: `<exe dir>/config`, overridable with `OMM_CONFIG_DIR` (tests use temp dirs).
- Windows: never delete files with shell remove commands; use Python (`os.remove`,
  `shutil.rmtree`). Don't run `cargo fmt` on the whole tree while others are editing.
- Rune reference checkout is at `C:\My files\Open code projects\temp\rune-ref` (re-clone with
  `git clone --depth 1 --branch dev https://github.com/anomalyco/rune` if missing). On this
  PC: OBS 33.0.3, VB-Audio Virtual Cable, yt-dlp on PATH, ffmpeg on PATH.

## Architecture (non-obvious parts)

- **`src/api.rs` is the only UI ↔ core boundary.** UI sends `Command` via `CoreHandle::send`
  and reads `CoreHandle::snapshot()` (`Arc<Snapshot>`, a new `Arc` per publish; `Snapshot::demo()`
  is the UI fixture). UI code must not touch audio/OBS/files directly — the only exception is
  `audio::list_output_devices()` for the device picker. Core must never depend on `ui`.
- **Threads:** Rune UI thread; core engine thread (owns all state; crossbeam `select!` over
  commands, internal events and a 250 ms tick; debounced atomic saves); `obsmm-mixer` +
  `obsmm-render` (WASAPI); one decoder thread per playing track; obs worker thread
  (obs-websocket v5, hand-rolled over blocking `tungstenite`); short-lived worker threads for
  yt-dlp resolves. The UI thread never blocks on disk/network/device work.
- **Audio contract** (`src/audio/mod.rs` doc comment is authoritative): one voice, 48 kHz
  stereo f32, decoder → bounded channel (`StreamMsg::Chunk`/`End`) → mixer → 0.15 s ring →
  WASAPI shared render on the chosen render endpoint (default = cable "CABLE Input").
  `frames_played` resets on `Play`; `TrackEnded` fires once per ended voice; `SetPaused(true)`
  outputs silence without consuming the voice; `Play` replacing a voice or `SetDevice` while
  playing emits no `TrackEnded`. Output must never fall back to speakers when a cable exists.
- **Playback rules** (`src/core/player.rs`, pure + tested): shuffle bag never repeats the
  last track first across a cycle boundary when >1 item; ordered wraps at the end; per-playlist
  `on_enter` = `fresh` (default) / `resume` / `restart`; `paused` lives in the playlist and
  survives scene switches (paused playlist stays silent when its scene returns). Scene switch:
  save position → stop old source → resolve the new scene's playlist (none/empty/paused =
  silence) → apply `on_enter`. OBS disconnect must not cut music; only a real scene change
  (re)activates.
- **Stream-only, always.** No whole-track decode, no preload cache. Local files decode
  sequentially via Symphonia; `start_ms` resume/seek = decode-and-discard. YouTube:
  yt-dlp `-g` direct audio URL streamed with Range via a custom Symphonia `MediaSource`
  (ureq 3). **Symphonia has no Opus decoder** — always request AAC/MP4
  (`bestaudio[ext=m4a]/…`), never webm/opus. yt-dlp is external (not bundled).
- **Storage** (`src/storage/`): `settings.json`, `library.json`, `playlists.json` in config
  dir, `{ "version": 1, ... }`, atomic tmp → rotate valid main to `.bak` → rename; corrupt
  main moved to `.corrupt` then `.bak` tried; normalize on load. Unique scene binding is
  enforced in storage and the engine. Schema change = bump `SCHEMA_VERSION` + load old files.
- **OBS** (`src/obs/`): worker retries with backoff on the last `Connect` config; emits
  `Connected`/`Disconnected`/`Scenes`/`CurrentScene`/`SetupResult`. `SetupSource` is
  idempotent: ensure `wasapi_input_capture` input named `source_name` with the capture
  endpoint (`CABLE Output`) id, monitor type NONE, add as scene item to every scene (OBS only
  mixes sources present in the active scene). Source is immediately sent to `current` when
  its `Scenes`/`CurrentScene` event implies a change from the last live scene.
- **UI** (`src/ui/`, Rune + rune-kit): driven solely by `Snapshot`; uses rune-kit's
  `shell::Dock` + `DockLayout` for the rearrangeable panels (Library, Scene Playlist, Scenes),
  custom titlebar with File (Settings, Help, Exit) and Docks (Reset docks, Guide) menus,
  transport bar, status bar, Settings tabs, Help guide. Five SoundDeck palette themes
  (`graphite`, `macchiato`, `mocha`, `frappe`, `latte`; source colors in
  `C:\My files\Open code projects\active\SoundDeck\review\config\themes\*.json`).
  `ui::run` keeps the window on Rune's **CPU painter** (`app.cpu_first(CpuFirst::Only)`)
  unless `RUNE_CPU_FIRST` is set — that is the ~18 MB private working set vs ~54 MB on GPU;
  don't remove it. Tray (Show/Hide, Play/Pause, Exit) + `keep_running` + close-to-tray when
  `minimize_to_tray`, single instance (`dev.obsmm.obsmusicmanager`), start-minimized. Headless
  `--scene demo*` scenes freeze on `Snapshot::demo()`; a normal run follows the live core.
  `ui/` also reads/writes `config/dock_layout.json` (the one exception to UI-never-touches-files).

## Conventions

- New feature → follow `docs/BACKLOG.md` §3 (playbook) and `SPEC.md`: backlog row → data
  (`#[serde(default)]` + normalize + version) → core logic + tests → commands/events →
  Rune UI (with headless snapshot) → settings/failure paths → docs (`SPEC.md` if behaviour
  changes, `plan.md` checkbox, README/Help) → gates + memory check.
- Fixed budgets (`SPEC.md` §1.1): hidden idle ≤ 12 MB, window idle ≤ 20 MB, streaming
  ≤ 30 MB flat. Anything that changes that must be measured and recorded.
- Settled decisions (`SPEC.md` §10) are not re-litigated: cable now + native OBS plugin
  later behind the audio sink; on-enter default `fresh` with all 3 options; paused stays
  paused; multi-select + library groups; YouTube videos + playlists expanded on add.
- One decision, one place: `playback` rules in `core/player.rs`, storage rules in `storage/`,
  types in `api.rs`, audio semantics in `audio/mod.rs`.
- **Public repo — never commit secrets.** OBS/Streamer.bot passwords and API tokens live only
  in runtime `config/settings.json` (gitignored). No real credentials in docs, tests, fixtures
  or logs. Before pushing: `git status` clean of `config/`, `.env`, logs; grep the staged diff
  for tokens. Remote: `https://github.com/Mantuoum/ObsMusicManager` (`master`); commit and push
  completed units, MVP not done until pushed.
- Licensing (F-23): when adding a dependency or external tool, list it with its license in
  `THIRD_PARTY_NOTICES.md` and the in-app About/Licenses view (Rune, rune-kit, Symphonia,
  windows, tungstenite, ureq, serde, crossbeam-channel, sha1/sha2/base64; external: yt-dlp,
  VB-Audio Virtual Cable, OBS Studio). `THIRD_PARTY_NOTICES.md` is generated from
  `cargo metadata` (`Cargo.lock`) — regenerate it when dependencies change.
- Docs split (SoundDeck style): `SPEC.md` = tracked behaviour contract; `docs/BACKLOG.md` =
  tracked post-MVP backlog (F-01..F-23) + Streamer.bot spec + playbook; `context.md` +
  `plan.md` = local, gitignored handoff/work list (never commit them).
