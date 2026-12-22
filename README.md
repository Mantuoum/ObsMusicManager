# Obs Music Manager (working title)

A small Windows tray app that follows OBS Studio's active program scene over
obs-websocket and plays the matching scene playlist into one OBS audio source.

![Obs Music Manager main window](docs/screenshots/main.png)

**Status:** MVP, review round 5 plus the UI fix round and two Critic-fix rounds (schema v6; Library preview, showcase fallback covers, persisted output-device selection, deterministic shutdown, fade-safe source cancellation and optimistic settings included). The behaviour contract is [`SPEC.md`](SPEC.md);
post-MVP plans are in [`docs/BACKLOG.md`](docs/BACKLOG.md). The F-01 native OBS plugin
**Phase 0 proof** lives in [`plugin/`](plugin/README.md) — it is not wired into app
playback yet and the app still routes audio through VB-Cable.

## Build & run

Requirements: Windows 10/11 x64, Rust 1.92+ (MSVC toolchain), [OBS Studio 28+](https://obsproject.com/),
[VB-Audio Virtual Cable](https://vb-audio.com/Cable/), and [yt-dlp](https://github.com/yt-dlp/yt-dlp)
for YouTube items (auto-install from Settings → YouTube, or on `PATH`). Optional: `ffmpeg` on `PATH`
only for the test fixtures.

```powershell
cargo build --release
target\release\obs-music-manager.exe      # config/ is created beside the exe
```

The release executable uses the Windows GUI subsystem, so launching it opens no console window;
debug builds keep the console for logs. The first build compiles Rune from git and takes a while
(5–15+ minutes); later builds are fast.

### First-run setup

1. **OBS:** Tools → WebSocket Server Settings → enable the WebSocket server (port 4455, set a
   password if you like).
2. **App:** open Settings → OBS, enter the host/port/password, **Save OBS settings**, then press
   **Set up OBS source**. The app creates (or reuses) an Audio Input Capture source named
   *Scene Music* on the `CABLE Output` device, turns its monitoring off, and makes sure it is an
   **enabled** scene item in every scene (an existing *Scene Music* item that was disabled in a
   scene is re-enabled) so music keeps playing across scene switches. If OBS disconnects,
   music keeps playing and the Scenes list clears (no stale scene cards or LIVE badge) until
   it reconnects. In Settings → Audio, fresh settings automatically pick `CABLE Input` when
   present; changing the output device (including choosing Windows default) is saved as an
   explicit choice and kept across restarts.
3. **Library:** *Import* local audio files, *Import folder* for a whole folder (scanned
   recursively on a worker thread), or drag files/folders onto the window. Only the path
   reference is stored in `config/library.json` — files are never copied or moved, and
   playback streams from the original location. Local tracks record their duration from
   metadata when imported (`lofty` tags first, then a Symphonia container probe for formats
   such as Matroska `.mkv`; no audio is decoded; existing tracks missing a duration are
   backfilled in the background at startup), so total time and the transport seek slider work
   for every supported format. Supported formats: MP3, WAV, FLAC, OGG Vorbis, M4A/AAC,
   AIFF/AIF and MP4/MKV audio containers (no Opus); duplicates are skipped. Import completion
   and failures appear as toasts with pluralized counts and example paths when nothing could
   be added; a selection containing only already-imported duplicates shows an Info
   "Already in library: N duplicates" toast instead of an error. Failed YouTube resolves
   also show an error toast; a duplicate or already-resolving URL, and a playlist that adds
   no new videos, show an Info toast, while added tracks/playlists show Success. You can also
   *Add URL* for YouTube videos or playlists; only AAC/MP4 audio is requested, so a video
   that offers only Opus/WebM audio fails to resolve with a clear "No AAC/MP4 audio stream
   is available…" error. Organize tracks into
   groups, select one or more tracks, and add them to a scene's playlist with the selection
   footer's **Add to {Scene}** (the selected scene's playlist) or **Add to…** (a menu of
   every scene's playlist), or by dragging them onto the Scene Playlist panel. A plain click
   (or Enter/Space) on a Library track selects and previews it through the app's separate
   preview output path (default: Windows system output; never the OBS cable) at the preview
   volume (default 50%); Ctrl/Cmd/Shift selection changes the selection only. Previews are
   independent of OBS/main playback. Missing local files are skipped with a warning instead
   of playing; preview errors also show a warning.
4. **Scenes:** every OBS scene gets its own playlist automatically (an empty playlist plays
   silence). The playlist is always named after its scene and cannot be renamed (there is no
   rename path or command). In the
   Scenes panel pick the scene to edit (default = the live scene), add tracks, and choose
   what happens when the scene becomes active (fresh track, resume, restart). Shuffle/Ordered
   and Play/Pause live in the transport bar.
5. **Hear it (optional):** nothing plays on your speakers. To listen locally, right-click the
   *Scene Music* source in OBS → Advanced Audio Properties → Audio Monitoring → *Monitor and Output*
   (set it back to *Monitor Off* to keep it stream-only). Discord screen shares still only hear the
   default output device, so they do not hear the music.
6. **yt-dlp:** press **Install yt-dlp** (the button reads **Reinstall yt-dlp** once a path is installed) in Settings → YouTube to download the official
   Windows `yt-dlp.exe` into `config/tools/yt-dlp.exe` (the path is set for you and checked with
   `--version`). A manual path and `yt-dlp` on `PATH` also work: the app searches the path set in
   Settings → YouTube, then `yt-dlp.exe` beside the executable, then `PATH`.

### Layout variants

The panels are a Rune dock workspace: drag panes to redock or split, click a pane to select it
(accent outline), then press `~` (the unshifted backquote key; configurable) or
**Docks → Fullscreen selected pane** to maximize/restore it. Pane selection and the minimum
pane width (220 px) are unchanged. **Docks → Reset docks** restores the default. The default
layout is **V2 — Scenes first**; any saved layout wins, and `OMM_UI_LAYOUT=v1|v2|v3|v4` picks a
different default/reset preset. The layout file is written synchronously and atomically on
changes/exit, and **Reset docks** removes the saved file synchronously:

| Variant | Shape | Snapshot |
| --- | --- | --- |
| `v1` — Sketch | Library 28% · Scene Playlist 40% · Scenes 32% | [`docs/layouts/v1.png`](docs/layouts/v1.png) |
| `v2` — Scenes first (**default**) | Scenes 22% · Scene Playlist 46% · Library 32% | [`docs/layouts/v2.png`](docs/layouts/v2.png) |
| `v3` — Playlist workbench | Library 36% · right 64% stacked: Scene Playlist above Scenes | [`docs/layouts/v3.png`](docs/layouts/v3.png) |
| `v4` — Playlist focus | Scene Playlist 56% · right 44% stacked: Library above Scenes | [`docs/layouts/v4.png`](docs/layouts/v4.png) |

### Keyboard shortcuts

File → **Keyboard shortcuts** (default `F2`) opens the in-app screen (with a Play/Pause
button). Every non-media shortcut is configurable: click **Change**, press the key
combination (**Esc** cancels recording), and it saves immediately. Bindings are stored in a
canonical form (modifier/key aliases resolved, modifiers ordered, lowercased) so
`control+alt+p`, `alt+ctrl+p` and `Ctrl+Alt+P` are treated as the same chord. Invalid
combinations, conflicts with another enabled action, unmodified global shortcuts and `Esc` are
rejected with an inline error. The Global Play/Pause row has an **Enabled** switch, and
**Reset to defaults** restores the bindings below. Global registration errors appear on the
screen and as an error toast. Hardware media keys are fixed and not rebindable. While a text
field is focused, command-modifier chords (Ctrl/Alt/Super) and standalone non-text keys
such as `F1`, `F2` or Print Screen still fire; plain typing keys (Space, letters, `~`) stay
blocked so they type normally.

| Default binding | Action |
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

`Esc` closes an open menu/dialog/log first, then leaves Settings/Help/Shortcuts back to the
main screen, then clears the Scene Playlist item selection and the Library selection.
Clicking blank space in the Scene Playlist or Library panel also clears the selection.

`Delete` works on the main screen only (ignored while an overlay, menu, confirmation or Log
is open, while typing, or on other screens; configurable shortcuts keep precedence). With
selected Library tracks it opens the same `Confirm::RemoveTracks` confirmation dialog as the
footer **Delete** button. With a selected Scene Playlist item it removes that item from the
playlist immediately (same as the row/card ×; the library track and its file are untouched).
When both selections exist, the selected pane decides.

The tray icon has Show/Hide, Play/Pause and Exit.

### Views, covers, crossfades & themes

- **List vs Box:** Library and Scene Playlist each switch between **List** (rows with a small
  cover thumbnail) and **Box** (a cover-card grid) in Settings → Appearance. The choice is saved.
  Box cards center their cover, reserve a fixed two-line title area (titles wrap to two lines,
  max 2), keep equal heights across a row and place the remove button consistently. The cover
  fills the card's content box exactly with equal padding on all four sides (`Space::SM` = 6 px
  at 100%; cover 112 px, card 124 px wide; Mid card 124×188, Large 155×235); outer cards use
  `Radius::XL` (10 px) and inner covers `Radius::MD` (6 px) in both panels. Playing
  items get the accent wash and soft border; the selected item gets the accent border
  (selection wins) — no tiny indicator column or glyphs.
- **Item scale:** Settings → Appearance has one **Item scale** control (Small / Mid / Large,
  default Mid) that applies to both the Library and the Scene Playlist together (factor
  0.85 / 1.0 / 1.25). It applies immediately and persists in `settings.json`
  (`item_scale`; current schema v6). It scales item rows/cards, covers, titles, format tags,
  metadata/durations, badges, padding and gaps in the List and Box views; transport and
  panel chrome stay the same. Demo scenes: `demo-scaled` and `demo-box-scaled` (Large),
  `demo-scaled-small` (Small).

  ![Item scale set to Large in the Library and Scene Playlist](docs/screenshots/item-scaling.png)

- **Covers:** cover art loads lazily — embedded art or a folder/stem image for local files, the
  YouTube thumbnail for videos — and real covers are cached under `config/covers/` (files are
  `{hash16}-{size}.rgba`, read from cache across restarts). When a track has no real art, the
  engine supplies one of 8 deterministic showcase gradient covers chosen from the track's
  source identity + title (stable across restarts and cache eviction, never written to the
  disk cache); real art is still checked and preferred on reload. Visible rows/cards report
  their viewport visibility per panel (and clear it on unmount), the UI keeps a bounded LRU of
  the selected playlist's visible covers then the Library's, and the core re-emits cached or
  loaded covers on request after UI eviction. A temporary placeholder shows while loading;
  removing the last library track that uses a cached cover deletes its cache files. Demo
  fixtures use the same 8 showcase covers in List and Box views.
- **Library preview:** a plain click (or Enter/Space) on a Library row/card selects it and
  starts a Library preview through a separate preview output path — the Windows system
  default unless another endpoint is chosen in Settings → Audio — never the OBS cable, and
  without pausing or stopping OBS/main playback. Preview volume defaults to 50% and is
  adjusted live with the slider in the **Library preview** card of Settings → Audio
  (persisted in `settings.json` with the preview device; current schema v6). Ctrl/Cmd/Shift
  clicks build a multi-selection without starting or stopping a preview. Click the
  previewing selected track again, click blank Library space, press Esc, or remove the track
  to stop. Missing/unreadable local files show a warning toast and never start playback;
  preview decoder/device failures also show a warning. The preview mixer/decoder is spawned
  lazily on first preview and shut down when preview stops, ends or fails, so idle footprint
  is unchanged.
- **Unavailable files & playback failures:** playlists skip missing local files at pick time
  and log `Skipped N unavailable file(s) in playlist "<name>"`; when nothing is playable
  because local files are missing, a warning toast reads
  `Playlist "<name>" has nothing playable: N local file(s) not found on disk`. Decoder/source
  failures publish a `Playback failed: "<title>": <message>` warning toast, skip immediately to
  the next track within a bounded retry limit, and publish an error toast
  (`All tracks failed in playlist "<name>" (N consecutive failures)`) when every playable item
  has failed.
- **Crossfades:** Settings → Playback has a **Cut / Crossfade** choice for OBS scene
  switches plus one shared duration (default 500 ms, 0–2000 ms). Two switches share that
  duration: **Play / Pause** (default on — pause fades out, resume fades back in; the paused
  voice is held silent, not skipped, and pause/resume never fire track-end) and **Track
  changes** (default on — Next/Previous fade the old track out then the new one in; a
  natural track end fades the next one in). `0` ms or a switch off makes the change instant.
  Seek, device changes and failed-track skips never fade. A scene with no music fades out to
  silence; an outgoing held-paused voice is cut silently instead of being woken. During a
  fade the outgoing track's decoder stays alive until the fade ends (source cancellation is
  deferred by the fade length), so the full crossfade is audible; immediate changes cancel
  the old source right away.
- **Custom themes:** Settings → Appearance lists the five built-in palettes plus custom
  themes from `config/themes/*.json`. Use **Import theme…** to add a JSON file, **New theme
  template** to create `config/themes/custom-theme.json` from Graphite, **Reload** to pick
  up hand edits without restarting, and the delete control in the **Custom themes** list
  below the cards (kept outside the theme cards, so all cards stay equal height) to remove
  a custom theme after confirming **Delete theme?** A custom theme uses the same template as the built-ins — `name` (optional), `light`, and 16
  `#RRGGBB` tokens: `bg`, `panel`, `panel_deep`, `card`, `card_hover`, `field`, `border`,
  `border_soft`, `text`, `muted`, `faint`, `accent`, `accent_soft`, `purple`, `amber`,
  `red`. The file name (lowercase letters, digits, `-`, `_`) becomes the theme id; built-in
  ids are reserved, invalid files are skipped with a log warning, and a missing selected
  theme falls back to Graphite.

![Settings — Appearance with built-in and custom themes](docs/screenshots/settings-appearance.png)

- **Playlist editing:** drag rows/cards up and down to reorder; List rows also have
  **Move up** / **Move down** buttons, and in either view you can focus an item and press
  `Alt+↑` / `Alt+↓` to move it. Drag a track/card (or the selection) from Library onto Scene
  Playlist to add it. Clicking an item highlights it; clicking blank space or pressing `Esc`
  clears the selection. Select an item and press `Delete` to remove it from that scene's
  playlist only (same as the row/card ×; the library track stays).
- **Custom titlebar & status:** the titlebar has a full-width 1 px bottom divider; the OBS
  connection status lives in the status bar only (not duplicated in the Scenes panel), and
  the Scenes cards show just the track count (`♪ Empty` / `♪ N tracks`). While connected the
  status bar reads `OBS connected · WebSocket {version}`, Settings → OBS shows
  `Connected to OBS (WebSocket {version})`, and the Log records the same line — that version
  is the obs-websocket version from OBS's Hello frame, not the OBS Studio version. Toasts
  appear at the top-right below the titlebar, wrap long messages, and dismiss on click or the
  close button; each kind has its own icon, tone and fill (Success check, Info music note,
  Warning triangle, Error a distinct error glyph) and bursts queue instead of overwriting a
  visible toast; errors use the full message text. A playback error chip shows "Playback
  error" (full text in its tooltip) and opens the Log.

![Settings — Playback with interactive scene-entry choices and crossfade controls](docs/screenshots/settings-playback.png)

### Accessibility & keyboard

- **Keyboard activation:** `Tab` moves focus; `Enter` or `Space` activates the focused
  control. This works for Settings tabs, theme cards, Playback scene-entry choices,
  Library/Playlist rows and cards, scene cards, group toggles, the playback error chip, toast
  close and titlebar caption buttons. In Settings, arrow keys move between tabs; on the
  Playback scene-entry radio rows, arrow keys move between Fresh / Resume / Restart. A
  focused Scene Playlist item (List or Box) moves with `Alt+↑` / `Alt+↓`. On the main screen,
  `Delete` opens the confirmed library removal dialog for selected Library tracks, or
  removes the selected Scene Playlist item from that playlist (the selected pane takes
  precedence when both selections exist; ignored with nothing selected, on other screens,
  while typing, or with an overlay open).
- **Readable contrast:** all five built-in palettes (including the light Latte palette) keep
  `muted` and `faint` text at WCAG AA (≥ 4.5:1) on `bg`, `panel`, `panel_deep`, `card` and
  `card_hover` while preserving the text → muted → faint hierarchy; the light semantic inks
  (`accent_text`, `purple_text`, `amber_text`, `red_text`) also meet AA on light surfaces.
  The Library List view highlights the playing row the same way as Scene Playlist (accent
  wash + soft border; selection gets the accent border).
- **Playback feedback:** the transport subtitle is labelled (`Scene: <name>`, or
  `No active scene playlist`); when no scene playlist is active (OBS offline or an empty
  state) the Shuffle/Ordered mode segment is visibly disabled and non-interactive. The
  status bar prefixes the last log line with `Last log:` and shows it in readable form (no
  raw `info` label; `Warning:`, `Error:` or `Debug:` prefixes for those levels; the Log
  dialog keeps uppercase level labels), and the Log is consistently called "Log" in the
  status bar, dialog and Help.

### Resource usage (measured on the dev PC, release build, review round 5)

| State | Private working set | Private bytes (commit) | Notes |
| --- | --- | --- | --- |
| Window open, idle (OBS offline) | ~15.0 MB | ~19.1 MB | fresh temp config, empty library |
| Hidden in tray, idle | ~3.5 MB | ~19.7 MB | trimmed with `EmptyWorkingSet`; stable across repeated samples |
| Window open + streaming a local file | ~17.5–17.9 MB | ~21.7–22.3 MB | mock OBS on an alternate port; 48 kHz stereo WAV; CPU ~2.1% while visible |
| Hidden in tray + still streaming | ~3.9–4.0 MB | ~21.9–22.4 MB | playback continues; CPU ~0.5–1.0% of one core |

Measured with a local mock OBS server on an alternate port (OBS's 4455 was untouched) and a
40 s 48 kHz stereo WAV; volume was set to 0 so no tone played while OBS was running. Private
working set is the `\Process(obs-music-manager)\Working Set - Private` counter; private bytes
is `GetProcessMemoryInfo` PrivateUsage. These numbers replace the earlier round-3 figures,
which predated the round-4/5 UI changes, lazy device enumeration and the tray trim.

**Budget note:** all three SPEC §1.1 memory budgets are met: hidden idle ~3.5 MB (≤ 12 MB),
window idle ~15.0 MB (≤ 20 MB), and streaming ~17.5–17.9 MB window / ~3.9–4.0 MB hidden
(≤ 30 MB flat). Hidden streaming CPU was ~0.5–1.0% of one core (under the <2% target);
window-visible streaming sampled ~2.1% while repainting progress with the window open.

The UI defaults to Rune's CPU painter for the lowest memory (set `RUNE_CPU_FIRST=auto` or
`0` to use the GPU renderer instead: ~54 MB private working set on this PC).

Memory is also kept down by loading less work at startup: the Settings → Audio device
picker list is enumerated lazily (only when Settings → Audio is opened or **Refresh
devices** is pressed). The core still resolves the selected output device and the CABLE
capture endpoint once at startup; the UI reads the early loaded-settings signal
(`CoreHandle::startup_settings`, bounded 400 ms) so `start_minimized` is honoured even if
device enumeration is slow. Hiding the window to the tray or starting minimized trims
resident pages with `EmptyWorkingSet` while playback and the engine keep running. Library
preview also spawns its preview mixer/decoder lazily on the first preview and tears them
down when preview stops/ends/errors, so the idle figures above are unchanged.

### Tests

```powershell
cargo test                                                   # lib tests + end-to-end MVP flow
cargo test --test mvp_flow -- --ignored --nocapture          # live YouTube through the core (network + yt-dlp)
cargo test --lib source:: -- --ignored --nocapture           # live YouTube source tests
```

Current verified counts: **505 library tests passed** (5 ignored live YouTube) + doc tests
(0); `tests/mvp_flow.rs` 1 passed (1 ignored live YouTube). `tests/mvp_flow.rs` drives the real
core, audio mixer, decoder and OBS worker against a mock obs-websocket server: scene switch
playback, shuffle/ordered, pause persistence, resume/restart, seek, OBS source setup and
persistence. It expects VB-Audio Virtual Cable to be installed.

Continuous integration (`.github/workflows/ci.yml`) has a Rust job that runs formatting,
clippy, library tests, doc tests and compiles `mvp_flow` (it does not run the live
audio/OBS flow), plus a separate `plugin` job on Windows that sparse-clones OBS 33.0.3
headers, generates a stub `obs.lib`, builds the plugin DLL, tone client, host tests and pipe
integration test, and runs CTest (2 tests). Locally, `scripts\ui-smoke.ps1` runs a headless
UI smoke pass over 17 demo scenes at 1280×800 and 960×600 and checks the snapshot PNGs and
accessibility-tree keys (currently 34/34 runs).

### Native OBS plugin (F-01 — Phase 0 proof only)

`plugin/` holds the **Phase 0 proof** for the native OBS audio source plugin specified in
[`docs/BACKLOG.md`](docs/BACKLOG.md) §5 (GPL-2.0-or-later; own `plugin/LICENSE`). It is a
C++17 OBS Studio 33+ source plugin (`obs-music-manager.dll`, source id
`obs_music_manager_source`, display name **Obs Music Manager (Direct)**) that connects as a
named-pipe client to `\\.\pipe\obs-music-manager-audio-v1` (protocol v1) and outputs
48 kHz stereo f32 planar audio to OBS. The protocol, ring and playout logic are pure C++17
headers (`plugin/src/{protocol.h, ring.h, playout.h}`) covered by host unit tests
(`plugin-tests.exe`, 1175 checks) and a host named-pipe integration test
(`plugin-pipe-tests.exe`, 4 scenarios); CTest runs both tests (`plugin_tests` and
`plugin_pipe_tests`): framing/validation, handshake/state/audio sanitization, ring
overflow/prefill/underrun, playout cadence/stall resync, and the pipe handshake/credit/PONG
flow. The playout thread uses a resynchronizable 100 Hz clock on a high-resolution waitable
timer (coarse fallback only), and pipe teardown cancels pending overlapped I/O and joins
threads before closing the handle. The named-pipe handshake is app-first: the app/server
creates the pipe and sends its app `HELLO` first; the plugin connects as a client, rejects
any first frame that is not `HELLO`, validates the app `HELLO`, then sends its own `HELLO`,
`CREDIT(8)`, periodic `STATUS` and answers `PING` with `PONG`.
`plugin/tools/tone_client.cpp` builds a throwaway `plugin-tone.exe` test client that plays
the app side (app `HELLO` first) and streams a 440 Hz stereo tone with a concurrent reader
validating plugin HELLO/CREDIT/STATUS/PONG/ERROR and CREDIT-based flow control (default
15 s, up to 300 s). It requires at least one matching `PONG` (750 ms wait at the end) and
exits non-zero on a missing or mismatched `PONG`, plugin `ERROR`, credit/timeout, write or
reader failure. `OMM_PIPE_NAME` overrides the pipe name for tests (default unchanged).
`plugin/tests/pipe_integration_tests.cpp` → `plugin-pipe-tests.exe` runs a mock plugin on a
private pipe and checks a valid handshake/credit/PONG run (exit 0) plus missing PONG, wrong
nonce and plugin ERROR (all non-zero); it needs no OBS. CTest now runs 2 tests:
`plugin_tests` (1175 checks) and `plugin_pipe_tests` (4 scenarios).

Build it with `powershell -ExecutionPolicy Bypass -File plugin\build.ps1` (requires VS2022
C++ desktop workload, CMake, Git, and an installed OBS 33+; see
[`plugin/README.md`](plugin/README.md) for build/install/test details). `-HostTestsOnly`
builds only the host tests, pipe integration test and tone client (no OBS SDK), and
`-StubObsImportLib` is the CI path that generates a stub `obs.lib` and builds the full
plugin DLL + tone client + tests.
Phase 0 was verified
end-to-end on a portable OBS 33.0.3 copy: the plugin loaded, the source appeared in the
Audio Mixer, the handshake reported `plugin 0.1.0, protocol 1, OBS 33.0.3`, and a 6 s OBS
recording captured the 440 Hz tone (mean −15.1 dB / max −11.4 dB) with no WASAPI or
VB-Cable path involved. Handshake-to-first-audio-output latency inside the plugin was 26 ms.

**Not done yet:** the app does not send its playback into the pipe (Phase 1), there is no
app-managed OBS setup/route UI (Phase 2), no installer/upgrade/uninstaller (Phase 3), and no
hardening/E2E measurement (Phase 4). The default audio route remains VB-Cable, and a
manual install target is `C:\ProgramData\obs-studio\plugins\obs-music-manager\` (or
`<portable OBS>\plugins\obs-music-manager\`); OBS must be restarted to load or reload it.

## Hard requirements

- **Scene-aware playback.** Switching the OBS program scene switches the playlist, with a
  crossfade by default (configurable to Cut, shared duration default 500 ms). A scene with no
  music fades out and stays silent. Play/Pause and track changes also crossfade by default
  (each switchable in Settings → Playback).
- **One playlist per scene**, created automatically for every OBS scene and always named after
  the scene (there is no rename path or command); one track can sit in several scene playlists.
- **Library.** Every imported track lives here, even when it is in no playlist. Import audio
  files or whole folders (scanned recursively on a worker thread) with the buttons or by
  dragging files/folders onto the window; local files are referenced by path, never copied
  or moved, and record their duration on import (seekable locally, with missing durations
  backfilled at startup). Supported: MP3, WAV, FLAC, OGG, M4A/AAC, AIFF/AIF, MP4/MKV audio
  (no Opus). YouTube URLs are saved as playable items and streamed; playlist URLs expand into
  one item per video when added. Tracks can be organized into Discord-style collapsible
  groups (library only), shown as List rows or a Box cover grid with lazy covers and
  an item-scale preset (Small / Mid / Large, applied to both panels).
- **Per-playlist options.** Shuffle or ordered playback (with no immediate repeat), Pause (stays
  paused until unpaused), and what happens when the scene becomes active again: fresh track
  (default), resume where it left off, or restart the playlist. Mode and Play/Pause live in the
  transport bar.
- **Stream-only playback.** Local files are decoded from disk as they play; YouTube items are
  decoded from the network. No track is ever loaded into RAM whole and there is no preload cache.
  Memory stays flat regardless of track length. Library preview uses the same stream-only
  decoder/source path.
- **Audio routes to OBS by one cable.** Scene/playlist playback goes to exactly one OBS source
  through the VB-Audio Virtual Cable, never to speakers; the only way to hear playlist
  playback locally is OBS's own audio monitoring for that source. Fresh settings pick
  `CABLE Input` automatically when present; changing the output device in Settings → Audio
  (including choosing Windows default) is saved as an explicit choice and kept across
  restarts. Library preview is separate:
  it plays directly to the preview output device (Windows system output by default), never
  the OBS cable, and never pauses or changes OBS/main playback.
- **Clean exit.** Quitting from File → Exit, `Ctrl+Q`, the tray menu, or closing the window
  (when not hiding to tray) flushes pending saves and shuts the audio and OBS workers down
  deterministically; minimizing to the tray keeps playback running. Dock layout is saved
  synchronously and atomically.
- **Library preview.** Plain click or Enter/Space on a Library item selects and previews it
  through the separate preview output path at its own volume (default 50%, live-adjusted in
  Settings → Audio); the endpoint defaults to Windows system output and is independently
  selectable (persisted as `preview_device`/`preview_device_name`). Ctrl/Cmd/Shift
  multi-selection only selects; clicking the previewing track again, Esc, blank Library
  space, or removing the track stops preview. Missing local files warn and are not played.
  The preview mixer/decoder is created lazily and torn down when preview stops/ends/errors.
- **Tiny footprint.** Rust, no webview, no Electron. Low memory and CPU (see Resource usage
  for the measured figures; all three SPEC memory budgets are met).
- **OBS-style workspace.** Panels are docks: rearranged by dragging, click a pane then press `~`
  (or the configured fullscreen shortcut) to fill the workspace, and **Reset docks** restores
  the default layout.
- **Look and feel:** dark, compact style with five built-in palettes (Graphite, Macchiato,
  Mocha, Frappe, Latte) plus custom themes imported from JSON, built with
  [Rune](https://github.com/anomalyco/rune).
- **Menus.** Top-left: File → Settings, Help, Keyboard shortcuts, Exit. Docks → Reset docks,
  Fullscreen selected pane. Help & Guide opens from File → Help or `F1`.
- **Keyboard & media keys.** Every non-media shortcut is configurable in File → Keyboard
  shortcuts, including the global Play/Pause (default `Ctrl+Alt+P`, works while hidden to
  tray; can be disabled) and the pane fullscreen (default unshifted backquote, shown as `~`).
  Hardware media Play/Pause, Next and Previous keys are fixed. `Esc` closes overlays/screens
  and clears selection. `Delete` removes selected Library tracks (confirmed) or the selected
  Scene Playlist item (removed from that playlist only, library untouched).
- **YouTube without manual setup.** Settings → YouTube downloads the official Windows `yt-dlp.exe`
  into `config/tools/` and verifies it; yt-dlp is never bundled in the repo. YouTube playback
  requests AAC/MP4 audio only (Symphonia has no Opus decoder, and there is no `/best` fallback):
  a video that offers only Opus/WebM fails to resolve with a clear "No AAC/MP4 audio stream
  is available…" error. yt-dlp metadata calls are time-limited, so a stalled resolve is killed
  with a readable error (`yt-dlp did not respond within <N>s`) instead of hanging.

## Credits & licenses

Every third-party component and external tool is listed with its license in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) and in the app under Settings → About, in one
credits card with grouped sections for User interface, Audio, Networking & data and External
tools, each entry with a license pill. The notices file is a package/license summary generated
from `Cargo.lock`; full license texts live in each package's repository and are not bundled.
yt-dlp is downloaded
on demand from its official GitHub release (public domain / Unlicense) and is not bundled. The
OBS plugin in `plugin/` is a separate GPL-2.0-or-later component with its own `plugin/LICENSE`
(it is not linked into the MIT app executable). The
application icon (`assets/icon.png`, `assets/app.ico`) is original artwork generated by
`assets/make_icon.py`; the Windows executable embeds it together with version metadata via the
`winres` build tool (MIT, build-time only).

## Docs

| File | Contents |
| --- | --- |
| [`SPEC.md`](SPEC.md) | Behaviour contract: constraints, resource budgets, architecture, data model, playback rules, YouTube/OBS setup, UI requirements, settled decisions |
| [`docs/BACKLOG.md`](docs/BACKLOG.md) | Post-MVP backlog (F-01…F-25 incl. native OBS plugin, Streamer.bot integration spec, F-24 per-track + per-scene volume spec) and the feature-add playbook |
| [`docs/AUDIO_ROUTING.md`](docs/AUDIO_ROUTING.md) | The ways to get audio from the app into a single OBS source, compared, with the recommendation and F-01 Phase 0 proof status |
| [`plugin/README.md`](plugin/README.md) | F-01 Phase 0 OBS plugin proof: build, install, test, limitations (GPL-2.0-or-later, own `plugin/LICENSE`) |
| [`docs/layouts/compare.html`](docs/layouts/compare.html) | Side-by-side preview of the four dock layout variants (`docs/layouts/v1..v4.png`) |
| [`scripts/ui-smoke.ps1`](scripts/ui-smoke.ps1) | Headless UI smoke test over 17 demo scenes at 1280×800 and 960×600 (PNG + tree key checks) |
| [`.github/workflows/ci.yml`](.github/workflows/ci.yml) | Windows CI: Rust job (fmt, clippy, lib/doc tests, compile `mvp_flow`) + plugin job (stub-link full DLL, tone client, host + pipe integration tests via CTest) |
| [`AGENTS.md`](AGENTS.md) | Agent guide: commands, gotchas, architecture, conventions |
| [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) | Open-source components and licenses (all `Cargo.lock` Rust packages, build-time tools, separate GPL-2.0-or-later `plugin/` OBS plugin, yt-dlp, VB-Audio, OBS; icon is original artwork) |

`plan.md` (current work list) and `context.md` (session handoff) are local planning files and are
gitignored.
