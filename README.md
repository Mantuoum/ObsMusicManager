# Obs Music Manager (working title)

A small Windows tray app that follows OBS Studio's active program scene over
obs-websocket and plays the matching scene playlist into one OBS audio source.

![Obs Music Manager main window](docs/screenshots/main.png)

**Status:** MVP in active development. The behaviour contract is [`SPEC.md`](SPEC.md);
post-MVP plans are in [`docs/BACKLOG.md`](docs/BACKLOG.md).

## Build & run

Requirements: Windows 10/11 x64, Rust 1.92+ (MSVC toolchain), [OBS Studio 28+](https://obsproject.com/),
[VB-Audio Virtual Cable](https://vb-audio.com/Cable/), and [yt-dlp](https://github.com/yt-dlp/yt-dlp)
on `PATH` (or in Settings → YouTube) for YouTube items. Optional: `ffmpeg` on `PATH` only for the
test fixtures.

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
   Organize tracks into groups, select one or more tracks, and add them to a scene's playlist.
4. **Scenes:** in the Scenes panel pick the OBS scene, create/assign its playlist and choose
   Shuffle/Ordered plus what happens when the scene becomes active (fresh track, resume, restart).
5. **Hear it (optional):** nothing plays on your speakers. To listen locally, right-click the
   *Scene Music* source in OBS → Advanced Audio Properties → Audio Monitoring → *Monitor and Output*
   (set it back to *Monitor Off* to keep it stream-only). Discord screen shares still only hear the
   default output device, so they do not hear the music.
6. **yt-dlp:** the app searches the path set in Settings → YouTube, then `yt-dlp.exe` beside the
   executable, then `yt-dlp` on `PATH`.

### Layout variants

The panels are a Rune dock workspace (drag panes to redock or split, maximize per pane,
**Docks → Reset docks**). Four default-layout presets ship for picking the MVP default; select
one with the `OMM_UI_LAYOUT` environment variable (falls back to the saved layout, and Reset
docks resets to the selected preset):

| Variant | Shape | Snapshot |
| --- | --- | --- |
| `v1` — Sketch (current default) | Library 28% · Scene Playlist 40% · Scenes 32% | [`docs/layouts/v1.png`](docs/layouts/v1.png) |
| `v2` — Scenes first | Scenes 22% · Scene Playlist 46% · Library 32% | [`docs/layouts/v2.png`](docs/layouts/v2.png) |
| `v3` — Playlist workbench | Library 36% · right 64% stacked: Scene Playlist above Scenes | [`docs/layouts/v3.png`](docs/layouts/v3.png) |
| `v4` — Playlist focus | Scene Playlist 56% · right 44% stacked: Library above Scenes | [`docs/layouts/v4.png`](docs/layouts/v4.png) |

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
cargo test                                                   # 255 lib tests + end-to-end MVP flow
cargo test --test mvp_flow -- --ignored --nocapture          # live YouTube through the core (network + yt-dlp)
cargo test --lib source:: -- --ignored --nocapture           # live YouTube source tests (4)
```

`tests/mvp_flow.rs` drives the real core, audio mixer, decoder and OBS worker against a mock
obs-websocket server: scene switch playback, shuffle/ordered, pause persistence, resume/restart,
seek, OBS source setup and persistence. It expects VB-Audio Virtual Cable to be installed.

## Hard requirements

- **Scene-aware playback.** Switching the OBS program scene switches the playlist.
  A scene with no playlist stops the music.
- **One playlist per scene**, many-to-many between playlists and tracks (one track can
  sit in several scene playlists).
- **Library.** Every imported track lives here, including tracks that are in no
  playlist. Local files are referenced by path, never copied. YouTube URLs are saved
  as playable items and streamed; playlist URLs expand into one item per video when
  added. Tracks can be organized into Discord-style collapsible groups (library only).
- **Per-playlist options.** Shuffle or ordered playback (with no immediate repeat),
  Pause (stays paused until unpaused), and what happens when the scene becomes active
  again: fresh track (default), resume where it left off, or restart the playlist.
- **Stream-only playback.** Local files are decoded from disk as they play; YouTube
  items are decoded from the network. No track is ever loaded into RAM whole and there
  is no preload cache. Memory stays flat regardless of track length.
- **Audio goes to exactly one OBS source.** Nothing else on the machine hears it
  (Discord screen-share audio, recordings, etc.). The only way to hear it locally is
  OBS's own audio monitoring for that source.
- **Tiny footprint.** Rust, no webview, no Electron. Idle in the background, a handful
  of MB of private working set.
- **OBS-style workspace.** Panels are docks: rearranged by dragging, can fill the
  workspace (fullscreen a panel), and a **Reset docks** action restores the default
  layout.
- **Look and feel** in the spirit of SoundDeck (same dark, compact style and the five
  SoundDeck palettes: Graphite, Macchiato, Mocha, Frappe, Latte), built with
  [Rune](https://github.com/anomalyco/rune).
- **Menus.** Top-left: File → Settings, Help, Exit. Docks toolbar: Reset docks, Guide.

## Docs

| File | Contents |
| --- | --- |
| [`SPEC.md`](SPEC.md) | Behaviour contract: constraints, resource budgets, architecture, data model, playback rules, YouTube/OBS setup, UI requirements, settled decisions |
| [`docs/BACKLOG.md`](docs/BACKLOG.md) | Post-MVP backlog (F-01…F-23 incl. native OBS plugin & Streamer.bot integration spec) and the feature-add playbook |
| [`docs/AUDIO_ROUTING.md`](docs/AUDIO_ROUTING.md) | The ways to get audio from the app into a single OBS source, compared, with the recommendation |
| [`AGENTS.md`](AGENTS.md) | Agent guide: commands, gotchas, architecture, conventions |
| [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) | Open-source components and licenses (Rust crates, Rune, Symphonia, yt-dlp, VB-Audio, OBS) |

`plan.md` (current work list) and `context.md` (session handoff) are local planning files
and are gitignored, following the SoundDeck workflow.
