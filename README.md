# Obs Music Manager (working title)

A small Windows tray app that follows OBS Studio's active program scene over
obs-websocket and plays the matching scene playlist into one OBS audio source.

![Obs Music Manager main window](docs/screenshots/main.png)

**Status:** MVP, review round 2. The behaviour contract is [`SPEC.md`](SPEC.md);
post-MVP plans are in [`docs/BACKLOG.md`](docs/BACKLOG.md).

## Build & run

Requirements: Windows 10/11 x64, Rust 1.92+ (MSVC toolchain), [OBS Studio 28+](https://obsproject.com/),
[VB-Audio Virtual Cable](https://vb-audio.com/Cable/), and [yt-dlp](https://github.com/yt-dlp/yt-dlp)
for YouTube items (auto-install from Settings → YouTube, or on `PATH`). Optional: `ffmpeg` on `PATH`
only for the test fixtures.

```powershell
cargo build --release
target\release\obs-music-manager.exe      # config/ is created beside the exe
```

The first build compiles Rune from git and takes a while (5–15+ minutes); later builds are fast.

### First-run setup

1. **OBS:** Tools → WebSocket Server Settings → enable the WebSocket server (port 4455, set a
   password if you like).
2. **App:** open Settings → OBS, enter the host/port/password, **Save OBS settings**, then press
   **Set up OBS source**. The app creates (or reuses) an Audio Input Capture source named
   *Scene Music* on the `CABLE Output` device, turns its monitoring off, and adds it to every scene
   so music keeps playing across scene switches.
3. **Library:** *Import* local audio files and/or *Add URL* for YouTube videos or playlists.
   Organize tracks into groups, select one or more tracks, and add them to a scene's playlist with
   **Add selected** or by dragging them onto the Scene Playlist panel.
4. **Scenes:** every OBS scene gets its own playlist automatically (an empty playlist plays
   silence). In the Scenes panel pick the scene to edit (default = the live scene), rename its
   playlist if you like, add tracks, and choose what happens when the scene becomes active (fresh
   track, resume, restart). Shuffle/Ordered and pause live in the transport bar.
5. **Hear it (optional):** nothing plays on your speakers. To listen locally, right-click the
   *Scene Music* source in OBS → Advanced Audio Properties → Audio Monitoring → *Monitor and Output*
   (set it back to *Monitor Off* to keep it stream-only). Discord screen shares still only hear the
   default output device, so they do not hear the music.
6. **yt-dlp:** press **Install / Update yt-dlp** in Settings → YouTube to download the official
   Windows `yt-dlp.exe` into `config/tools/yt-dlp.exe` (the path is set for you and checked with
   `--version`). A manual path and `yt-dlp` on `PATH` also work: the app searches the path set in
   Settings → YouTube, then `yt-dlp.exe` beside the executable, then `PATH`.

### Layout variants

The panels are a Rune dock workspace: drag panes to redock or split, click a pane to select it
(accent outline), then press `~` or **Docks → Fullscreen selected pane** to maximize/restore it.
The minimum pane width is 220 px. **Docks → Reset docks** restores the default. The default layout
is **V2 — Scenes first**; any saved layout wins, and `OMM_UI_LAYOUT=v1|v2|v3|v4` picks a different
default/reset preset:

| Variant | Shape | Snapshot |
| --- | --- | --- |
| `v1` — Sketch | Library 28% · Scene Playlist 40% · Scenes 32% | [`docs/layouts/v1.png`](docs/layouts/v1.png) |
| `v2` — Scenes first (**default**) | Scenes 22% · Scene Playlist 46% · Library 32% | [`docs/layouts/v2.png`](docs/layouts/v2.png) |
| `v3` — Playlist workbench | Library 36% · right 64% stacked: Scene Playlist above Scenes | [`docs/layouts/v3.png`](docs/layouts/v3.png) |
| `v4` — Playlist focus | Scene Playlist 56% · right 44% stacked: Library above Scenes | [`docs/layouts/v4.png`](docs/layouts/v4.png) |

### Keyboard shortcuts

File → **Keyboard shortcuts** opens the in-app list (with a Play/Pause button).

| Key | Action |
| --- | --- |
| `Space` (window focused) | Play / pause |
| `Ctrl+Alt+P` (global, works while hidden to tray) | Play / pause |
| Media Play/Pause · Next · Previous | Play/pause · next · previous |
| `~` | Maximize / restore the selected pane |
| `Ctrl+,` | Settings |
| `F1` | Help |
| `Ctrl+Q` | Quit |
| `Esc` | Back / close overlay |

The tray icon also has Show/Hide, Play/Pause and Exit.

### Views, covers & transitions

- **List vs Box:** Library and Scene Playlist each switch between **List** (rows with a small
  cover thumbnail) and **Box** (a cover-card grid) in Settings → Appearance. The choice is saved.
- **Covers:** cover art loads lazily — embedded art or a folder/stem image for local files, the
  YouTube thumbnail for videos — and is cached under `config/covers/`. A placeholder shows while
  a cover is missing.
- **Scene-switch transition:** Settings → Playback offers **Cut** or **Crossfade** (default
  500 ms, 0–2000 ms). Crossfade fades the old track out, then fades the new scene's track in; a
  scene with no music fades out to silence. It applies to OBS scene switches only, not to track
  changes or Next/Prev.
- **Playlist editing:** drag rows/cards up and down (or use ↑/↓) to reorder; drag a track/card
  (or the selection) from Library onto Scene Playlist to add it.

### Resource usage (measured on the dev PC, release build)

| State | Private working set | Notes |
| --- | --- | --- |
| Window open, streaming a local file | ~17.9 MB | flat; no track is ever buffered whole |
| Hidden in tray, still streaming | ~18.0 MB | CPython-free, no webview; playback continues |
| CPU while streaming | ~0.4–1.0 % of one core | sampled over 3 s windows |

The UI defaults to Rune's CPU painter for the lowest memory (set `RUNE_CPU_FIRST=auto` or
`0` to use the GPU renderer instead: ~54 MB private working set on this PC). Total working
set is ~54 MB including shared system DLLs.

### Tests

```powershell
cargo test                                                   # lib tests + end-to-end MVP flow
cargo test --test mvp_flow -- --ignored --nocapture          # live YouTube through the core (network + yt-dlp)
cargo test --lib source:: -- --ignored --nocapture           # live YouTube source tests
```

`tests/mvp_flow.rs` drives the real core, audio mixer, decoder and OBS worker against a mock
obs-websocket server: scene switch playback, shuffle/ordered, pause persistence, resume/restart,
seek, OBS source setup and persistence. It expects VB-Audio Virtual Cable to be installed.

## Hard requirements

- **Scene-aware playback.** Switching the OBS program scene switches the playlist, with a
  crossfade by default (configurable to Cut). A scene with no music (empty playlist) fades out and
  stays silent.
- **One playlist per scene**, created automatically for every OBS scene; one track can sit in
  several scene playlists.
- **Library.** Every imported track lives here, even when it is in no playlist. Local files are
  referenced by path, never copied. YouTube URLs are saved as playable items and streamed; playlist
  URLs expand into one item per video when added. Tracks can be organized into Discord-style
  collapsible groups (library only), shown as List rows or a Box cover grid with lazy covers.
- **Per-playlist options.** Shuffle or ordered playback (with no immediate repeat), Pause (stays
  paused until unpaused), and what happens when the scene becomes active again: fresh track
  (default), resume where it left off, or restart the playlist. Mode and pause live in the
  transport bar.
- **Stream-only playback.** Local files are decoded from disk as they play; YouTube items are
  decoded from the network. No track is ever loaded into RAM whole and there is no preload cache.
  Memory stays flat regardless of track length.
- **Audio goes to exactly one OBS source.** Nothing else on the machine hears it (Discord
  screen-share audio, recordings, etc.). The only way to hear it locally is OBS's own audio
  monitoring for that source.
- **Tiny footprint.** Rust, no webview, no Electron. Idle in the background, a handful of MB of
  private working set.
- **OBS-style workspace.** Panels are docks: rearranged by dragging, click a pane then press `~`
  to fill the workspace, and **Reset docks** restores the default layout.
- **Look and feel:** dark, compact style with five built-in palettes (Graphite, Macchiato, Mocha,
  Frappe, Latte), built with [Rune](https://github.com/anomalyco/rune).
- **Menus.** Top-left: File → Settings, Help, Keyboard shortcuts, Exit. Docks → Reset docks,
  Fullscreen selected pane, Guide.
- **Keyboard & media keys.** Global `Ctrl+Alt+P` play/pause works while hidden to tray; media
  Play/Pause, Next and Previous keys work; in-window `Space`, `~`, `Ctrl+,`, `F1`, `Ctrl+Q` and
  `Esc`.
- **YouTube without manual setup.** Settings → YouTube downloads the official Windows `yt-dlp.exe`
  into `config/tools/` and verifies it; yt-dlp is never bundled in the repo.

## Credits & licenses

Every third-party component and external tool is listed with its license in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) and in the app under Settings → About, grouped
into UI, Audio, Networking/data and External tools cards with license pills. yt-dlp is downloaded
on demand from its official GitHub release (public domain / Unlicense) and is not bundled. The
application icon (`assets/icon.png`, `assets/app.ico`) is original artwork generated by
`assets/make_icon.py`; the Windows executable embeds it together with version metadata via the
`winres` build tool (MIT, build-time only).

## Docs

| File | Contents |
| --- | --- |
| [`SPEC.md`](SPEC.md) | Behaviour contract: constraints, resource budgets, architecture, data model, playback rules, YouTube/OBS setup, UI requirements, settled decisions |
| [`docs/BACKLOG.md`](docs/BACKLOG.md) | Post-MVP backlog (F-01…F-24 incl. native OBS plugin, Streamer.bot integration spec, F-24 per-track + per-scene volume spec) and the feature-add playbook |
| [`docs/AUDIO_ROUTING.md`](docs/AUDIO_ROUTING.md) | The ways to get audio from the app into a single OBS source, compared, with the recommendation |
| [`AGENTS.md`](AGENTS.md) | Agent guide: commands, gotchas, architecture, conventions |
| [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) | Open-source components and licenses (all `Cargo.lock` Rust packages, build-time tools, yt-dlp, VB-Audio, OBS; icon is original artwork) |

`plan.md` (current work list) and `context.md` (session handoff) are local planning files and are
gitignored.
