# Obs Music Manager (working title)

A tool to create & manage scene music playlists in obs,
Standard obs doesent come with playlist sources— hence this exists


## Setup

1. **OBS:** Menu bar > Tools > Websocket server settings
    - Port: 4455
    - Set a password as you wish (or not)
    - Try setting a password if connecting without a password fails
2. **App:** Menu/Title bar > File > Settings
    - Enter the same credientials that you saw in obs websocked server settings.
    - Save and click `Reconnect` If it hasn't connected yet
    - Fresh installs use the **OBS plugin (direct)** route by default — no cable needed
    - In the OBS tab click `Install plugin` (the button turns into `Update plugin` / `Reinstall plugin` depending on state; its manual, nothing installs by itself; Windows might ask for admin permission, thats normal)
    - Follow the step-by-step wizard: connect to OBS, install the plugin, then `Set up OBS source`. It creates `Scene Music (Direct)` — or reuses an existing Obs Music Manager plugin source — in all your scenes with monitoring off
    - Portable OBS? use `Choose OBS folder…` (or `Use automatic discovery` to forget a bad folder). If OBS is open and idle the installer closes/reopens it nicely; if you're streaming/recording it waits until you click `Restart OBS now`
    - Once you're set up, **Automatic source management** (on by default) keeps the source in your scenes for you: it adds it to every non-excluded scene that has songs and swaps sources if you switch route. Turn it off or manage scenes in the separate **Scene exclusions** card (collapsed by default — expand it to toggle each scene's `Included`/`Excluded` switch, on = included): excluded scenes are hidden from the main Scenes/Scene Playlist views, play silence when OBS switches to them, and the app's source is removed from them. Manual `Remove source from all scenes` pauses automatic placement until you hit `Set up OBS source`, switch route, or toggle the switch
3. **Optional — use VB-Cable instead of the plugin**
    - Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) — Restart PC if needed (but its ok I know you're lazy)
    - In Settings > OBS switch Audio route to `VB-Cable (optional)` and click `Set up OBS source`. This creates an audio input capture with `Cable Output` in scenes with songs
    - Upgrading from an old version? Old settings without a route stay on VB-Cable, fresh installs start on the plugin
4. **Not sure?** Press `f1` in the app — the Help & Guide explains the steps better than I do

## Use

1. **Import all your stream music**:
    - Drag a folder or multiple files into the app to import them into the library
2. **Add to scene playlists**
    - Each scene has a playlist and it will play on stream when you switch to that scene
        - Works with MP3, WAV, FLAC, OGG Vorbis, M4A/AAC, AIFF/AIF and MP4/MKV audio containers [no Opus so no minecraft sfx :( ];
        - You dont nessasarily have to have music for every scene ofc
3. **Playback Stuff**
    - To hear your own music playing in obs, click the headphone icon next to source `monitor` you can toggle it :) (on the plugin route the source is `Scene Music (Direct)`, same monitoring trick)
    - To be able to directly play youtube videos, go to `Yotutube` in App settings and Click `Install yt-dlp`
    - You can also hear your own music in library for previewing it by clicking on a track. Press `Esc` to stop playback for this. (preview always uses its own normal output device, never the plugin/cable)
    - Play/Pause controls Exist in Keyboard shortcuts which you can pull up by pressing `f2`
    - Press `f1` for guide.

## Build & run

Requirements: Windows 10/11 x64, Rust 1.92+ (MSVC toolchain), [OBS Studio 33+](https://obsproject.com/) for the
default direct OBS plugin route, and [yt-dlp](https://github.com/yt-dlp/yt-dlp) for YouTube videos (auto-install from
Settings → YouTube, or on `PATH`). Optional: [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) if you pick that
route instead, and `ffmpeg` on `PATH` only for the test fixtures.

```powershell
cargo build --release
target\release\obs-music-manager.exe      # config/ is created beside the exe
```

The release executable uses the Windows GUI subsystem, so launching it opens no console window;
debug builds keep the console for logs. The first build compiles Rune from git and takes a while
(5–15+ minutes); later builds are fast.

Test state (2026-12-29): `cargo test --lib` 822 passed / 0 failed / 5 ignored,
`tests/mvp_flow.rs` 1 passed / 1 ignored (needs VB-Audio Virtual Cable), doc tests 0, plugin CTest 2 tests,
and UI smoke covers 72 demo scenes × 2 sizes = 144 headless runs (all pass).
Release build idle measurements have not been re-measured on this build yet; the earlier baseline on the
previous build (temp config, OBS not connected) was hidden tray ~15.7 MB RAM / 0% CPU and window ~19.4 MB private / ~49 MB working set / ~0.03% CPU (all cores).

Release zips also ship a `plugin\` folder beside the exe (`obs-music-manager.dll`, `LICENSE`,
`README.txt`) — thats the OBS plugin payload, plus there's a standalone plugin zip.
Want to build the plugin yourself? You need OBS Studio 33+, VS2022 with the C++ workload and CMake;
run `powershell -ExecutionPolicy Bypass -File plugin\build.ps1` (details in `plugin/README.md`).

## Features

- **OBS plugin (direct) audio route (default)**: Settings → OBS has the Audio route choice between `OBS plugin (direct)` (default on fresh installs) and `VB-Cable (optional)`. The plugin route sends playback straight from the app into a small bundled OBS source (`Obs Music Manager (Direct)`) over a local pipe — no virtual cable or audio input capture source needed. Install/Uninstall is manual from Settings → OBS (it never auto-installs; health chips, folder picker and Uninstall sit behind the collapsed `Show details` toggle while the primary status and action stay visible), switching routes mid-song keeps the same track/position (paused stays paused), and Settings → OBS periodically checks whether the plugin files are installed, loaded by OBS, and communicating (detect-and-guide only, with honest version/outdated/error states). If the plugin link drops or is incompatible the main window/status bar warns you instead of just going quiet. Nothing switches routes automatically. Existing settings from before this change stay on VB-Cable.
- **Automatic OBS source management + scene exclusions**: Settings → OBS has a simple switcher — it keeps the active route's source in non-excluded scenes that have songs (creating it if needed, swapping sources when you change route, never re-enabling a scene item you disabled in OBS; the source stays in place if a playlist later becomes empty) and starts the scene's playlist when it adds the source to the live scene while playback is stopped (not if you pressed Stop yourself). A separate **Scene exclusions** card (collapsed by default behind its header toggle) toggles each scene's `Included`/`Excluded` switch (on = included): excluded scenes are hidden from the Scenes panel, Scene Playlist and the Library's playlist menu, play silence when OBS switches to them (transport shortcuts/media keys/tray controls do nothing while an excluded scene is live), and the app's source is removed from them (their saved playlists are kept). While OBS is connected the app polls source presence every 1.5s (scene presence scan about every 6s) to keep status live. Top-level scene items only (stuff inside OBS groups is left alone). `Remove source from all scenes` asks first and pauses automatic placement until you `Set up OBS source`, switch route, or toggle the switch; if an automatic change fails, the error shows in the card and wizard instead of spamming toasts. Setup Done also shows up automatically once your scenes have the source, even after a restart.
- **Themes**: 11 built-in palettes — dark: Graphite, Macchiato, Mocha, Frappe, Ember, Mosslight, Foundry; light: Latte, Nordic Frost, Oatgrass, Lavender Haze. Hit `Create theme` in Settings → Appearance to open the Theme maker (or `Edit` on a custom theme row): name it, pick Dark/Light, start from any built-in/custom palette, tweak the 16 `#RRGGBB` colours with a live preview and non-blocking contrast hints, then `Save theme`. Nothing touches disk while you edit. Custom themes live in `config/themes/{id}.json` (same template as the built-ins; invalid files are skipped with a log warning, and a missing selected theme falls back to Graphite). There's also a pack of 14 ready-to-import themes in `themes/` (9 dark + 5 light) with a preview page and install steps.
- **Crossfades**: settings → playback has a cut/crossfade choice for OBS scene switches plus one shared duration (default 500 ms, 0–2000 ms).
- **Playlist editing**: drag rows/cards up and down to reorder
- Oh yeah also its pretty low resource so all the low end pc people can also use it while streaming.

## Planned

- I'm trynna make the setup easier. The direct OBS plugin route is the default now (with a nice checklist/wizard in Settings → OBS), so you can skip VB-Cable completely — it's still there as an option if you prefer it. Next up is whatever feels most useful from the feature overview / backlog (copy playlist to other scenes, per-track volume, Streamer.bot integration and more).

## Credits
Every third-party component and external tool is listed with its license in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) and in the app under Settings → About
- OBS plugin in `plugin/` is a separate GPL-2.0-or-later component with its own `plugin/LICENSE` (it is not linked into the MIT app executable)

Let me tell you something - THis LINE IS 86th line AYY LESS GOO EIGHTY SIX

## Docs

| File | Contents |
| --- | --- |
| [`SPEC.md`](SPEC.md) | Behaviour contract: constraints, resource budgets, architecture, data model, playback rules, YouTube/OBS setup, UI requirements, settled decisions |
| [`docs/BACKLOG.md`](docs/BACKLOG.md) | Current-state notes, post-MVP backlog (F-01…F-25, F-01 native OBS plugin landed, Streamer.bot integration spec, F-24 per-track + per-scene volume spec) and the feature-add playbook |
| [`docs/PLANNED_FEATURES_OVERVIEW.html`](docs/PLANNED_FEATURES_OVERVIEW.html) | Plain-language overview of every backlog feature (status, tiers, effort) plus advisory QOL ideas — open in a browser, works offline |
| [`docs/AUDIO_ROUTING.md`](docs/AUDIO_ROUTING.md) | The ways to get audio from the app into a single OBS source, compared, with the current plugin-default route and direct OBS plugin (F-01) status |
| [`plugin/README.md`](plugin/README.md) | OBS plugin: how the app uses it, payload layouts, build/install/test steps, behavior and limitations (GPL-2.0-or-later, own `plugin/LICENSE`) |
| [`themes/README.md`](themes/README.md) | The 14-theme importable pack (9 dark + 5 light): install steps, the 6 themes now built into the app, how themes render |
| [`themes/preview.html`](themes/preview.html) | Self-contained contact sheet showing all 14 pack themes and their tokens — open in a browser, works offline |
| [`docs/layouts/compare.html`](docs/layouts/compare.html) | Dock layout variant descriptions (screenshots are generated locally, not committed) |
| [`scripts/ui-smoke.ps1`](scripts/ui-smoke.ps1) | Headless UI smoke test over 72 demo scenes at 1280x800 and 960x600 (PNG + tree key checks) |
| [`.github/workflows/ci.yml`](.github/workflows/ci.yml) | Windows CI: Rust job (fmt, clippy, lib/doc tests, compile `mvp_flow`) + plugin job (stub-link full DLL, tone client, host + pipe integration tests via CTest) |
| [`AGENTS.md`](AGENTS.md) | Agent guide: commands, gotchas, architecture, conventions |
| [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) | Open-source components and licenses (all `Cargo.lock` Rust packages, build-time tools, separate GPL-2.0-or-later `plugin/` OBS plugin, yt-dlp, VB-Audio, OBS; icon is original artwork) |

`plan.md` (current work list) and `context.md` (session handoff) are local planning files and are
gitignored.
