# Obs Music Manager (working title)

A small Windows tray app that follows OBS Studio's active program scene over
obs-websocket and plays the matching scene playlist into one OBS audio source.

**Status:** MVP in active development. The behaviour contract is [`SPEC.md`](SPEC.md);
post-MVP plans are in [`docs/BACKLOG.md`](docs/BACKLOG.md).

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

`plan.md` (current work list) and `context.md` (session handoff) are local planning files
and are gitignored, following the SoundDeck workflow.
