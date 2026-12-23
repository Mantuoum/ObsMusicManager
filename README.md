# Obs Music Manager (working title)

A tool to create & manage scene music playlists in obs,
Standard obs doesent come with playlist sources— hence this exists


## Setup

1. **OBS:** Menu bar > Tools > Websocket server settings
    - Port: 4455
    - Set a password as you wish (or not)
    - Try setting a password if connecting without a password fails
2. **Install VB-Cable**: Install (VB Cable)[https://vb-audio.com/Cable/]
    - Restart PC if needed (but its ok I know you're lazy)
3. **App:** Menu/Title bar > File > Settings
    - Enter the same credientials that you saw in obs websocked server settings.
    - Save and click `reconnect` If it hasn't connected yet
    - Click `Set up OBS Source`
    - This will create an audio input capture with `Cable Output` in all scenes in obs

## Use

1. **Import all your stream music**:
    - Drag a folder or multiple files into the app to import them into the library
2. **Add to scene playlists**
    - Each scene has a playlist and it will play on stream when you switch to that scene
        - Works with MP3, WAV, FLAC, OGG Vorbis, M4A/AAC, AIFF/AIF and MP4/MKV audio containers [no Opus so no minecraft sfx :( ];
        - You dont nessasarily have to have music for every scene ofc
3. **Playback Stuff**
    - To hear your own music playing in obs, click the headphone icon next to source `monitor` you can toggle it :)
    - To be able to directly play youtube videos, go to `Yotutube` in App settings and Click `Install yt-dlp`
    - You can also hear your own music in library for previewing it by clicking on a track. Press `Esc` to stop playback for this.
    - Play/Pause controls Exist in Keyboard shortcuts which you can pull up by pressing `f2`
    - Press `f1` for guide.

## Build & run

Requirements: Windows 10/11 x64, Rust 1.92+ (MSVC toolchain), [OBS Studio 28+](https://obsproject.com/),
[VB-Audio Virtual Cable](https://vb-audio.com/Cable/), and [yt-dlp](https://github.com/yt-dlp/yt-dlp)
for YouTube videos (auto-install from Settings → YouTube, or on `PATH`). Optional: `ffmpeg` on `PATH`
only for the test fixtures.

```powershell
cargo build --release
target\release\obs-music-manager.exe      # config/ is created beside the exe
```

The release executable uses the Windows GUI subsystem, so launching it opens no console window;
debug builds keep the console for logs. The first build compiles Rune from git and takes a while
(5–15+ minutes); later builds are fast.

## Features

- **Themes**: A custom theme uses the same template as the built-ins — name (optional), light, and 16 #RRGGBB tokens: bg, panel, panel_deep, card, card_hover, field, border, border_soft, text, muted, faint, accent, accent_soft, purple, amber, red. The file name (lowercase letters, digits, -, _) becomes the theme id; built-in ids are reserved, invalid files are skipped with a log warning, and a missing selected theme falls back to Graphite.
- **Crossfades**: settings → playback has a cut/crossfade choice for OBS scene switches plus one shared duration (default 500 ms, 0–2000 ms).
- **Playlist editing**: drag rows/cards up and down to reorder
- Oh yeah also its pretty low resource so all the low end pc people can also use it while streaming.

## Planned

- I'm trynna make the setup easier, Trying to get rid of the VB Cable dependance right now so you dont have to install another software just to use this.

## Credits
Every third-party component and external tool is listed with its license in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) and in the app under Settings → About
- OBS plugin in `plugin/` is a separate GPL-2.0-or-later component with its own `plugin/LICENSE` (it is not linked into the MIT app executable)

Let me tell you something - THis LINE IS 67th line AYY LESS GOO SIXX SEVENN

## Docs

| File | Contents |
| --- | --- |
| [`SPEC.md`](SPEC.md) | Behaviour contract: constraints, resource budgets, architecture, data model, playback rules, YouTube/OBS setup, UI requirements, settled decisions |
| [`docs/BACKLOG.md`](docs/BACKLOG.md) | Post-MVP backlog (F-01…F-25 incl. native OBS plugin, Streamer.bot integration spec, F-24 per-track + per-scene volume spec) and the feature-add playbook |
| [`docs/AUDIO_ROUTING.md`](docs/AUDIO_ROUTING.md) | The ways to get audio from the app into a single OBS source, compared, with the recommendation and F-01 Phase 0 proof status |
| [`plugin/README.md`](plugin/README.md) | F-01 Phase 0 OBS plugin proof: build, install, test, limitations (GPL-2.0-or-later, own `plugin/LICENSE`) |
| [`docs/layouts/compare.html`](docs/layouts/compare.html) | Dock layout variant descriptions (screenshots are generated locally, not committed) |
| [`scripts/ui-smoke.ps1`](scripts/ui-smoke.ps1) | Headless UI smoke test over 17 demo scenes at 1280×800 and 960×600 (PNG + tree key checks) |
| [`.github/workflows/ci.yml`](.github/workflows/ci.yml) | Windows CI: Rust job (fmt, clippy, lib/doc tests, compile `mvp_flow`) + plugin job (stub-link full DLL, tone client, host + pipe integration tests via CTest) |
| [`AGENTS.md`](AGENTS.md) | Agent guide: commands, gotchas, architecture, conventions |
| [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) | Open-source components and licenses (all `Cargo.lock` Rust packages, build-time tools, separate GPL-2.0-or-later `plugin/` OBS plugin, yt-dlp, VB-Audio, OBS; icon is original artwork) |

`plan.md` (current work list) and `context.md` (session handoff) are local planning files and are
gitignored.