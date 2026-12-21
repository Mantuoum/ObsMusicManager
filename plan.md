# plan.md — Obs Music Manager

Working title **Obs Music Manager**; folder `active/ObsMusicManager/`.
This file is the single source of truth for **what gets built next** (milestones), **what
comes after** (feature backlog), and **how any new feature is added** (the feature path
in §8). Update the checkboxes and the backlog as work lands.

- Audio transport options and the recommendation: [`docs/AUDIO_ROUTING.md`](docs/AUDIO_ROUTING.md)
- Decisions marked **[open]** in §10 are waiting on the user; everything else is the
  current proposal.

---

## 1. Fixed constraints

- Windows 10/11, 64-bit. Rust. No webview, no Electron, no database, no service.
- Portable: `config/` sits beside the executable (SoundDeck convention).
- **Stream-only audio.** Every track — local file or YouTube URL — is decoded as it
  plays from disk or network through a small bounded buffer. No whole-file decode, no
  preload cache, no track ever held in RAM. Memory is flat regardless of track length,
  file size, or library size.
- Background app: close/minimize to the system tray, single instance, optional start
  with Windows (off by default).
- OBS link: obs-websocket 5.x (built into OBS 28+), default `127.0.0.1:4455`, follows
  the **program** scene (`CurrentProgramSceneChanged`), not studio-mode preview.
- Audio transport: WASAPI to VB-Cable `CABLE Input` → one OBS Audio Input Capture
  source `Scene Music` on `CABLE Output`, added to **every** scene by the app. Behind
  an `AudioSink` trait so a native OBS source plugin can replace the cable later.

### Resource budgets (targets, measured before "done")

| State | Private working set | CPU |
| --- | --- | --- |
| Hidden in tray, idle, OBS connected | ≤ 12 MB | ~0% |
| Window open, idle | ≤ 20 MB | ~0–1% (repaint on input / progress tick only) |
| Streaming a local file or YouTube | ≤ 30 MB, flat over hours | < 2% of one core on average |

Reference: Rune's own floor benchmark (`examples/hello-floor`) measures ~9.5 MB with
its CPU-first renderer (`RUNE_CPU_FIRST=only`) and ~22 MB on an integrated GPU. The
rest of the budget is WASAPI + Symphonia + the HTTP stack. Any feature that moves a
budget upward must say so in its plan entry.

## 2. Stack

| Layer | Choice | Why |
| --- | --- | --- |
| UI | [Rune](https://github.com/anomalyco/rune) pinned to a `dev` rev (`61ef4903`) | Suggested by the user; lowest measured memory; `rune-kit` ships a `Dock` (split tree, drag-redock, drop previews, maximize pane), `TabStrip`, `SplitPane`, `Menu`, `Select`, `Switch`, `Slider`, `TextInput`, `Table`, `Tree`, virtual rows; tray, single instance, launch-at-login, file dialogs, file drops; headless `--snap`/`--tree`/`--script` tooling. Pre-release: pin the rev and keep all non-UI logic Rune-free. |
| Audio out | Small WASAPI module adapted from SoundDeck (MIT, same author): one render endpoint, shared mode, event-driven; 48 kHz stereo f32 internal | Proven on this machine; tiny; single output instead of two |
| Decoding | Symphonia streaming (`MediaSourceStream`) | Proven stream decoding; MP3/AAC/FLAC/OGG/Opus/WAV; constant memory |
| HTTP (YouTube) | Minimal blocking HTTP client with Range support feeding a custom Symphonia `MediaSource` | Streams the resolved googlevideo URL; Range gives seek/duration |
| YouTube resolve | `yt-dlp` child process (bundled `yt-dlp.exe` → PATH → configured path; Settings can download it) | Metadata (`--dump-single-json`) and direct audio-only URL (`-g -f bestaudio`); re-resolved per play / on expiry; already installed on this PC (2026.10.26) |
| OBS link | obs-websocket v5 client on the core worker (`obws`, or a hand-rolled client) | Auto-reconnect with backoff; scene list + scene-changed events |
| Storage | Versioned JSON in `config/`: `settings.json`, `library.json`, `playlists.json`, `themes/*.json`; atomic writes (`.tmp` → rotate `.bak` → rename) | Same recovery model as SoundDeck |

## 3. Architecture

```text
┌──────────────────────── UI thread (Rune) ────────────────────────┐
│ titlebar · File menu · Docks menu · Dock(DockLayout<PanelId>)     │
│ Library panel · Scene Playlist panel · Scenes panel · Transport   │
│ Settings · Help                                                   │
└───────────────▲──────────────────────────────┬───────────────────┘
        snapshot / events                commands (enum)
┌───────────────┴──── core (no UI dependency) ─▼───────────────────┐
│ Player    ─ playlist engine, shuffle bag, scene→playlist routing  │
│ Library   ─ tracks (Local path | YouTube url), persisted          │
│ Playlists ─ id, name, scene binding, mode, items, runtime state   │
│ ObsLink   ─ obs-websocket worker: scene list + changed events     │
│ Resolver  ─ metadata probes + yt-dlp URLs (worker pool)           │
│ Integrations (post-MVP): Streamer.bot link, local control API     │
└──────┬───────────────────────┬───────────────────────┬───────────┘
       │ decoded chunks        │ PCM                   │ WASAPI
┌──────▼──────┐        ┌───────▼────────┐      ┌───────▼───────────┐
│ Source thread│───────►│ Mixer (fades,  │─────►│ wm-audio render   │──► CABLE Input
│ file / HTTP  │ 8–16   │ volume, clamp) │ ring │ thread (WASAPI)   │    (VB-Cable)
│ Symphonia +  │ chunks │                │0.15s └───────────────────┘
│ resampler    │        └────────────────┘
└──────────────┘
```

- **UI thread never blocks**: UI sends `Command`s, receives `CoreEvent`s; network,
  yt-dlp and metadata work run on workers.
- **Decoder → mixer channel is bounded** (8–16 chunks × 1024 frames ≈ 64–130 KB).
  The decoder blocks on a full channel; the mixer pulls at device pace. That
  back-pressure is the whole memory story.
- **Track end** comes from the decoder/mixer EOF; the player asks the playlist engine
  for the next track and spawns the next source thread. Short fade-out/in to avoid
  clicks; optional gapless chaining later is bounded read-ahead only (F-02).
- **AudioSink trait** (`start(device)`, `write(pcm)`, `stop`): WASAPI/cable first, an
  OBS source plugin later (F-01).

## 4. Data model

```jsonc
// library.json
{ "version": 1, "tracks": [
  { "id": 12, "kind": "local", "path": "D:/Music/song.mp3",
    "title": "song", "duration_ms": 214000, "added": "..." },
  { "id": 13, "kind": "youtube", "url": "https://www.youtube.com/watch?v=...",
    "title": "Resolved title", "channel": "...", "duration_ms": 203000, "added": "..." }
] }

// playlists.json
{ "version": 1, "playlists": [
  { "id": 3, "name": "Chill", "scene": "Just Chatting",   // one scene per playlist; null = unassigned
    "mode": "shuffle",                                      // "shuffle" | "ordered"
    "items": [12, 13, 7],                                   // display order; shuffle uses a separate bag
    "paused": false }
] }
```

- A track id may appear in any number of playlists. Removing a track from the library
  removes it from playlists (confirm); files are never touched.
- Scene binding is unique. A binding whose scene no longer exists is shown as
  "missing scene" and kept.
- Runtime-only per playlist: shuffle bag, last played track, current position.
- Settings: OBS host/port/password/auto-connect, output device (default: the cable's
  render endpoint), master volume, default playlist mode, on-scene-switch behaviour,
  yt-dlp path, theme, tray/startup behaviour, dock layout, integration settings.

## 5. Playback rules

- **Shuffle**: a bag per playlist with all playable items; pop front; when empty,
  reshuffle keeping the just-played item out of the first slot. Every item plays once
  per cycle; the last played track never plays next across a cycle boundary unless it
  is the only item.
- **Ordered**: list order, looping to the first item at the end.
- **Mode** is per playlist, toggleable live; toggling keeps the current track playing
  and rebuilds what comes next.
- **Pause** is per playlist; see §10 for behaviour across scene switches.
- **Scene switch**: fade out current stream → save old scene's runtime state → resolve
  the new scene's playlist. None / empty / all unplayable → silence. Otherwise play
  per the on-scene-switch rule.
- **Unplayable items** are skipped with a log line; a playlist with nothing playable is
  silent; limited retries with backoff (no tight loop).
- **OBS disconnect**: keep playing; reconnect; resync the scene and apply a switch only
  if it changed.

## 6. UI map (sketch → layout)

```text
┌ File  Docks ────────────────────────────────── Obs Music Manager  ─ □ ✕ ┐
│ ┌ All music ─────────┐ ┌ Current Scene Playlist ┐ ┌ Scenes ──────────┐ │
│ │ ☰  All music    🔍  │ │ ≡ ▭ track   ○          │ │ 🔍               │ │
│ │ ┌─────────────────┐ │ │ ≡ ▭ track   ○          │ │ ▓ Scene 1        │ │
│ │ │ track           │ │ │ ≡ ▭ track   ○          │ │   Scene 2        │ │
│ │ │ ...             │ │ │                        │ │   Scene 3        │ │
│ │ └─────────────────┘ │ └────────────────────────┘ └──────────────────┘ │
│ ├──────────────────────────────────────────────────────────────────────┤
│ │ Currently playing: title — scene            ───────●────── 1:23/3:40 │
│ │ [shuffle|order]                    ⏮  ■/⏸  ⏭        🔊 ────────      │
│ ├──────────────────────────────────────────────────────────────────────┤
│ │ status bar: OBS ● connected · CABLE Input · 48 kHz · streaming       │
└─────────────────────────────────────────────────────────────────────────┘
```

- **Titlebar**: `File` (Settings, Help, Exit) and `Docks` (Reset docks, Guide) menus
  left; title centre; window buttons right (SoundDeck-style undecorated chrome).
- **Docks** (`rune_kit::shell::Dock` + `DockLayout<PanelId>`): Library, Scene Playlist,
  Scenes. Each panel header has maximize/restore (fills the workspace, split tree
  kept); tabs can be dragged to redock/split. Layout saved and restored; **Reset docks**
  restores the 3-column default.
- **Library**: search, import files, add URL, list/grid; row shows title, kind icon,
  duration. Multi-select like Discord's server list (click, Ctrl+click, Shift+click
  range, drag-box); drag selection onto a playlist; context menu.
- **Scene Playlist** (for the selected scene; does not need to be the live scene):
  drag-handle reorder, remove, per-item status, Pause, mode toggle, empty state.
- **Scenes**: live list from OBS, active scene highlighted, each row shows its
  playlist or "No music"; click selects for editing; right-click assigns/creates.
- **Transport bar**: current title + scene, progress/seek, shuffle/ordered toggle,
  prev / play-pause / stop / next, volume.
- **Status bar**: OBS connection, audio device, stream state, last error, log button.
- **Settings**: OBS, Audio, Playback, YouTube, Integrations (post-MVP), Appearance
  (themes + folder), Window (tray, startup), About.
- **Help**: in-app guide (obs-websocket setup, "Set up OBS source" helper, monitor
  instructions, cable install pointer, shortcuts).

### UI layout variations (decided before M2 is built)

The sketch is the starting point, not a mandate. **Right after the Rune spike (M0)**,
produce **3–4 variations** as headless Rune snapshots (PNG, dummy data) and let the
user pick one for the MVP, so the choice is made before any real UI is built. Themes
and styling stay SoundDeck-like in all of them.

| Variant | Shape | Best for |
| --- | --- | --- |
| V1 — Sketch | Library \| Current Scene Playlist \| Scenes columns, transport bar, status bar | Familiar, everything visible at once |
| V2 — Scenes first | Left rail of scenes (active highlighted); centre = active scene's playlist, large, with transport attached; library is a collapsible shelf/tab | Fast live operation; library is secondary while streaming |
| V3 — Player first | Large Now Playing card + transport on top, upcoming queue on the right, tabbed Library / Scenes on the left | Seeing what is playing; works in a small window |
| V4 — Command centre | Top bar = active scene + current track + transport; left = Library; right = "Scenes & playlists" inspector (assignment, OBS status) | Power use with dock rearrangement |

Variations also explore: one merged "Scenes & playlists" panel vs two panels; a
fixed transport bar vs a dockable pane; single-line vs two-line track rows; visual
treatment of the active scene and the currently playing track. The chosen variant is
recorded here and becomes the default dock layout.

## 7. Milestones (MVP path, in order)

### M0 — Spike (prove the risky parts first)
- [ ] Rune `hello` builds and runs on this machine; record build time and memory
- [ ] Rune app pinned to rev `61ef4903`; `cargo run` window opens; `--snap` PNG works
- [ ] WASAPI test tone (throwaway binary or module) → `CABLE Input` → OBS Audio Input
      Capture on `CABLE Output`
- [ ] obs-websocket: connect with password, `GetSceneList`, receive
      `CurrentProgramSceneChanged`
- [ ] `CreateInput` + `SetInputSettings` + `CreateSceneItem` to add `Scene Music` to
      every scene; `SetInputAudioMonitorType(none)`; verify tone in OBS meter only
- [ ] Verify: inaudible in speakers and in a Discord screen share; audible with
      Monitor and Output; survives scene switches
- [ ] Render 3–4 layout variations (V1–V4, §6) headlessly from Rune with dummy data →
      user picks the MVP layout
- [ ] Write findings into `docs/AUDIO_ROUTING.md` and note measured numbers

### M1 — Core, no UI
- [ ] Crate layout: `core/` (no Rune), `audio/`, `source/`, `obs/`, `storage/`
- [ ] `library.rs`: tracks, add local files, dedupe by path/URL, remove
- [ ] `playlists.rs`: playlists, scene binding, mode, items, reorder, many-to-many
- [ ] `player.rs`: state machine (Stopped/Playing/Paused), shuffle bag + ordered,
      end-of-track → next, skip unplayable, scene switch routing, manual commands
- [ ] `audio/wasapi.rs` + `mixer.rs` + bounded ring (adapted from SoundDeck)
- [ ] `source/stream.rs`: Symphonia file streaming → 48 kHz stereo f32 → bounded chunks
- [ ] `obs/client.rs`: connect/auth/reconnect, scene list, scene-changed events,
      source setup calls
- [ ] Integration test: scripted scene switches against a mock OBS WS server, WAV
      output captured and asserted; real OBS smoke run

### M2 — UI shell
- [ ] Build the chosen layout variant as the default dock layout
- [ ] Rune app: undecorated window, custom titlebar, File and Docks menus, window buttons
- [ ] `Dock` workspace with Library / Scene Playlist / Scenes; maximize/restore per panel
- [ ] Dock layout persistence + Reset docks
- [ ] Transport bar + status bar wired to core snapshot/commands
- [ ] SoundDeck palette port (Graphite, Macchiato, Mocha, Frappe, Latte) + theme picker
- [ ] Headless snapshots of default and rearranged layouts

### M3 — Library & playlist editing
- [ ] Import files dialog + drag-and-drop files onto Library
- [ ] Multi-select (Ctrl/Shift/drag-box) and drag selection onto playlists
- [ ] Drag-reorder inside a playlist; remove items; add/remove playlists
- [ ] Scene list panel with active highlight and live updates; assign playlist to scene
- [ ] Pause per playlist; shuffle/ordered toggle live
- [ ] Persistence: relaunch restores library, playlists, bindings, layout
- [ ] Missing-file state and skip behaviour surfaced in UI

### M4 — YouTube, Settings, tray, Help
- [ ] Add YouTube URL → yt-dlp metadata resolve → library item (worker, errors surfaced)
- [ ] Stream YouTube audio via resolved URL + Range HTTP source
- [ ] Settings: OBS, Audio, Playback, YouTube, Appearance, Window, About
- [ ] "Set up OBS" helper: create/attach source, device check, monitor hint
- [ ] Tray icon + menu, close-to-tray, single instance, optional start with Windows
- [ ] Help/Guide panel

### M5 — Polish & release
- [ ] Error surfaces: OBS down, cable missing, yt-dlp missing, network loss
- [ ] Resource measurement pass (idle/playing, hidden/open) recorded in README
- [ ] Keyboard shortcuts, focus states, empty states, truncation pass
- [ ] README + packaging script; portable zip
- [ ] Commit and push everything to the GitHub remote; secret scan of the pushed tree is clean

---

## 8. Feature backlog (post-MVP)

Sizes are rough: **S** ≤ a day, **M** a few days, **L** a week or more. Order is a
suggestion; each item becomes a milestone-style task list when picked up.

| ID | Feature | Value | Size | Notes / dependencies |
| --- | --- | --- | --- | --- |
| F-01 | **Native OBS audio source plugin** | Drops the virtual cable; perfect isolation; lowest latency | L | `AudioSink` impl over localhost pipe; C/C++ `obs_source_info`; OBS 33 ABI; install step |
| F-02 | Crossfade / gapless chaining | Smoother scene switches and track changes | M | Pre-open next source, bounded read-ahead only; never buffers a full track |
| F-03 | Global hotkeys + media keys | Next/prev/pause without focusing the window | S | Rune `App::shortcuts` / media-key handling; configurable in Settings |
| F-04 | Scene override ("pin") | Force a playlist until the next OBS scene change, or for N minutes | S | Core flag; transport/status indicator |
| F-05 | Playlist import/export (M3U/M3U8 + JSON) | Move setups between PCs, import existing libraries | S | Map paths to library tracks; unresolved entries reported |
| F-06 | Duplicate detection / relink | Adding an existing file or moved files | S | Normalized path; relink dialog per track |
| F-07 | Track metadata editing | Fix titles for files/URLs | S | Title/artist override stored in library |
| F-08 | Manual "Play next" queue | Request a track once, then return to playlist flow | M | Per-scene queue ahead of the bag |
| F-09 | Per-playlist volume + replay-gain style trim | Balance loudness between scenes/tracks | S | One gain multiplier per track and playlist, clamped |
| F-10 | Now-playing text file for OBS Text Source | Show current track on stream | S | Write `config/now_playing.txt` on change; toggle in Settings |
| F-11 | Library groups / collections | Organize large libraries (collapsible groups) | M | Only if multi-select is not enough (see open question 4) |
| F-12 | **Streamer.bot integration** | React to streams, drive music from Streamer.bot | M | Spec in §9 |
| F-13 | Local control API (HTTP/WS) | Base for Streamer.bot, Stream Deck, scripts, widgets | S | Spec in §9; F-12 builds on it |
| F-14 | Themes: import SoundDeck JSON themes, light variants | Familiar look, user themes | S | Map palette tokens to Rune `Kit`/theme |
| F-15 | OBS source self-check | Warn when cable or `Scene Music` source is missing/detached | S | Re-check on OBS connect and scene collection change |
| F-16 | YouTube playlist URLs expand on add | Bulk-add from a playlist | S | yt-dlp `--flat-playlist`; depends on open question 5 |
| F-17 | Network/buffer tuning | YouTube start latency vs stability | S | Buffer size + yt-dlp args in Settings |
| F-18 | Usage log / diagnostics export | Support and bug reports | S | In-memory ring log → file on demand; no telemetry |
| F-19 | Portable backup/restore bundle | One JSON with settings, library, playlists | S | Like SoundDeck bundle; audio files stay in place |
| F-20 | Streamer.bot / OBS event-driven playlist switching | e.g. "sub → hype playlist" | M | On top of F-12 rules |
| F-21 | Accessibility pass | Keyboard-only, screen reader labels | M | Rune a11y roles/labels; verified with `--tree` |
| F-22 | Auto-update check | Notify of new versions | S | Optional, off by default; no background network otherwise |

---

## 9. Feature spec — Streamer.bot integration (F-12) + local control API (F-13)

**Feasible? Yes.** Streamer.bot exposes a documented local WebSocket server (default
`ws://127.0.0.1:8080`, optional password) with requests `Subscribe`, `GetActions`,
`DoAction`, `GetGlobals`, `GetInfo`, and events such as `General.Custom`, `Twitch.*`,
`YouTube.*`, `Obs.SceneChanged`, `Misc.GlobalVariableUpdated`. It cannot carry audio
and does not need to — the app keeps playing through its own audio path; the two apps
only exchange small JSON messages.

### 9.1 Outbound: app → Streamer.bot (notifications)

- App is a WebSocket **client** of Streamer.bot's WS server. Optional password uses
  Streamer.bot's challenge flow: `Hello{salt, challenge}` → SHA-256(SHA-256(password +
  salt) base64 + challenge) base64 → `Authenticate`.
- On connect: `GetActions` to fill an action picker in Settings (name and group).
- When a configured event happens, send `DoAction` with an action name/id and `args`:

| App event | When | `args` passed |
| --- | --- | --- |
| `track_started` | A track begins playing | `track_id`, `title`, `kind` (`local`/`youtube`), `url`, `scene`, `playlist`, `duration_ms` |
| `track_ended` | Track finished naturally | same ids, `reason: "ended"` |
| `playback_paused` / `playback_resumed` | User pauses/resumes | `scene`, `playlist`, `title` |
| `playback_stopped` | Scene with no music, stop button, override cleared | `reason` |
| `scene_switched` | OBS program scene changed | `scene`, `playlist`, `has_music` |
| `track_failed` | Missing file, yt-dlp/network failure | `track_id`, `title`, `error` |

- Each row is optional: **event → Streamer.bot action** mapping, chosen in
  Settings → Integrations → Streamer.bot. Disabled until the user maps at least one
  event, so an unused Streamer.bot install costs nothing.

### 9.2 Inbound: Streamer.bot → app (control)

Two ways, both over existing local mechanisms:

1. **Local control API (F-13).** The app runs a tiny loopback HTTP listener
   (`127.0.0.1`, default port 47800, off by default, random token generated when
   enabled). Streamer.bot calls it with its *HTTP Request* sub-action or C# `HttpClient`.
   - `GET /api/v1/state` → `{ scene, playlist, track, state, position_ms, mode }`
   - `POST /api/v1/command` with `Authorization: Bearer <token>` and JSON body:
     `next`, `prev`, `pause`, `resume`, `toggle_pause`, `stop`,
     `play_playlist {name|id}`, `play_track {id|title}`, `set_mode {shuffle|ordered}`,
     `set_volume {0..1}`, `override_scene {scene}`, `clear_override`.
   - Commands go through the same `Command` channel as the UI, so nothing bypasses
     the player rules.
2. **Event → command rules.** The app subscribes to selected Streamer.bot events and
   maps them to the same commands, e.g.:
   - `General.Custom` with `name = "music_next"` → `next`
   - `Twitch.RewardRedemption` with reward title `"Skip Song"` → `next`
   - `Twitch.Follow` → `play_track` / `play_playlist`
   Rules are a list of `{event, filter?, command, args}` edited in Settings. Only the
   event categories referenced by at least one rule are subscribed (`Subscribe`), so
   Streamer.bot does not push unused traffic.

### 9.3 Settings → Integrations

- **Streamer.bot**: enable, host (`127.0.0.1`), port (`8080`), password, status dot
  (connected/disconnected), action picker (from `GetActions`), event → action rows.
- **Local control API**: enable, port, token (copy/regenerate), copyable curl example.
- Both are off by default and persisted in `settings.json` (password/token in
  plaintext, like the OBS password; the config folder is local — document it).

### 9.4 Resource & architecture notes

- Both links live in the existing **core worker** (one more async task on the same
  runtime that holds the OBS WebSocket client). No new process, no polling loops;
  idle cost is one open loopback socket each.
- Core stays UI-free: integrations translate messages to/from `Command` and
  `CoreEvent`.
- Failure handling: Streamer.bot not running / wrong password → status "disconnected",
  reconnect with backoff, silent in logs at info level. Inbound listener binds only
  loopback; bad token → `401`.

### 9.5 Done when

- With Streamer.bot running: `next`, `pause`, `play_playlist` from an HTTP Request
  sub-action work; a mapped `track_started` action fires with correct args.
- A `General.Custom` ("music_next") rule advances the playlist.
- Streamer.bot stopped or restarted: the app keeps playing and reconnects without
  touching OBS.
- Idle private working set stays within the §1 budget with integrations enabled but
  unused; measured with and without.

### 9.6 Verification

- Unit tests against a mock WebSocket server (auth handshake, DoAction payloads,
  rule matching) and mock HTTP client for the control API (auth, each command).
- Manual end-to-end with Streamer.bot on this PC once the MVP works.

---

## 10. Feature implementation path (how any feature is added)

Use this for every new feature, from a small setting to F-12. A feature is **done**
only when all nine steps hold.

| Step | What to do | Where it lands |
| --- | --- | --- |
| 1. Frame it | Add a backlog row (or pick one), write the goal in one sentence, the "done when" checks, which budget it could affect, and which open question it depends on | this file |
| 2. Place it | Decide the layer(s): core domain · source/decoder · audio · OBS link · integration · storage · UI only. If it is UI-only, skip steps 4–6 | this file / design note in `docs/` if non-obvious |
| 3. Data first | New persisted fields: serde struct + `#[serde(default)]` + `normalize()` clamps + schema version bump + migration. Runtime state stays out of the files unless it must survive | `storage/` |
| 4. Core logic, UI-free | Add `Command` / `CoreEvent` variants and state changes in `core/`; pure functions where possible; unit tests for rules and edge cases (empty, missing, unplayable, disconnect) | `core/` + tests |
| 5. Wire the loop | Core worker handles the command/event; snapshot exposes what the UI needs; nothing blocks the UI thread; decoder stays on its own thread | `main` app loop |
| 6. UI in Rune | Use `rune-kit` components and the `Dock`; include empty, loading, error and disabled states; add keyboard paths; capture a headless `--snap`/`--tree` for the new state | `ui/` |
| 7. Settings & failures | Every tunable has a default in Settings with a tooltip; failure paths (OBS down, file missing, network/yt-dlp failure, bad input) are visible and recoverable; secrets never logged | `ui/settings.rs`, `core/` |
| 8. Docs | Update this file's checkboxes/backlog, README if user-facing, in-app Help if the user must know; record a durable decision in the knowledge base | `plan.md`, `README.md` |
| 9. Verify | `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`; headless UI snapshot; live OBS/Streamer.bot check if touched; measure idle/playing private working set against §1 and record the number | CI / manual pass |

**Rules that never bend** (from §1 and §3):

1. Stream-only: no feature may hold a whole track (or any growing per-track buffer)
   in RAM. Bounded channels only.
2. UI thread never blocks; no disk, network, yt-dlp or device I/O inside a view or
   handler.
3. UI-only code never touches files, audio, OBS or the network directly; it sends
   commands and renders snapshots.
4. Persisted shape changes need a version bump and a load of old files.
5. Audio routing changes respect the "one OBS source only" rule and never render to
   the default endpoint.
6. Scope stays inside one backlog item; opportunistic refactors are their own item.

### Task template (copy when picking up a backlog item)

```md
### F-xx — <name>
- Goal:
- Depends on / open question:
- Layers: core / source / audio / obs / integration / storage / ui
- Data changes (schema + version):
- Commands / events:
- Failure cases:
- Done when:
  - [ ] core tests
  - [ ] headless UI snap / manual check
  - [ ] live check (OBS / Streamer.bot) if applicable
  - [ ] budgets measured and unchanged
  - [ ] docs updated
```

---

## 12. Repository & public-repo hygiene

- Remote: `https://github.com/Mantuoum/ObsMusicManager` (public, `origin` on `master`).
  Commit each completed unit of work with a clear message and push; the MVP is not
  done until everything is pushed.
- **This repo is public. No secret may ever enter it.**
  - Never commit: OBS WebSocket password, Streamer.bot password, control-API tokens,
    cookies/session files, `.env` files, personal absolute paths.
  - Runtime credentials live only in `config/settings.json` beside the executable.
    `config/` (both repo-root and any nested) is gitignored, as are `/target/`,
    `/dist/`, logs and editor files.
  - Docs, examples and fixtures use obvious placeholders (`<obs-password>`,
    `127.0.0.1`, `example-token`). The control-API token is generated at runtime on
    the user's machine, never hardcoded.
  - Before every push: `git status` shows no `config/`, `.env` or log files, and a
    quick secret scan of the diff is clean (e.g. `gitleaks detect` when available, at
    minimum a grep for `password|token|secret|Bearer|gho_|ghp_` in the staged diff).
  - If a secret ever is committed by accident: treat it as leaked, rotate it, and do
    not just delete the next commit.

---

## 11. Open decisions

1. Audio transport for the MVP: **A** virtual cable (recommended), **B** custom OBS
   plugin first, or **F** localhost HTTP stream.
2. Returning to a scene: resume where it left off, start a fresh pick, or restart.
3. Paused scene playlists: stay paused when the scene comes back, or auto-resume.
4. "Group select tracks like servers in Discord": multi-select only, or also
   collapsible groups/collections in the library (F-11).
5. YouTube URL types: single videos only, or also playlist URLs expanded on add (F-16).
6. Final app / folder name.
