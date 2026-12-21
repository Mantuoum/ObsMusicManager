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
  size or library size.
- Background app: runs in the tray; single instance; optional start with Windows (off by
  default).
- OBS link: obs-websocket 5.x (built into OBS 28+), default `127.0.0.1:4455`, password
  optional; follows the **program** scene (`CurrentProgramSceneChanged`), never
  studio-mode preview.
- Audio routing (**settled**): WASAPI to the VB-Cable render endpoint `CABLE Input` → one
  OBS Audio Input Capture source `Scene Music` on `CABLE Output`, added to **every** scene
  by the app. Output MUST NOT fall back to any other endpoint when a cable endpoint exists.
  A native OBS source plugin (`F-01`) replaces the cable in Phase 2 behind the same sink.

### 1.1 Resource budgets (targets, measured before done)

| State | Private working set | CPU |
| --- | --- | --- |
| Hidden in tray, idle, OBS connected | ≤ 12 MB | ~0% |
| Window open, idle | ≤ 20 MB | ~0–1% (repaint on input / progress tick only) |
| Streaming a local file or YouTube | ≤ 30 MB, flat over hours | < 2% of one core on average |

Any change that moves a budget upward must be measured and recorded in `plan.md`.

## 2. Stack

| Layer | Choice |
| --- | --- |
| UI | Rune + rune-kit, pinned git rev in `Cargo.toml` (currently `adaf72c0`); Rune is pre-release — keep all non-UI logic Rune-free |
| Audio out | Own WASAPI module (adapted from SoundDeck, MIT): one render endpoint, shared mode, event-driven; 48 kHz stereo f32 internal; 0.15 s ring |
| Decoding | Symphonia 0.6 streaming (`MediaSourceStream`); features: aac, adpcm, aiff, alac, flac, isomp4, mkv, mp3, ogg, pcm, vorbis, wav. **No Opus decoder.** |
| HTTP | `ureq` 3 with Range support behind a custom Symphonia `MediaSource` |
| YouTube | external `yt-dlp` (configured path → `<exe>/yt-dlp.exe` → PATH); metadata + playlist expansion + direct audio URL; never bundled |
| OBS | hand-rolled obs-websocket v5 over blocking `tungstenite`, one worker thread, reconnect with backoff |
| Storage | versioned JSON in `config/`: `settings.json`, `library.json`, `playlists.json`; atomic tmp → bak → rename |

## 3. Architecture

```
UI thread (Rune)  ── Command ──►  core engine thread (owns all state)  ──►  obs worker thread
      ▲                                  │    │    │
      └──────── Snapshot (Arc) ◄─────────┘    │    └── yt-dlp resolver threads
                                             ▼
                        decoder thread ──bounded channel──► mixer ──ring──► WASAPI render thread ──► CABLE Input
```

- **`src/api.rs` is the only UI ↔ core boundary.** UI sends `Command` via
  `CoreHandle::send`, reads `CoreHandle::snapshot()` (`Arc<Snapshot>`, a new `Arc` per
  publish). Core never depends on `ui`. UI never performs disk/network/device work
  (only `audio::list_output_devices()` for the Settings device picker).
- The UI thread MUST NOT block on disk, network, yt-dlp or device calls.
- Core engine thread owns library, playlists, settings, runtime state; uses one crossbeam
  `select!` over commands, internal events and a 250 ms tick; publishes a snapshot after
  every change and every 250 ms while playing; saves debounced (~500 ms).
- Decoder → mixer channel is bounded (8 chunks × 1024 frames); the decoder blocks when
  full; the mixer pulls at device pace. Back-pressure is the memory bound.
- Audio semantics (`src/audio/mod.rs` doc comment is authoritative): one voice; `Play`
  replaces the current voice without emitting `TrackEnded`; `TrackEnded` fires exactly once
  per voice that ends (stream `End` drained, `Stop` fade done, device lost); `SetPaused(true)`
  outputs silence without consuming the voice; `frames_played` resets on `Play`;
  `DeviceStarted { name }` names the device in use; device failure emits `DeviceError` and
  `TrackEnded` if a voice was active, then idles until the next `Play`/`SetDevice`.
- Source thread (`src/source/`): `spawn_stream(input, start_ms, events)` → bounded(8)
  `StreamMsg::{Chunk, End}`; failure sends `SourceEvent::Failed` then `End`; dropping the
  receiver stops the thread. `start_ms` skips decoded frames (resume/seek).
- OBS worker (`src/obs/`): `Connect(config)` starts a retry loop (0.5→8 s backoff) until a
  new `Connect`/`Disconnect`/`Shutdown`; emits `Connected`, `Disconnected`, `Scenes`,
  `CurrentScene`, `SetupResult`. Never logs the password.

## 4. Data model & storage

```jsonc
// library.json
{ "version": 1,
  "tracks": [
    { "id": 12, "kind": "local", "path": "D:/Music/song.mp3",
      "title": "song", "duration_ms": 214000, "group_id": 1 },
    { "id": 13, "kind": "youtube", "url": "https://www.youtube.com/watch?v=...",
      "title": "Resolved title", "channel": "...", "duration_ms": 203000, "group_id": null }
  ],
  "groups": [ { "id": 1, "name": "Lo-fi", "collapsed": false } ] }

// playlists.json
{ "version": 1, "playlists": [
  { "id": 3, "name": "Chill", "scene": "Just Chatting", "mode": "shuffle",
    "on_enter": "fresh", "items": [12, 13, 7], "paused": false }
] }
```

- Track kinds: `local` (path reference, file never copied/moved/deleted) or `youtube`
  (URL). A track may belong to any number of playlists; a playlist belongs to at most one
  scene; each scene has at most one playlist. Duplicate track ids in one playlist are
  refused; duplicates in the library are refused by normalized path (lower-case,
  forward slashes) or exact URL.
- **Library groups** (settled, in MVP): Discord-style folders for the library only. A
  track is in at most one group; groups never affect playlists. Deleting a group unassigns
  its tracks.
- Scene bindings are unique (assigning clears the scene from any other playlist). A binding
  whose scene no longer exists is kept and shown as missing.
- Runtime-only per playlist (not persisted): shuffle bag, last played, cursor, history,
  saved resume position.
- `settings.json`: OBS host/port/password/source name; output device id + name; volume
  (0..=1, default 0.8); `default_on_enter`; theme; `minimize_to_tray`; `start_minimized`;
  yt-dlp path. Normalized on every load (clamp volume, non-empty host/source/theme, ports).
- Storage rules: `{ "version": 1, ... }`; atomic write (`<file>.tmp`, rotate a *valid* main
  to `.bak`, rename; one retry); load tolerates missing file and UTF-8 BOM; corrupt main
  moved to `.corrupt` (numbered) then `.bak` tried, else defaults; normalize on load.
  Schema change = bump version + load old files.
- Config dir may contain credentials and is gitignored: never commit, never log secrets.

## 5. Playback rules

- **Shuffle**: per-playlist bag of items; pop front; when empty, reshuffle (Fisher–Yates)
  with the just-played track kept out of the first slot when >1 item. Every playable item
  plays once per cycle; never the same track twice in a row across a cycle boundary unless
  it is the only item. Single-item playlist repeats it.
- **Ordered**: list order, wrapping from last to first.
- **Mode** is per playlist and toggleable live; toggling keeps the current track playing
  and rebuilds upcoming picks.
- **Pause** is per playlist (`paused`) and persists: a paused playlist stays silent when
  its scene becomes active again until unpaused. Pausing holds the voice (decoder blocked,
  no frames consumed); resuming continues.
- **On scene enter** (`on_enter`, per playlist; global default `Settings.default_on_enter`,
  default **fresh**):
  - `fresh`: start the next picked track (next in order / next from the bag) at 0.
  - `resume`: continue the saved track at its saved position (reopen + skip); if none
    valid, behave like `fresh`.
  - `restart`: reset the runtime (bag, cursor, saved) and start from the top / fresh bag.
- **Scene switch** (only when the program scene actually changes): save the current
  playlist's position → stop the old source/audio → resolve the new scene's playlist.
  None / empty / all unplayable / paused → silence. Otherwise apply `on_enter`.
- **Unplayable items**: missing local files and failed YouTube resolves/streams are
  skipped with a log line. Failures have a bounded skip limit per activation so an
  all-failing playlist stops instead of looping. A playlist with nothing playable is silent.
- **OBS disconnect**: keep playing; reconnect; reactivate only if the program scene differs
  from the last live scene. Duplicate `Scenes`/`CurrentScene` reports for the same scene are
  ignored.
- **Manual transport** (`Next`, `Prev`, `Stop`, `TogglePause`, `Seek`): explicit user play
  intent (Next/Prev/Seek/unpause) clears `paused` for the active playlist. `Next` while
  stopped starts the playlist; `Prev` restarts the current track when past 3 s, otherwise
  steps back. `Seek` restarts the current source at the offset, preserving paused state.
- **Library edits** while playing: removing the playing track stops it and advances/stops;
  adding/removing/moving other items never interrupts the current track.

## 6. YouTube

- `AddYoutubeUrl(url)`: runs `yt-dlp` on a worker thread (UI stays responsive; shows a job).
  - Single video URL → one `youtube` track with resolved title, channel, duration.
  - Playlist URL → `--flat-playlist` expansion into one track per video at add time (cap
    300), duplicates skipped (exact URL), summary logged.
  - Errors surface as a readable message in the log; no panic, no blocking of the engine.
- Playback: resolve a direct audio URL at play time (URLs expire) and stream it with Range
  requests. Format MUST be AAC/MP4 (`bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/…`) because
  the build has no Opus decoder. If direct-URL streaming cannot work reliably, piping
  `yt-dlp -o -` stdout through a non-seekable `MediaSource` is acceptable; memory stays flat.

## 7. OBS source setup

- "Set up OBS source" (`SetupSource`) is idempotent: ensure a `wasapi_input_capture` input
  named `settings.obs_source_name` exists (create it if absent) with `device_id` set to the
  `CABLE Output` capture endpoint id (from `audio::find_capture_device`), set its monitor
  type to `OBS_MONITORING_TYPE_NONE`, and add it as an enabled scene item to **every**
  scene (OBS only mixes sources present in the active scene). Existing items and "already
  exists" errors are treated as success. Result message goes to `obs.setup_message` + log.
- OBS config change (host/port/password/source name) triggers a fresh `Connect`.

## 8. UI requirements

- SoundDeck-like dark, compact styling; five SoundDeck palette themes (`graphite`,
  `macchiato`, `mocha`, `frappe`, `latte`), default `graphite`. Theme persists in settings.
- Custom titlebar/top bar: `File` menu → Settings, Help, Exit; `Docks` menu → Reset docks,
  Guide; window minimize/maximize/close. (A plain window with an in-app top bar is an
  acceptable fallback if custom chrome blocks the MVP.)
- **Dock workspace** (rune-kit `Dock` + `DockLayout`): panels **Library**, **Scene
  Playlist**, **Scenes**; panes can be dragged to redock/split; each pane header has a
  maximize/restore button; layout persists to `config/dock_layout.json`; **Reset docks**
  restores the default layout. Default layout (picked 2026-12-21): **V2 — Scenes first**
  (Scenes 22% · Scene Playlist 46% · Library 32%); v1 (sketch), v3 and v4 stay selectable
  via `OMM_UI_LAYOUT=v1..v4`.
- **Library panel**: search; Import files (native multi-file dialog / drop); Add URL
  (inline YouTube URL field); groups as collapsible sections with rename/delete + an
  Ungrouped section; "New group" from selection; multi-select (click, Ctrl+click,
  Shift+click range, plus explicit checkboxes if modifiers are unreliable); selected
  count footer; per-row actions: add to playlist, remove from library; kind tag (YT/file),
  duration, playing indicator.
- **Scene Playlist panel** (edits the selected scene's playlist; default = live scene):
  create playlist for scene if none; rename; delete; pause toggle; shuffle/ordered toggle;
  per-playlist on-enter selector (Fresh / Resume / Restart); item list with remove and
  reorder (move up/down minimum, drag preferred) and playing indicator; "Add selected (N)"
  from library; LIVE badge when it is the active scene's playlist.
- **Scenes panel**: OBS connection indicator; scene list with bound playlist name
  ("No music" when none); live scene highlighting; selected scene outline; click selects
  for editing; assign/unassign/create playlist actions.
- **Transport bar**: current title + scene/playlist, progress (seek when duration known)
  + elapsed/total, shuffle/ordered toggle, prev / play-pause / stop / next, volume slider,
  error chip when `playback.last_error` is set.
- **Status bar**: OBS status, current scene, audio device + health, active jobs, last log
  line, Log button (overlay with last ~200 lines), Settings button.
- **Settings**: tabs OBS (host, port, masked password, source name, status, Reconnect,
  Refresh scenes, Set up OBS source + result, setup hints), Audio (output device picker
  from `audio::list_output_devices` + Windows default, refresh, volume, routing note),
  Playback (default on-enter), Appearance (theme picker), Window (tray/start toggles),
  About (version, repo, licenses). Changes apply via `UpdateSettings`/`SetVolume`.
- **Help/Guide**: OBS WebSocket setup, cable routing + OBS Monitor instructions, adding
  music (files + YouTube/yt-dlp), playlists & scenes, groups/multi-select, docks usage.
- **Tray** (if feasible in Rune): show/hide + quit; close-to-tray when `minimize_to_tray`.
- Headless verification is mandatory for UI work: `--snap` PNGs + `--tree` checks from
  debug builds; never claim a UI feature works without a snapshot/manual check.

## 9. Post-MVP

See `docs/BACKLOG.md`: F-01 native OBS source plugin, F-12/F-13 Streamer.bot integration
+ local control HTTP API, and the rest. Feature work follows the playbook in that file.

## 10. Settled decisions (do not re-litigate)

| Decision | Detail |
| --- | --- |
| Audio transport | VB-Cable for the MVP; native OBS source plugin afterwards (F-01) behind the audio sink |
| On scene enter | Per-playlist option with all three choices; default = fresh track |
| Paused playlist | Stays paused across scene switches until the user unpauses |
| Group select | Multi-select **and** Discord-style library groups, both in MVP |
| YouTube URLs | Single videos and playlist URLs (playlists expand at add time) |
| UI layout | 4 variants offered (`OMM_UI_LAYOUT`); **V2 — Scenes first picked as default** (v1 = original sketch stays available) |
| Name | `ObsMusicManager` working title (final name later) |
| Repo | Public GitHub `Mantuoum/ObsMusicManager`, `master`; commit & push completed units; MVP done only when pushed |
| Secrets | Never in the repo: credentials only in runtime `config/settings.json`; `.gitignore` covers `/config/`, `/target/`, `/dist/`, logs; `plan.md`/`context.md` are local-only |
| Licensing | Every OSS dependency and external tool listed with license in `THIRD_PARTY_NOTICES.md` + in-app view (F-23) |
| Feature playbook | Written spec → core logic + tests → commands/events → UI + headless snapshot → docs → gates + memory check (`docs/BACKLOG.md`) |
