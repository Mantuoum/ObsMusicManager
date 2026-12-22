# Backlog & ext specs

Post-MVP features, the Streamer.bot integration spec, the playbook every new feature
follows, and the specs for F-24 (per-track + per-scene volume) and F-01 (native OBS audio
source plugin, implementation-ready spec in §5). The behaviour contract for
what exists today is [`../SPEC.md`](../SPEC.md); the current work list is the local
(gitignored) `plan.md`.

Items F-11 (library groups), F-16 (YouTube playlist expansion) and F-02 (crossfade
transitions) were promoted into the MVP on 2026-12-21/22 and are specified in `SPEC.md`.
Review round 3 extended F-02 with Play/Pause and track-change crossfade switches; only
gapless/pre-open track chaining remains future. F-03 (global hotkeys + media keys) is
**delivered** in the MVP (review round 3): every non-media app shortcut is configurable in
File → Keyboard shortcuts (including the runtime-registered global Play/Pause, default
`Ctrl+Alt+P`, with an enable switch) and the hardware media Play/Pause/Next/Previous keys
work and remain fixed. F-14 (themes) is **delivered** in the MVP (review round 3): the
five built-in palettes plus custom themes loaded from `config/themes/{id}.json` using the
same token template (import/template/reload/delete in Settings → Appearance). F-09 was
expanded into **F-24** (per-track + per-scene volume; spec in §4 below) and is not
implemented yet — the schema is now **v6**, so F-24's data bump will be **v7**.

Review round 4 delivered **F-25 universal item scaling** (schema v4: one `settings.item_scale`
preset **Small / Mid / Large**, default Mid, factors 0.85 / 1.0 / 1.25, edited with one
"Item scale" segmented control in Settings → Appearance and applied to both Library and
Scene Playlist via `theme::ItemMetrics`), plus F-21 accessibility progress (keyboard
activation/focus across custom controls,
arrow-key navigation, WCAG AA muted/faint contrast, labels), asynchronous local import
scanning (`omm-import`) and startup duration backfill (`omm-durations`) with seekable local
tracks (duration probes use `lofty` tags plus a Symphonia container-probe fallback, so
formats such as MKV get real durations too), generic pluralized engine notices shown as
toasts (duplicate-only imports report an Info "Already in library: N duplicates" toast),
canonical shortcut binding parsing/alias conflict checks (`api::canonical_shortcut_binding`),
a viewport-driven cover LRU with per-panel `CoverVisibility { library, playlist }` tracking
and `on_unmount` cleanup, fixed-height
Box cards with shared playing/selected highlights, honest offline states, and a Windows
GUI-subsystem release executable (no console window). F-21 still has remaining
screen-reader/full-a11y audit work.

F-01 (native OBS audio source plugin) is **in progress: Phase 0 proof complete (2026-12-22)**.
The separate GPL-2.0-or-later C++17 plugin in `plugin/` plus its `plugin-tone.exe` test client
were built and verified end-to-end on a portable OBS 33.0.3 copy (source loaded, protocol v1
named-pipe handshake, 440 Hz tone recorded by OBS with no WASAPI/cable path). Phase 0 was
hardened: pure C++17 `protocol.h`/`ring.h`/`playout.h` helpers with host tests
(`plugin-tests.exe`, 1175 checks) plus a host pipe integration test (`plugin-pipe-tests.exe`,
4 scenarios, no OBS) — CTest runs 2 tests (`plugin_tests`, `plugin_pipe_tests`),
resynchronizable playout clock on a high-resolution waitable timer, safe pipe teardown
(`CancelIoEx` + joins before close), app-first handshake (the app/server creates the pipe and
sends its `HELLO` first; the plugin rejects a non-`HELLO` first frame, validates the app
`HELLO`, then sends its `HELLO`, `CREDIT(8)` and periodic `STATUS` and answers `PING` with
`PONG`), flow-controlled cancellable `plugin-tone` that requires at least one matching `PONG`
(750 ms wait at the end) and supports `OMM_PIPE_NAME` for tests, and a CI `plugin` job building
the full DLL against OBS 33.0.3 headers plus a stub `obs.lib` and running CTest's 2 tests.
Phases 1–4 (app `AudioSink`/`PluginSink` + IPC server, OBS setup/route UI, app-managed
installer, hardening/E2E) are **planned and not implemented**; details in §5 and §5.12. The app
still routes audio only through VB-Cable, and the plugin is not wired into playback yet.

---

## 1. Feature backlog (post-MVP)

Sizes are rough: **S** ≤ a day, **M** a few days, **L** a week or more. Order is a
suggestion; each item becomes a milestone-style task list when picked up.

| ID | Feature | Value | Size | Notes / dependencies |
| --- | --- | --- | --- | --- |
| F-01 | **Native OBS audio source plugin** (agreed Phase 2, after MVP) | Drops the virtual cable; perfect isolation; lowest latency | L | **Phase 0 proof complete 2026-12-22** (`plugin/`: C++17 OBS 33 plugin `obs-music-manager.dll` + `plugin-tone.exe`, pure `protocol.h`/`ring.h`/`playout.h` + 1175-check host tests + 4-scenario pipe integration test via CTest (2 tests: `plugin_tests`, `plugin_pipe_tests`), app-first handshake, `plugin-tone` requires a matching PONG and honors `OMM_PIPE_NAME`, verified E2E on portable OBS 33.0.3; CI `plugin` job builds the DLL against a stub `obs.lib` and runs CTest). Phases 1–4 planned, not implemented. Spec in §5 / §5.12. `AudioSink` impl over local named pipe; `obs_source_info`; OBS 33 ABI; install step. Settled 2026-12-21: after the MVP |
| F-02 | ~~Crossfade / gapless chaining~~ | Promoted into the MVP (review round 2, 2026-12-22; extended review round 3): scene-switch transition (`Cut` / `Crossfade`, sequential fade old-out then new-in, 0–2000 ms, default 500 ms) plus Play/Pause and track-change crossfade switches (both default on, sharing that duration) | — | See `SPEC.md` §3, §5, §8, §10. Remaining unimplemented: gapless/pre-open chaining between tracks; pick it up as a new item if wanted |
| F-03 | ~~Global hotkeys + media keys~~ | Delivered in MVP review round 3 | — | All app shortcuts configurable in File → Keyboard shortcuts: Play/Pause, global Play/Pause + enabled switch (default `Ctrl+Alt+P`), previous, next, stop, fullscreen, settings, help, open Keyboard shortcuts screen (default `F2`), quit; recording with Esc-cancel and conflict/invalid/unmodified-global validation (round 4: canonical alias/modifier-order parsing via `api::canonical_shortcut_binding`, conflict checks compare canonical forms), Reset to defaults, runtime Rune `register_shortcut`/`unregister_shortcut`; fixed hardware media Play/Pause/Next/Previous keys. See `SPEC.md` §2, §3, §8, §10 |
| F-04 | Scene override ("pin") | Force a playlist until the next OBS scene change, or for N minutes | S | Core flag; transport/status indicator |
| F-05 | Playlist import/export (M3U/M3U8 + JSON) | Move setups between PCs, import existing libraries | S | Map paths to library tracks; unresolved entries reported |
| F-06 | Duplicate detection / relink | Adding an existing file or moved files | S | Normalized path; relink dialog per track |
| F-07 | Track metadata editing | Fix titles for files/URLs | S | Title/artist override stored in library |
| F-08 | Manual "Play next" queue | Request a track once, then return to playlist flow | M | Per-scene queue ahead of the bag |
| F-09 | ~~Per-playlist volume + replay-gain style trim~~ | Superseded by F-24 | — | Originally one per-playlist trim; now expanded into **F-24** (per-track + per-scene volume layers on master); see §4. Replay-gain analysis stays future |
| F-10 | Now-playing text file for OBS Text Source | Show current track on stream | S | Write `config/now_playing.txt` on change; toggle in Settings |
| F-11 | ~~Library groups / collections~~ | Promoted into the MVP (settled 2026-12-21) | — | See `SPEC.md` §4 and §8 (library groups) |
| F-12 | **Streamer.bot integration** | React to streams, drive music from Streamer.bot | M | Spec in §2 |
| F-13 | Local control API (HTTP/WS) | Base for Streamer.bot, Stream Deck, scripts, widgets | S | Spec in §2; F-12 builds on it |
| F-14 | ~~Themes: import palette JSON themes, light variants~~ | Delivered in MVP review round 3 | — | Five built-in palettes plus custom themes in `config/themes/{id}.json` using the same palette token template (`name`, `light`, 16 hex colours; SoundDeck-compatible); core-owned import/template/reload/delete; see `SPEC.md` §4, §8, §10 |
| F-15 | OBS source self-check | Warn when cable or `Scene Music` source is missing/detached | S | Re-check on OBS connect and scene collection change |
| F-16 | ~~YouTube playlist URLs expand on add~~ | Promoted into the MVP (settled 2026-12-21) | — | See `SPEC.md` §6 (YouTube playlists) |
| F-17 | Network/buffer tuning | YouTube start latency vs stability | S | Buffer size + yt-dlp args in Settings |
| F-18 | Usage log / diagnostics export | Support and bug reports | S | In-memory ring log → file on demand; no telemetry |
| F-19 | Portable backup/restore bundle | One JSON with settings, library, playlists | S | Portable bundle; audio files stay in place |
| F-20 | Streamer.bot / OBS event-driven playlist switching | e.g. "sub → hype playlist" | M | On top of F-12 rules |
| F-21 | Accessibility pass | Keyboard-only, screen reader labels | M | Round 4 delivered keyboard activation (Enter/Space via `widgets::key_activate`) on Settings tabs, theme cards, Playback radio rows, Library/Playlist rows/cards, scene cards, group toggles, error chip, toast close and caption buttons; arrow-key navigation on Settings tabs and Playback radio rows; Alt+↑ / Alt+↓ reorder of a focused Scene Playlist item (List and Box); WCAG AA muted/faint contrast on bg/panel/panel_deep/card/card_hover for all five built-in palettes incl. Latte (light semantic inks AA on light surfaces); labels on custom controls. Remaining: fuller screen-reader audit and focus-order review |
| F-22 | Auto-update check | Notify of new versions | S | Optional, off by default; no background network otherwise |
| F-23 | Licenses & open-source notices | Credit every OSS component with its license | S | In MVP: `THIRD_PARTY_NOTICES.md` generated from `Cargo.lock` (round 4: 222 third-party packages = 161 crates.io + 61 Rune git; direct `sha1 0.10` removed, `sha1 0.11` stays transitive); About tab shows one credits card with grouped sections (User interface, Audio, Networking & data, External tools; review round 2); About copy states license identifiers/notices are listed in the notices file and full license texts live in each package's repository; kept current each release |
| F-24 | **Per-track + per-scene volume** (layered on master volume) | Balance loudness per track and per scene without touching Windows or OBS faders | M | Expands F-09. Effective gain = master × scene × track (each 0..=1, default 1, clamped); spec in §4 below. Current schema v6 → bump v7 |
| F-25 | ~~Item scaling~~ | Delivered in MVP review round 4 | — | One universal `settings.item_scale: ItemScale` (`Small` / `Mid` / `Large`, serialized `small`/`mid`/`large`, default `Mid`, schema v4; factors 0.85 / 1.0 / 1.25) shared by both panels; Settings → Appearance has one "Item scale" segmented control (`settings-item-scale`) applying immediately and persisting; scales rows/cards, covers, titles, tags, metadata/durations, pill heights, padding/gaps in Library and Scene Playlist (List & Box) via `theme::ItemMetrics`; shared `ui/track_widgets.rs`; transport/panel chrome unchanged; demos `demo-scaled` / `demo-box-scaled` (Large), `demo-scaled-small` (Small); see `SPEC.md` §4, §8, §10 |

---

## 2. Feature spec — Streamer.bot integration (F-12) + local control API (F-13)

**Feasible? Yes.** Streamer.bot exposes a documented local WebSocket server (default
`ws://127.0.0.1:8080`, optional password) with requests `Subscribe`, `GetActions`,
`DoAction`, `GetGlobals`, `GetInfo`, and events such as `General.Custom`, `Twitch.*`,
`YouTube.*`, `Obs.SceneChanged`, `Misc.GlobalVariableUpdated`. It cannot carry audio
and does not need to — the app keeps playing through its own audio path; the two apps
only exchange small JSON messages.

### 2.1 Outbound: app → Streamer.bot (notifications)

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

### 2.2 Inbound: Streamer.bot → app (control)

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

### 2.3 Settings → Integrations

- **Streamer.bot**: enable, host (`127.0.0.1`), port (`8080`), password, status dot
  (connected/disconnected), action picker (from `GetActions`), event → action rows.
- **Local control API**: enable, port, token (copy/regenerate), copyable curl example.
- Both are off by default and persisted in `settings.json` (password/token in
  plaintext, like the OBS password; the config folder is local — document it).

### 2.4 Resource & architecture notes

- Both links live in the existing **core worker** (one more async task on the same
  runtime that holds the OBS WebSocket client). No new process, no polling loops;
  idle cost is one open loopback socket each.
- Core stays UI-free: integrations translate messages to/from `Command` and
  `CoreEvent`.
- Failure handling: Streamer.bot not running / wrong password → status "disconnected",
  reconnect with backoff, silent in logs at info level. Inbound listener binds only
  loopback; bad token → `401`.

### 2.5 Done when

- With Streamer.bot running: `next`, `pause`, `play_playlist` from an HTTP Request
  sub-action work; a mapped `track_started` action fires with correct args.
- A `General.Custom` ("music_next") rule advances the playlist.
- Streamer.bot stopped or restarted: the app keeps playing and reconnects without
  touching OBS.
- Idle private working set stays within the §1 budget with integrations enabled but
  unused; measured with and without.

### 2.6 Verification

- Unit tests against a mock WebSocket server (auth handshake, DoAction payloads,
  rule matching) and mock HTTP client for the control API (auth, each command).
- Manual end-to-end with Streamer.bot on this PC once the MVP works.

---

## 3. Feature implementation path (how any feature is added)

Use this for every new feature, from a small setting to F-12. A feature is **done**
only when all nine steps hold.

| Step | What to do | Where it lands |
| --- | --- | --- |
| 1. Frame it | Add a backlog row (or pick one), write the goal in one sentence, the "done when" checks, which budget it could affect, and which open question it depends on | `plan.md` (current work) + this backlog |
| 2. Place it | Decide the layer(s): core domain · source/decoder · audio · OBS link · integration · storage · UI only. If it is UI-only, skip steps 4–6 | this file / design note in `docs/` if non-obvious |
| 3. Data first | New persisted fields: serde struct + `#[serde(default)]` + `normalize()` clamps + schema version bump + migration. Runtime state stays out of the files unless it must survive | `storage/` |
| 4. Core logic, UI-free | Add `Command` / `CoreEvent` variants and state changes in `core/`; pure functions where possible; unit tests for rules and edge cases (empty, missing, unplayable, disconnect) | `core/` + tests |
| 5. Wire the loop | Core worker handles the command/event; snapshot exposes what the UI needs; nothing blocks the UI thread; decoder stays on its own thread | `main` app loop |
| 6. UI in Rune | Use `rune-kit` components and the `Dock`; include empty, loading, error and disabled states; add keyboard paths; capture a headless `--snap`/`--tree` for the new state | `ui/` |
| 7. Settings & failures | Every tunable has a default in Settings with a tooltip; failure paths (OBS down, file missing, network/yt-dlp failure, bad input) are visible and recoverable; secrets never logged | `ui/settings.rs`, `core/` |
| 8. Docs | Update `plan.md`'s checkboxes and this backlog, README if user-facing, in-app Help if the user must know; record a durable decision in the knowledge base | `plan.md`, `README.md` |
| 9. Verify | `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`; headless UI snapshot; live OBS/Streamer.bot check if touched; measure idle/playing private working set against §1 and record the number | CI / manual pass |

**Rules that never bend** (from `SPEC.md` §1 and §3):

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

## 4. Feature spec — per-track + per-scene volume (F-24)

**Status:** planned, NOT implemented. Expands F-09 (which was a single per-playlist trim).

**Goal.** Give every library track its own attenuation and every scene playlist an overall
attenuation, both layered on top of the existing master volume, so loudness can be balanced
per scene and per track without touching Windows or OBS faders.

**Value.** Streams sound even when one scene's playlist is much louder than another or one
YouTube upload is hotter than the rest; quiet tracks stay audible next to loud ones.

### 4.1 Layers

Three independent multiplicative gains, each in `0..=1`, default `1` for scene and track:

| Layer | Scope | Stored in | Default | Control |
| --- | --- | --- | --- | --- |
| Master | whole app | `settings.volume` (existing) | 0.8 | Transport bar + Settings → Audio (existing) |
| Scene | one scene's playlist | playlist `volume` (new field) | 1.0 | Scene Playlist header slider |
| Track | one library track, everywhere it appears | library track `volume` (new field) | 1.0 | Item slider in Library and Scene Playlist |

- **Effective gain = master × scene × track.** Each factor is linear attenuation in
  `0..=1` (no boost), clamped on load and on input; non-finite values are ignored.
- The mixer keeps master as its existing `SetVolume`. The core sends the per-voice gain
  `scene × track` to the mixer (new `AudioCommand`, or carried with `Play`/`Transition`);
  the mixer multiplies it by master and ramps over one 5 ms chunk like volume, so changing
  a slider while the track plays does not restart the voice or emit `TrackEnded`.
- `0` is valid: the track keeps advancing silently (the timeline does not stop or skip).
- Gains do NOT apply to silence and do NOT introduce any buffering: stream-only and the
  §1.1 memory/CPU budgets are unchanged.

### 4.2 Data changes

- `library.json`: `Track.volume: f32` (`#[serde(default = "default_one")]`, clamp
  `0.0..=1.0` in `normalize`).
- `playlists.json`: `Playlist.volume: f32` (same default/clamp).
- Schema bump for both files whose shape changes (current schema is **v6**, so the bump
  will be **v7**); v6 files load with `volume = 1.0`. No new runtime state. `Snapshot`
  exposes each track's and playlist's volume plus the active effective gain for display.

### 4.3 Commands / events

- `Command::SetTrackVolume { track_id, volume }` and
  `Command::SetPlaylistVolume { playlist_id, volume }` (or one generic update-command
  pattern used by the UI), applied through core so normalization/clamping lives in one
  place.
- Core updates state, recalculates the active voice gain if the playing track or active
  scene is affected, publishes a snapshot, and saves (debounced).
- Audio: per-voice gain command (`AudioCommand::SetVoiceGain(f32)`) or a `gain` field on
  `Play`/`Transition`; mixer multiplies by master.

### 4.4 UI

- Library item (List row and Box card): per-track volume slider (compact inline slider or
  popover), persisted.
- Scene Playlist item: per-track slider for that track.
- Scene Playlist header: per-scene slider (overall attenuation for the scene's playlist).
- Existing master volume slider stays in the transport bar / Settings → Audio.
- All controls use the `src/ui/theme.rs` spacing tokens; show percentage (0–100%) and a
  reset-to-100% affordance; keyboard accessible.

### 4.5 Failure / edge cases

- Out-of-range or non-finite values clamp/ignore on load and on input.
- Deleting a track or playlist drops its value; re-adding starts at 1.0.
- Changing scene/track, shuffle/ordered picks, pause/resume, seek and device switches keep
  the stored gains; each picked track uses its own value.
- Scene-switch crossfade/`FadeOut` uses the outgoing and incoming voices' own gains.
- No extra memory or growing per-track buffer.

### 4.6 Done when

- [ ] schema bump + v6 → v7 load test (missing fields default 1.0, out-of-range clamps)
- [ ] pure core tests for effective gain (master × scene × track, clamping, zero, finite)
- [ ] mixer test: per-voice gain applies on top of master, ramps without a click, never
      emits `TrackEnded`
- [ ] UI sliders in Library item, Scene Playlist item, Scene Playlist header + master;
      headless snapshots for List and Box views
- [ ] Settings/Help/README/SPEC updated; budgets measured and unchanged

---

## 5. Feature spec — native OBS audio source plugin (F-01)

**Status:** **Phase 0 proof complete (2026-12-22)** — the tracked `plugin/` directory holds
the C++17 OBS 33+ source plugin (`plugin/src/plugin.cpp` → `obs-music-manager.dll`) and the
throwaway test client (`plugin/tools/tone_client.cpp` → `plugin-tone.exe`), verified
end-to-end on a portable OBS 33.0.3 copy (§5.12 Phase 0). The pure helpers
`plugin/src/{protocol.h, ring.h, playout.h}` are covered by `plugin/tests/plugin_tests.cpp`
(`plugin-tests.exe`, 1175 checks) and the host named-pipe integration test
`plugin/tests/pipe_integration_tests.cpp` (`plugin-pipe-tests.exe`, 4 scenarios, no OBS);
CTest runs 2 tests (`plugin_tests`, `plugin_pipe_tests`). A CI `plugin` job builds the full
DLL against OBS 33.0.3 headers with a stub `obs.lib` and runs CTest. **Phases 1–4 are planned
and NOT implemented**: no app-side `AudioSink`/`PluginSink`/IPC server, no OBS setup/route
UI, no app-managed installer. Agreed Phase 2 item (settled 2026-12-21: cable
now, native plugin later). VB-Cable stays the default route (`audio_route = cable`) until
Phases 1–4 land; the plugin is not wired into app playback yet. The plugin is an optional
companion component: never bundled in the app exe, never required for the app or the cable
route to work.

**Goal.** Let the app deliver its mixed 48 kHz stereo f32 audio directly into OBS through
a small native OBS source plugin over a local Windows named pipe, so OBS mixes it like
any other audio source (stream, recording, monitor) without a render endpoint or the
VB-Cable driver. The app still streams, decodes, mixes, fades, seeks and chooses every
track; only the final transport from mixer to OBS changes.

**Value.** Drops the virtual audio cable driver; audio never touches a WASAPI endpoint
so nothing else can capture it; one OBS source with its own fader, filters and monitor
switch; lower and more predictable latency than cable -> WASAPI capture.

**Non-goals (v1).** Video; any codec (PCM only, uncompressed); TCP/network transport;
remote control (obs-websocket keeps F-12/F-13 roles); macOS/Linux; 32-bit OBS; OBS < 33;
more than one active OBS client; a Windows service or driver; changes to
playback/track/scene rules. Gapless chaining (F-02 leftover), F-15 self-check and F-24
gains are unaffected.

### 5.1 Why a native plugin over a pipe (alternatives)

Extends the options table in [`AUDIO_ROUTING.md`](AUDIO_ROUTING.md) (option B):

| Option | Why not for F-01 |
| --- | --- |
| Application Audio Capture (BETA) on the app process | The app still has to render audio somewhere; if that is the default device, the user and Discord screen shares hear it. Needs a second endpoint anyway, plus OBS beta loopback quirks across Windows versions. |
| OBS Media Source (file/URL swap) | OBS plays files itself: gaps between tracks, no shuffle/no-repeat/fades/seek logic, no YouTube/yt-dlp, no 48 kHz pipeline. |
| OBS Media Source over HTTP stream | Must re-encode to a continuous codec stream; extra buffering/latency, backpressure, reconnect and seek edge cases; worse than PCM over a local pipe. |
| Browser source | Heavy CEF inside OBS, fragile media/embedding behavior, two playback engines. |
| Shared-memory ring instead of pipe | Lowest latency/CPU, but needs its own lifetime, locking and crash-cleanup protocol. Pipe copies ~384 KB/s, negligible. Keep as a later optimization only if measurement justifies it. |
| WASAPI loopback / VB-Cable | Current MVP route; stays supported as default and fallback. |

Chosen shape: an **`AudioSink` abstraction in the app + a C++ OBS source plugin + a
versioned named-pipe protocol**. The plugin is C++17 (not a Rust `cdylib`) because libobs
exposes a C++ ABI (`obs_source_info` / `obs-module.h`) and C++ + CMake matches OBS's
official plugin template; the ~200 lines of libobs glue do not justify a second
toolchain for Rust. The app stays Rust and MIT.

### 5.2 Compatibility, install layout, licensing

- **Baseline:** Windows x64, OBS Studio **33+** (verified on this PC's 33.0.3). Plugin is
  built against OBS 33 libobs headers; on load it logs the OBS version and refuses
  (warning/diagnostic) a major < 33. Not targeted at OBS 28-32: their legacy
  `obs-plugins\64bit` / ProgramData `bin\64bit` layouts are deprecated by OBS 33 and stop
  loading by OBS 34+.
- **Names:** module folder + DLL `obs-music-manager` (`obs-music-manager.dll`); source
  input kind id `obs_music_manager_source` (compare its unversioned prefix, since
  `GetInputList` may append a version suffix); display name
  `Obs Music Manager (Direct)`; `OBS_SOURCE_TYPE_INPUT`; `output_flags =
  OBS_SOURCE_AUDIO` (push audio source, no video).
- **Install path (OBS 33+ new layout):**
  `C:\ProgramData\obs-studio\plugins\obs-music-manager\obs-music-manager.dll` (optional
  `obs-music-manager\data\` for locale/readme files). Never write legacy
  `Program Files\obs-studio\obs-plugins\64bit` or ProgramData `bin\64bit`. Requires
  admin/UAC once to copy into ProgramData.
- **Install flow / payload:** the app ships the plugin payload **alongside the exe** in a
  `plugin\` folder in the app release zip: `obs-music-manager.dll`, `LICENSE`
  (GPL-2.0-or-later) and `README.txt` — not embedded in the MIT exe. The app knows its
  bundled/expected plugin version and protocol as build-time constants kept in sync with
  the plugin build; the **running plugin's handshake is the source of truth for the
  installed version** (no SHA-256/manifest version checks; §5.6). The app manages
  discovery, install, upgrade, rollback and uninstall itself (§5.6); manual copying
  remains possible as a fallback and for unusual setups. A standalone plugin zip is also
  published from CI. Regular installed OBS (33+, any Program Files location) uses the
  ProgramData plugins store regardless of where OBS is installed; a portable OBS uses
  `<obs folder>\plugins\obs-music-manager\`. Legacy paths are detected and cleaned.
- **Licensing:** plugin source lives in `plugin/` in this repo, licensed
  **GPL-2.0-or-later** (libobs/GPLv2+ compatibility) with its own `plugin/LICENSE`.
  The app remains MIT — separate files, separate process, IPC only, no linking between
  GPL and MIT code (the bundled payload folder is an aggregate, not linked into the exe).
  Add the plugin to `THIRD_PARTY_NOTICES.md` and About -> External tools (shipped in the
  release, GPL, source in repo), plus `plugin/README.md` and `README.md`. Never commit
  a built DLL or OBS SDK binaries.
- **Build:** `plugin/CMakeLists.txt` (CMake >= 3.20, MSVC, C++17) using OBS's official
  Windows plugin build approach; libobs headers/import lib from a pinned OBS 33.x SDK /
  obs-deps fetched in CI (build-time only, not vendored). CI gets a Windows job that
  builds the plugin and runs host-side plugin unit tests; release zip assembled in CI.

### 5.3 App architecture: `AudioSink` route abstraction

Everything above the ring stays untouched: decoder -> bounded channel (8 x 1024 frames)
-> `MixerCore` (5 ms / 240-frame chunks, fades, pause gate, `frames_played`, voice tokens)
-> 150 ms ring (7200 frames, drops oldest on overflow). Only the ring's consumer becomes
pluggable:

```
UI/core commands -> Engine -> AudioCommand -> mixer thread (MixerCore + ring)
                                               |- CableSink: existing WASAPI render thread -> CABLE Input
                                               `- PluginSink: 100 Hz pump -> LinkHandle::offer -> pipe server -> OBS plugin
```

- **`AudioSink` abstraction** (new `src/audio/sink.rs` + `plugin_sink.rs`; existing
  `wasapi.rs` becomes the cable sink's internals): a sink owns one consumer thread that
  pulls 48 kHz stereo f32 from the shared ring at real-time pace and reports
  start/failure through the existing `RenderMsg::{Started, Failed}` path, mapped to
  `AudioEvent::DeviceStarted` / `DeviceError`.
  - **`CableSink`** = existing WASAPI render thread (device open, resample/format
    conversion, event-driven pull, error supervision) moved behind the trait unchanged.
  - **`PluginSink`** = a pure 48 kHz stereo f32 pump, no COM/WASAPI. While the mixer
    produces audio it wakes on a 100 Hz absolute schedule (10 ms deadlines, resyncing
    after a large lag like the mixer's `MAX_LAG`), pops exactly 480 frames (10 ms) per
    tick from the ring (zero-padding a short read at a boundary), and calls
    `LinkHandle::offer_audio(&[f32; 960])` — non-blocking, never blocks the pump or
    mixer. When idle (no active voice / no ring data) it blocks on a wake signal and
    sends nothing, so idle CPU stays ~0%. High-resolution waits (Win10+
    `CreateWaitableTimerExW` + `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` or a scoped
    `timeBeginPeriod(1)`), above-normal thread priority via existing
    `raise_thread_priority`. No resampling: 48 kHz stereo f32 end to end.
- **Sinks are exclusive and supervised by the mixer thread.** Ring, 5 ms mixer pacing,
  `frames_played`, pause gate, `FadeOut`/`Transition` semantics and voice tokens are
  unchanged (`src/audio/mod.rs` contract is authoritative).
  - **`AudioCommand::SetRoute(AudioRoute)`** (new; route `Cable` default or `ObsPlugin`):
    stops and joins the old sink thread (stops the WASAPI stream / the pump), clears the
    ring, starts the new sink. Like `SetDevice` while playing, it drops the active and
    pending voice **silently** (no `TrackEnded`, no `DeviceError`); the engine restarts
    the voice on the new sink when playing (§5.7).
  - `SetDevice(Some/None)` still configures the cable endpoint only; while route =
    plugin it is remembered and applied when switching back to cable.
  - `DeviceStarted { name }`: cable reports the endpoint friendly name as today; plugin
    sink reports `OBS source plugin (direct)` as soon as its pump thread starts — **not**
    conditional on OBS or the plugin being connected. Audio simply goes nowhere (frames
    dropped) until a plugin attaches, like a disconnected cable; playback never stops,
    never emits `DeviceError`/`TrackEnded` for link loss, and never auto-switches route.
    Only sink startup failure (e.g. thread spawn) reports `DeviceError` with the
    existing `voice_token: None` shape.
- **Plugin IPC module (`src/plugin/`, owned by neither audio nor core):**
  - `protocol.rs` — frame constants/types, encode/decode, HELLO validation, pure credit
    and bounded-queue state with unit tests.
  - `server.rs` — pipe creation with current-user ACL, accept loop, per-connection
    reader + writer threads, link status, bounded outbound queue; exposes cloneable
    `LinkHandle` (`offer_audio` non-blocking, status atomics) and a `PluginEvent`
    channel.
  - `plugin::spawn()` is called by the engine at startup (alongside `audio::spawn()` /
    `obs::spawn()`) and returns `LinkHandle` + `PluginEvent` receiver; an event pump
    forwards events into `InternalEvent::Plugin`. The handle is given to the audio
    module so the plugin sink can offer packets. Core reads only handle atomic/bounded
    APIs; no pipe I/O on the engine or UI threads.
  - The pipe server listens for the app's lifetime (even when route = cable) so the
    plugin and app can report mutual status; while route = cable no AUDIO is sent. If
    the always-on listener/threads threaten the hidden-idle budget (§5.10), starting the
    listener lazily when route = plugin is the fallback (prefer always-on for clearer
    status).

### 5.4 Named-pipe IPC protocol

- **Pipe name:** `\\.\pipe\obs-music-manager-audio-v1` (versioned; an incompatible
  protocol later becomes `-v2`, never silently changes v1). **Roles:** app = single
  named-pipe **server**, plugin = **client**. One active client; a second connection
  attempt while one is active is rejected and retried by that plugin instance.
- **Security:** server creates the pipe with a protected DACL granting access only to
  the current user SID from the process token (no Everyone / Authenticated Users /
  inherited entries) and `PIPE_REJECT_REMOTE_CLIENTS`. Mode
  `PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT`, `nMaxInstances = 1`, suggested
  64 KiB in/out buffers. Best-effort identity checks without any secret: plugin verifies
  the pipe server image is `obs-music-manager.exe` (`GetNamedPipeServerProcessId` +
  image query) and rejects otherwise; server may verify the client image is
  `obs64.exe`/OBS and reject non-OBS peers (log once). Same-user malware is outside the
  threat model; this prevents accidental cross-connections. No credentials on the pipe.
- **Framing:** little-endian binary. Header (12 bytes): magic `"OMMA"` (`[u8;4]`),
  `protocol: u16 = 1`, `kind: u16`, `payload_len: u32` (limit 16 KiB; AUDIO payload is
  3856 B). Bad magic, unknown kind, oversized/truncated payload, or wrong protocol =>
  protocol error, send `ERROR` if possible, close, reconnect. Partial reads/writes loop;
  fixed-size buffers, no per-frame heap allocation on the plugin side.
- **Frame kinds:**

| Kind | Direction | Payload | Notes |
| --- | --- | --- | --- |
| `HELLO` (1) | both, first frame each way | `protocol u16`, `role u8` (0 app / 1 plugin), `sample_rate u32` (48000), `channels u8` (2), `sample_format u8` (1 = f32 interleaved), `packet_frames u16` (480), `reserved u16`, `version_len u8` + UTF-8 `version` (plugin: its semver `plugin_version`, e.g. `1.0.0`; app: app version), `obs_len u8` + UTF-8 `obs_version` (plugin: OBS version it loaded into, optional; app: empty) | Must be first; exact match required on protocol 1, 48000, 2, f32, 480. The plugin's spoken `version` + `protocol` are the version source of truth (§5.6); mismatch -> `ERROR`/status + close; readable detail on both sides. |
| `ERROR` (2) | both | UTF-8 text | Human-readable reason (e.g. "protocol 2; expected 1"), logged by receiver. |
| `AUDIO` (3) | app -> plugin | `seq u64`, `sample_pos u64`, `frames u16` (= 480), `flags u16` (0), then `frames * 2` f32 LE interleaved stereo | `seq` increments per sent packet; `sample_pos` is a pipeline frame counter (not track position), restarting per sink start. Plugin uses neither for playout timing (diag/gap counters only) and sanitizes non-finite samples to 0. |
| `CREDIT` (4) | plugin -> app | `packets u16` (1..=8) | Flow-control grant; initial 8 at handshake; `+1` each packet popped for playout (or dropped at reset/overflow). |
| `STATE` (5) | app -> plugin | `streaming u8` (0/1), `route u8` (0 cable / 1 plugin), `reserved u16` | Sent on handshake and on change. Plugin displays it in properties and counts underruns only while `streaming = 1`. |
| `STATUS` (6) | plugin -> app | `buffered_packets u16`, `capacity u16` (8), `underruns u32`, `overflows u32`, `plugin_flags u32` | Sent ~1 Hz and on change; counters since plugin source creation (wrapping). |
| `PING` (7) | app -> plugin | `nonce u64` | App sends once per second while connected (this is the plugin's liveness signal). |
| `PONG` (8) | plugin -> app | `nonce u64` | Echoes `PING`; with `STATUS` keeps plugin -> app traffic ~1 Hz. |

- **Handshake (app-first):** the app/server creates the pipe and **must send its app
  `HELLO` first**; the plugin connects as a client, **rejects any first frame that is not
  `HELLO`** (logs `first app frame was not HELLO`, resets the ring and reconnects), validates
  the app `HELLO` framing/format, then sends its own `HELLO` (carrying its `plugin_version`,
  `protocol` and optional OBS version) + `CREDIT(8)` and periodic `STATUS`; the app replies
  `STATE` (or `ERROR` then closes); the plugin answers `PING` with `PONG`. An app waiting for
  the plugin `HELLO` before sending its own `HELLO` would deadlock. The app records
  the spoken plugin version/protocol as the link's running-version truth and applies the
  §5.6 policy: audio is only enabled when protocol == 1 and the spoken version is not
  lower than the app's bundled expected version; an older spoken version with protocol 1
  completes HELLO but gets no AUDIO and triggers the upgrade flow; an incompatible
  protocol gets `ERROR`/close (recorded as incompatible). A mismatch is reported once
  per reason in the OBS log/properties and once in app plugin status (not spammed on
  retries).
- **Reconnect:** plugin retries 500 ms after the first failure, then every 1 s while
  disconnected (including after a mismatch). App immediately re-posts its listening pipe
  after a connection ends. On reconnect the plugin resets ring/credits and starts in
  prefill; the app resets its credit count to 0 until the new `CREDIT(8)`. The app's
  playback clock keeps running: audio during the gap is dropped, the plugin resumes with
  current audio (no replay of stale packets).
- **Flow control and bounded buffers:**
  - **App outbound queue:** between pump and writer thread, bounded to **3 AUDIO
    packets** (30 ms, ~12 KB). `offer_audio` never blocks: if the queue is full, drop
    the oldest queued packet (keep newest). App enqueues only when credits > 0; with no
    client or no credit, that tick's 480 frames are dropped (`dropped` counter). Credits
    decrement on enqueue (returned locally if that packet is later dropped before being
    written); a write failure resets the connection.
  - **Plugin jitter ring:** fixed **8 packets** (80 ms, ~31 KB). Credits bound
    in-flight + buffered packets to 8, so it cannot overflow in normal operation. If a
    full ring still receives a packet, drop the oldest, increment `overflows`, return a
    credit.
  - **Playout and underrun:** plugin ticks at 100 Hz; each tick calls
    `obs_source_output_audio` with exactly 480 frames (packet or silence). At
    start/handshake and after an underrun it prefills 2 packets (20 ms) before
    consuming; while playing it pops one packet per tick and returns `CREDIT(1)`. Empty
    ring while streaming -> output 480 zero frames, increment `underruns`, re-enter
    prefill (never repeat or stretch, never break the tick/timestamp grid). While
    `STATE.streaming = 0` it outputs silent ticks without counting underruns.
  - **Liveness:** any inbound frame resets the 3 s peer timeout; app sends `PING` every
    1 s (plus `STATUS`/`PONG`/`CREDIT` from plugin). Timeout or pipe error closes the
    connection; app recovers to listening, plugin reconnects. App pipe writes use a
    dedicated writer thread (or overlapped I/O) so a stalled plugin can at worst fill
    the OS pipe buffer and cause app drops — never stall the mixer/pump.
- **Thread/writer discipline:** app server = one writer thread (HELLO/ERROR/STATE/AUDIO/
  PING) + one reader thread (CREDIT/STATUS/PING/PONG/ERROR) per connection. Plugin =
  reader thread only reads; the playout thread is the sole writer (HELLO, CREDIT,
  STATUS, PONG), so no lock is held across a blocking pipe call and no two threads write
  concurrently (receiver hands pending handshake/PONG facts to playout via small
  atomics/slots).

### 5.5 Plugin internals (C++17 / libobs)

- `OBS_DECLARE_MODULE()`; `obs_module_load` logs module version + OBS runtime version via
  `blog(LOG_INFO, ...)`, calls `obs_register_source(&info)`, returns true. Warn/refuse
  on OBS major < 33. The module version constant (`PLUGIN_VERSION`, semver kept in sync
  with the app's bundled/expected version and the plugin build) is sent in the pipe
  `HELLO` and shown in properties.
- `obs_source_info`: id `obs_music_manager_source`, `OBS_SOURCE_TYPE_INPUT`,
  `output_flags = OBS_SOURCE_AUDIO`, `get_name` -> `Obs Music Manager (Direct)`,
  `create`, `destroy`, `get_defaults` (empty settings), `update` (no-op; no settings),
  `get_properties` -> read-only `OBS_TEXT_INFO` text computed when the dialog opens:
  plugin version, pipe name, connection state, app version/protocol and
  `STATE.route`/`streaming` when connected, buffered packets/capacity, underruns and
  overflows since create.
- **Phase 0 implementation note:** the shipped `plugin/src/plugin.cpp` uses **overlapped
  Windows named-pipe I/O** on its pipe handle so the receiver can read while the playout
  thread writes (HELLO/CREDIT/STATUS/PONG) without blocking the audio tick; the receiver
  thread and the playout thread still run the two-thread discipline below. Framing/validation,
  the jitter ring and the playout clock live in pure C++17 headers `plugin/src/{protocol.h,
  ring.h, playout.h}`, shared by the plugin, `plugin/tools/tone_client.cpp`,
  `plugin/tests/plugin_tests.cpp` (`plugin-tests.exe`, 1175 checks, CTest target
  `plugin_tests`: framing + bad magic/protocol/oversize/truncation, HELLO/STATE/AUDIO
  validation incl. NaN/Inf sanitization, CREDIT/STATUS/nonce, ring overflow/prefill/underrun,
  playout cadence/stall resync) and `plugin/tests/pipe_integration_tests.cpp`
  (`plugin-pipe-tests.exe`, CTest target `plugin_pipe_tests`, 4 scenarios: valid
  handshake/credit/PONG exits 0; missing PONG, wrong nonce and plugin ERROR exit non-zero;
  mock plugin on a private `OMM_PIPE_NAME` pipe, no OBS). CTest runs 2 tests. The handshake
  order is app-first: the app/server creates the pipe and sends its app `HELLO` first; the
  plugin client rejects any first frame that is not `HELLO`, validates the app `HELLO`, then
  sends plugin `HELLO`, `CREDIT(8)`, periodic `STATUS` and answers `PING` with `PONG`. The
  Phase 0 property dialog shows version/connection/
  buffer/underrun/overflow status, and the test client is a C++ throwaway
  (`plugin/tools/tone_client.cpp`) rather than a Rust example.
  Playout timestamps derive from the resynchronizable 100 Hz `PlayoutClock` (`next_tick`),
  fed by a fresh `os_gettime_ns()` read after each wait; a >20 ms stall resyncs the grid so
  later timestamps stay aligned. Waiting uses `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`
  waited together with the stop event; a coarse fallback is used only if the timer is
  unavailable (no busy loop). Pipe lifetime is safe: `PipeConn` closes handles only in its
  destructor after the final `shared_ptr` release; `cancel()` sets cancelled + a separate
  `cancel_event` + `CancelIoEx` without closing handles; overlapped awaits cancel their
  specific `OVERLAPPED` and wait `GetOverlappedResult(..., TRUE)` before returning; writer
  failures cancel instead of closing. `source_destroy` signals stop, cancels, joins the
  receiver and playout threads, then releases/closes. `plugin-tone.exe` plays the app side
  (app `HELLO` first), runs a concurrent reader draining/validating plugin
  `HELLO`/`CREDIT`/`STATUS`/`PONG`/`ERROR`, uses `CREDIT` frames for flow control (2 s
  timeout), sends `PING`, and **requires at least one matching `PONG`** (750 ms wait at the
  end; a missing or mismatched `PONG`, plugin `ERROR`, credit/timeout, write or reader
  failure exits non-zero), cancels/joins cleanly before closing, and supports 15 s default
  through 300 s (verified against a mock plugin for 5 s and 60 s: 6000 packets/6000 CREDIT/59
  STATUS/1 PONG). `OMM_PIPE_NAME` overrides the pipe name for tests.
- Source data: fixed buffers only (~31 KB ring + planar arrays); no OBS settings; two
  threads started in `create`:
  - **Receiver thread:** loop: `CreateFileW` on the pipe (GENERIC_READ|GENERIC_WRITE,
    `OPEN_EXISTING`, no sharing; 500 ms first retry, then 1 s; wait interruptible by
    stop event) -> verify server image -> handshake as above (read app `HELLO` first with a
    2 s timeout; reject any first frame that is not `HELLO`; validate protocol/format; the
    playout thread then sends plugin `HELLO`/`CREDIT(8)`) -> read loop parsing frames into the
    ring, updating connection/status, recording `PING` nonce for the playout thread's
    `PONG`, handling `STATE`/`ERROR`; on any error/EOF/timeout: log transition once,
    reset ring/credits/streaming state, close handle, retry. Never writes to the pipe
    directly.
  - **Playout thread:** 100 Hz `PlayoutClock` schedule (high-resolution waitable timer
    against a fresh `os_gettime_ns()` grid; a >20 ms stall resyncs the grid so later
    timestamps stay aligned, never burst catches up). While the source is alive each tick emits one
    `obs_source_audio` of 480 frames: `data[0]` / `data[1]` point to fixed planar
    `float left[480]`, `float right[480]` deinterleaved from the popped packet (or
    zeros), `frames = 480`, `speakers = SPEAKERS_STEREO`,
    `format = AUDIO_FORMAT_FLOAT_PLANAR`, `samples_per_sec = 48000`,
    `timestamp = base_ns + emitted_frames * 1_000_000_000 / 48000` (monotonic 48 kHz
    grid derived from emitted tick count, never per-tick wall-clock jitter). This thread
    is also the sole pipe writer: sends plugin `HELLO` and `CREDIT(8)` once the app `HELLO`
    is received and validated (the app sends its `HELLO` first), `CREDIT(1)` per popped packet, `PONG` for the latest
    `PING`, `STATUS` ~1 Hz; all writes non-blocking/bounded so a full pipe never stalls
    the audio tick (on failure it cancels the connection; receiver reconnects).
- `destroy`: signal stop, cancel pending overlapped I/O, join the receiver and playout
  threads, then release/close the pipe handle and free source data. `obs_source_output_audio`
  runs only on the joined playout thread, so no calls after `destroy` returns.
- Always 48 kHz stereo f32 planar to OBS; OBS resamples to its own audio rate when it is
  not 48 kHz. No video callbacks, no filters, no custom drawing.
- Logging via `blog()`: connect/disconnect transitions at `LOG_INFO` (deduplicated),
  version mismatch / ACL / identity / protocol errors at `LOG_WARNING` (once per reason
  change), module/OBS version at load; never log audio samples.

### 5.6 App-managed OBS plugin discovery, install, upgrade, rollback and uninstall

The app owns the plugin lifecycle: it discovers OBS, installs its bundled plugin payload
into the right directory, automatically removes older/duplicate owned copies and upgrades
so a version mismatch cannot occur in normal operation, and rolls back/uninstalls cleanly.
All registry/process/filesystem work runs on a dedicated **`omm-plugin-install` worker**
(single-flight, off engine/UI threads); the engine only stores settings and publishes
snapshot views.

**Bundled payload and version source of truth.**
- The app release ships `plugin\` beside the exe (portable folder distribution; not
  embedded in the MIT exe): `obs-music-manager.dll`, `LICENSE` (GPL-2.0-or-later) and
  `README.txt`. Release packaging copies the CI-built plugin output there; a standalone
  plugin zip is also published for manual installs. The bundled payload is the app's own
  build resource; the app knows the expected `plugin_version` (semver) and `protocol`
  (`1`) as build-time constants kept in sync with the plugin build (CI checks the payload
  DLL exists in the app release folder).
- **No SHA-256 or manifest/hash comparison is used for version detection or
  install/upgrade.** The **running plugin is the source of truth for its version**: on
  named-pipe connect its `HELLO` reports `plugin_version`, `protocol` and optionally the
  OBS version it loaded into (§5.4). The app compares that spoken version/protocol with
  its bundled/expected version/protocol (and the discovered OBS exe version for the OBS
  guard). There is no installed manifest file and no on-disk hash check; ownership for
  replacement/cleanup is by exact app-owned module names (`obs-music-manager.dll`,
  `obs-music-manager\` folder, `data\obs-plugins\obs-music-manager\`).
- **Compatibility / upgrade policy:**
  - spoken `plugin_version` == bundled expected version and protocol == 1 → **Current**:
    nothing to do, streaming allowed.
  - spoken version **lower** than bundled expected, or spoken protocol lower/older than
    expected → **Outdated**: refuse AUDIO until upgraded; trigger the automatic upgrade
    (stage bundled files, remove old owned copies in current + legacy locations, close
    OBS gracefully with user consent, replace, restart OBS; after restart verify the
    newly spoken handshake version matches the expected version). If OBS cannot restart
    now (streaming/recording, user declines, not connected, needs restart), status stays
    "Restart OBS to finish update" and cable keeps working.
  - spoken version **newer** than expected: never downgrade automatically. Protocol == 1
    → report "newer plugin" (compatible; streaming allowed, no upgrade action). Protocol
    newer/incompatible with this app → **Incompatible**: refuse AUDIO, report that the
    app must be updated, leave the newer plugin in place; cable fallback.
  - **No handshake** (plugin missing, failed to load, OBS closed, or an old plugin too
    incompatible to complete `HELLO`): with the direct route enabled, install/overwrite
    the bundled plugin when OBS is not running; if OBS is running without a matching
    handshake, show "install/update requires OBS restart" and offer graceful close →
    install → restart. Never stream without a protocol-1 handshake whose spoken version
    is not lower than expected.
  - OBS guard: discovered `obs64.exe` version must be >= 33 (`obs_min` baseline; use the
    version reported in the handshake/properties as confirmation). OBS < 33 or an
    unsupported major → **Unsupported OBS**: no auto install, plugin route unavailable
    with a clear message, cable fallback. v1 ships one payload for OBS 33 x64.
  - Any handshake disagreement (e.g. OBS still loaded an old/legacy copy while newer
    files are on disk) surfaces as Outdated and blocks AUDIO; the fix is the normal
    upgrade + legacy cleanup + consented restart flow.

**OBS discovery.**
- Sources (all read-only, worker only):
  1. Running OBS process image path: enumerate processes for `obs64.exe` and read the
     image path (`QueryFullProcessImageNameW`); never opened for write/kill; multiple
     running instances listed.
  2. Windows uninstall registry (HKLM 64-bit, WOW6432Node, HKCU entries whose display name
     is OBS Studio / publisher OBS Project): derive the OBS folder from InstallLocation /
     DisplayIcon / UninstallString; accept `<dir>\bin\64bit\obs64.exe` (installed layout)
     or `<dir>\obs64.exe`.
  3. Default installed path `%ProgramFiles%\obs-studio\bin\64bit\obs64.exe` when present.
  4. Persisted user choice `settings.obs_install_path` (folder or exe file); revalidated
     every scan.
- Validation: normalize/resolve the folder (reject missing, non-file, reparse-point
  escapes), locate `obs64.exe` at `<picked>\obs64.exe` or `<picked>\bin\64bit\obs64.exe`,
  read the OBS version from the exe's version info; derive `<obs folder>` as the directory
  containing `obs64.exe`. Invalid pick → inline error ("No obs64.exe found in <path>"),
  previous value kept.
- **Classification:** **Regular installed** when the exe matches a registry/default
  Program Files discovery (even if OBS itself is installed in a custom folder) → plugin
  target is always `C:\ProgramData\obs-studio\plugins\obs-music-manager\` (+
  `obs-music-manager\data\`). **Portable** when user-chosen/discovered outside that
  classification (e.g. extracted OBS folder) → target is
  `<obs folder>\plugins\obs-music-manager\` (+ `data\`). Discovered installs are shown
  with path, version and kind; the running OBS exe path selects the active restart target
  (regular and portable targets are each managed; the ProgramData store is shared by all
  regular installs).
- **Legacy/duplicate cleanup** (prevents OBS loading two copies): for every known OBS
  folder and machine-wide legacy roots, look for app-owned names only:
  `<obs folder>\obs-plugins\64bit\obs-music-manager.dll` +
  `<obs folder>\data\obs-plugins\obs-music-manager\`,
  `C:\ProgramData\obs-studio\plugins\bin\64bit\obs-music-manager.dll` (+ its matching
  `data\obs-plugins\obs-music-manager\` if present), and
  `C:\Program Files\obs-studio\obs-plugins\64bit\obs-music-manager.dll` +
  `data\obs-plugins\obs-music-manager\` when present (OBS 34+ no longer loads these; still
  cleaned). Only exact app-owned filenames/folders (our module name / owned folders) are
  removed; other plugins' files are never touched. Cleanup runs as part of install,
  upgrade and uninstall.

**Install / upgrade / rollback / uninstall algorithm.**
1. Scan produces desired state per target/legacy root from the link handshake (spoken
   plugin version/protocol), OBS running state and discovered copies; if handshake says
   current (== expected version, protocol 1), OBS is closed/running with nothing pending
   and no legacy owned copies exist → no-op, no writes. With OBS closed there is no
   spoken version: on a trigger (start, route switch, OBS exit) overwrite/replace the
   target with the bundled payload (cheap, idempotent); the next handshake verifies it.
2. **Running-OBS guard:** if `obs64.exe` is running (any discovered path), never replace
   a loaded DLL in place and never force-close/kill. If there is no matching handshake
   (plugin missing, old plugin cannot speak, outdated version loaded), status is
   "install/update requires OBS restart"; stage the bundled files under
   `config/plugin-staging/<plugin_version>/` (derived copy of the app's `plugin\` folder,
   safe to delete/recreate) and offer graceful close → install → restart (consent flow
   below). First install while OBS is running (DLL not loaded yet) may copy into the
   target folder now, but stays `RestartRequired` until OBS restarts; unlocked legacy
   files are cleaned, locked ones stay pending.
3. **Streaming/recording guard:** if the app is connected to OBS over obs-websocket and
   OBS reports streaming or recording active (existing worker state; query
   `GetStreamStatus`/`GetRecordStatus` on demand when unknown), never prompt, close,
   restart or apply — defer and report "OBS is streaming/recording; plugin update
   deferred". If OBS is running but the app is not connected to obs-websocket, idle state
   cannot be verified: never auto-close/restart; defer or write only non-loaded new files
   and report "Restart OBS to finish".
4. **Apply when OBS is not running** (or after a consented graceful restart): copy the
   staged bundled files to temporary names inside the target directory (`*.tmp-<id>`,
   flushed/closed) → move the existing owned folder/old DLL to
   `obs-music-manager.old-<ts>` backup → move new files into final names → remove the
   backup and legacy owned copies. Any failure at any step restores the backup
   (rollback), removes temps and reports `Error` with the old state intact (if rollback
   itself fails, keep the backup and show its path; no partial unknown files). No content
   hashing is involved. After a consented restart, verify the newly spoken handshake:
   plugin version == expected and protocol == 1; if OBS still speaks an older version,
   treat as Outdated (old copy still loaded/found), clean again and report without
   streaming. Idempotent and safe to retry; single-flight worker.
5. **Pending operations** are retried automatically at app start, when the OBS process
   exits (process handle wait with `SYNCHRONIZE`, or observed on OBS disconnect/connect
   with a throttled ~2 s recheck while pending — never busy-polled on the engine thread),
   and after a consented restart. Pending uninstall is also held in memory for the
   session and applied when OBS exits; if the app closes first, the user repeats Uninstall.
6. **Uninstall** (explicit button + confirmation): remove the owned target folder/DLL,
   all discovered legacy owned copies and pending staging for this plugin; never
   touch OBS config/scenes/sources (`%APPDATA%\obs-studio`, scene collections) or other
   plugins. Same running/streaming guard; if locked, offer "Restart OBS now" or defer
   in-session. Already absent → success (idempotent).
7. **Rollback:** per-operation backup restore; a working old plugin stays installed if the
   new copy/move fails.

**Permissions / UAC.**
- The worker tries direct filesystem operations first (portable OBS folder under a
  user-writable path needs no elevation; an elevated app or writable ProgramData also
  succeeds).
- On access denied for ProgramData or Program Files targets, the app launches **its own
  exe in a fixed helper mode** via `ShellExecuteW("runas", ...)` (one UAC prompt):
  `obs-music-manager.exe --plugin-helper <install|upgrade|uninstall> <obs-folder>
  <payload-dir>`. The helper re-validates everything itself: allowed operation enum;
  payload source is the app-owned `plugin\` folder beside the running app exe (or its
  app-owned staging copy) containing only the fixed module files as regular files (no
  reparse points/extra files; no hash check); whitelisted target roots (ProgramData
  plugin store, `<validated obs folder>\plugins`, owned legacy paths under validated
  roots); normalized paths without `..` or directory reparse points; resolved destination
  must remain inside the allowed root; unknown arguments rejected. It performs the same
  atomic copy/replace/cleanup and exits with a status code; the app re-scans files (target
  present, old/legacy copies gone) after the helper returns (never trusts the exit code
  alone), and the OBS handshake after the next start verifies the spoken version. No
  service, no scheduled task, no persistent elevated process. UAC cancel/failure → `NeedsElevation` with instructions
  (retry, use a portable OBS folder under the user profile, or copy manually). Unit tests
  cover helper argument validation only (never trigger real UAC in CI).

**OBS running / restart flow.**
- Running `obs64.exe` is detected by process snapshot + image path; streaming/recording
  state comes from the OBS worker (websocket). **Never call `TerminateProcess`/force-kill
  OBS**, never close OBS while streaming/recording, never close an OBS the app is not
  connected to.
- When OBS is running, connected and idle and the user consents ("Restart OBS now" in the
  UI prompt): gracefully close the OBS main window (`WM_CLOSE` to the OBS PID's main
  window), wait up to ~15 s for process exit; on timeout/failure abort without killing and
  report "Restart OBS manually"; then apply the pending install/upgrade, relaunch the same
  `obs64.exe` path (command line preserved when readable, else plain exe); OBS websocket
  reconnects via the existing worker. If the user declines or OBS is streaming/recording
  or not connected → defer; status "Restart OBS to finish plugin update", and plugin-route
  AUDIO stays blocked until the restarted OBS speaks the expected protocol-1 version
  while cable keeps working.
- **No handshake while OBS is running** (plugin missing, old plugin cannot complete
  `HELLO`, source not created yet): show "install/update requires OBS restart"; the
  graceful close → install → restart offer uses the same consent and streaming/recording
  guards. If OBS is closed, install/overwrite the bundled plugin directly and verify via
  the handshake on the next OBS start.

**Automatic trigger rules and opt-out.**
- `settings.plugin_auto_install: bool` default `true` (checkbox "Keep OBS plugin installed
  and updated automatically" in Settings → OBS).
- With it enabled, the worker automatically installs/upgrades/cleans owned copies when:
  app starts and an OBS 33+ install is detected; a new OBS target is discovered/validated
  (including the user choosing an OBS folder); OBS connects/exits a running state; route
  is switched to `ObsPlugin`; a handshake reports an older plugin version or older
  protocol than the app's bundled/expected version. Single-flight, idempotent, failures
  surface as status/log without blocking playback or the cable route.
- Opt-out stops automatic writes/upgrades; discovery and status remain, manual Install /
  Update / Uninstall still act only on explicit clicks, and an existing plugin is left
  alone. Uninstall is always explicit; switching routes never auto-uninstalls.

### 5.7 OBS setup, route switching, UI and install UX

- **Setting:** `settings.audio_route: AudioRoute` — `Cable` (default, serialized
  `"cable"`) or `ObsPlugin` (serialized `"obs_plugin"`), unknown values normalized to
  `cable`. Independent of `settings.output_device`, which remains the cable endpoint
  picker.
- **Settings -> OBS controls:**
  - "Audio route" segmented control / radio rows: **VB-Cable (default)** and
    **OBS plugin (direct)**, with short helper text (direct route uses the bundled OBS
    source plugin; the app installs/updates it automatically when OBS is detected).
    Changing applies immediately and persists.
  - **OBS installation block** (from `Snapshot.plugin_install`): detected OBS path(s) +
    version + kind (installed/portable/running) or "OBS not found"; **Choose OBS
    folder...** button (Rune native folder picker -> command carrying the path; UI never
    reads disk) for portable/custom OBS, persisted as `settings.obs_install_path` with
    inline invalid-path error.
  - **OBS plugin block:** bundled expected version, spoken plugin version/status from the
    link handshake (Missing / No handshake / Installed — current / Older — upgrade
    available or staged / Newer plugin — compatible or incompatible / Restart OBS to
    finish update / Update deferred (OBS streaming or recording) / Install or update
    requires OBS restart / Needs administrator permission / OBS unsupported / Error:
    <detail>), progress while working, **Install / Update plugin** and **Uninstall
    plugin** buttons (uninstall confirms, leaves OBS scenes/sources/config untouched),
    checkbox **Keep OBS plugin installed and updated automatically**
    (`settings.plugin_auto_install`, default on), and when an update is pending:
    **Restart OBS now** (consent; disabled/blocked while streaming/recording or not
    connected). Paths/results are logged.
  - **Plugin link status** from `Snapshot.plugin_link`: e.g. "Plugin connected (vX)",
    "Waiting for OBS plugin", "Connected — app audio route is VB-Cable", "Plugin vX is
    older than vY — upgrade and restart OBS", "Plugin vX is newer (protocol compatible)",
    "Plugin protocol N is incompatible — update the app", "Pipe error: <detail>", plus
    small stats (buffered packets, underruns) when connected. Honest states; no fake
    connected state in demo/offline UI.
  - "Set up OBS source" button (still disabled while OBS is offline) targets the route
    selected when clicked; result continues to go to `obs.setup_message`, log and
    notices; messages name the route and counts. A route change while setup is in
    flight does not corrupt the message.
  - Settings -> Audio cable device picker stays usable and gets a note that the device
    applies to the VB-Cable route only.
  - Help screen gets "OBS plugin (direct audio)": automatic install/update behavior and
    UAC prompt, restart OBS flow, choosing a portable OBS folder, manual copy fallback,
    uninstall, when to use cable, and source setup. New controls use `theme.rs`
    spacing/height tokens; keyboard activation uses existing `widgets::key_activate`
    patterns; demo fixtures/headless snapshots cover missing, outdated/pending-restart,
    needs-elevation, installed and error states.
- **`SetupSource` with route = plugin** (`ObsCommand::SetupSource` carries the route
  chosen at click time):
  - Derived plugin input name = `"<cable source name> (Direct)"` (normalized
    `settings.obs_source_name`, default `Scene Music` -> `Scene Music (Direct)`).
  - Availability: call `GetInputKindList`; if the unversioned
    `obs_music_manager_source` is missing, emit `SetupResult { ok: false }` with the
    plugin install status/action: "OBS does not list the Obs Music Manager source plugin.
    Install/update the bundled plugin (Settings -> OBS) or copy
    obs-music-manager.dll for OBS 33+ to
    C:\ProgramData\obs-studio\plugins\obs-music-manager\ (portable:
    <OBS folder>\plugins\obs-music-manager\) and restart OBS." (If the server
    does not know `GetInputKindList`, attempt `CreateInput` and surface its error.)
    Modify no scenes on failure.
  - Reuse/create: if an input of kind `obs_music_manager_source` already exists, reuse
    it (prefer the exact derived name, else the first sorted by name); if the derived
    name exists with a different kind, report the existing collision error pattern.
    Otherwise `CreateInput` with derived name, `inputKind = obs_music_manager_source`,
    current program scene (existing fallback), `sceneItemEnabled: true`, no
    `inputSettings`.
  - Monitor type NONE best effort (`SetInputAudioMonitorType` with the existing enabled
    fallback). No `SetInputSettings` device call for the plugin input.
  - Add as an enabled scene item in every scene with the existing
    `GetSceneItemList` -> `CreateSceneItem` / re-enable via `SetSceneItemEnabled` logic
    and counts; fail per scene as today.
  - **Never delete or modify the cable input or its scene items.** When both inputs
    exist, only the active route receives signal (app sends no WASAPI render stream on
    plugin route and no AUDIO on cable route), so no double output. Plugin setup
    message notes the cable source is left in place.
  - Setup never runs automatically on route change or scene collection change; the
    button is the single place OBS scenes are modified.
- **Route switch while playing — choice:** **clean swap by restarting the active voice
  at its current position on the new sink.** Engine captures
  `pos_ms = audio.position_ms()` (from `frames_played`, valid while paused too), sends
  `AudioCommand::SetRoute(...)`, and restarts the same track at `pos_ms` without
  touching playlist cursor/bag/mode/paused state and without emitting `TrackEnded` or
  auto-advancing (existing seek/restart mechanics; stale voice tokens ignored by the
  existing token checks). If paused, it stays paused at the same position
  (`SetPaused(true)` before `Play`). No crossfade on route switch.
  - **Tradeoff:** brief gap (typically < 0.2 s for local files; may be seconds if a
    YouTube stream must be re-resolved/re-seeked, same as an existing seek) and never
    two sinks active at once. A live sink swap (keeping the mixer/voice running while
    replacing the sink thread) would avoid the gap but needs dual-sink overlap/readiness
    handoff and risks double output or losing the voice on open failure — not worth it
    for background music. Restart failure (missing file / resolver error) behaves like a
    failed seek (existing error path), playlist state unchanged.
- **Repeated same-route command** is a no-op (no restart). Switching when idle just
  swaps the sink.

### 5.8 Data, commands, events, files

- **Settings:** `audio_route: AudioRoute` (new field; default `Cable`; serde
  `cable`/`obs_plugin`; normalize unknown -> cable); `obs_install_path: Option<String>`
  (user-chosen OBS folder/exe path; trimmed, blank -> None; `#[serde(default)]`);
  `plugin_auto_install: bool` (default `true`). Schema: **next schema bump after
  whatever is current at landing** (current schema is v6 when drafted; another feature
  may bump it first — do not hard-code the version). Old files load with `audio_route =
  cable`, `obs_install_path = None`, `plugin_auto_install = true`. No installed plugin
  version or manifest is persisted: the handshake reports the running version and
  discovery re-runs each scan/start; no runtime install state file.
- **Snapshot additions:** `audio_route` (and/or `plugin_link` carrying it),
  `plugin_link: PluginLinkView { state: PluginLinkState, plugin_version: Option<String>,
  protocol: Option<u16>, obs_version: Option<String>, detail: Option<String>, stats:
  Option<PluginStats> }` where `plugin_version` is the **spoken** handshake version;
  `PluginLinkState::{Listening, Connected, Incompatible, Error}`; `PluginStats` =
  buffered/capacity/underruns/overflows + app route/streaming. New `plugin_install:
  PluginInstallView { obs: Vec<ObsInstallView { path, version, kind: ObsKind::{Regular,
  Portable}, source, running: bool }>, selected_obs_path: Option<String>,
  bundled_plugin_version: String, state: PluginInstallState::{Idle, Working, Missing,
  NoHandshake, Current, Outdated, NewerCompatible, Incompatible, RestartRequired,
  UpdateDeferred, NeedsElevation, UnsupportedObs, Error}, detail: Option<String>,
  targets: Vec<PluginTargetView { path, present: bool, spoken_version: Option<String> }>,
  pending: Option<PendingPluginAction> }`. Demo fixture adds deterministic plugin
  link/install states for headless snapshots. Existing `audio` view keeps naming the
  active sink/device; plugin sink label `OBS source plugin (direct)`.
- **Commands/events:**
  - `Command::SetAudioRoute { route }` (UI -> core): normalize/persist, send
    `AudioCommand::SetRoute`; if playing, restart active voice at saved position as
    above. Same-route no-op.
  - `AudioCommand::SetRoute(AudioRoute)` (audio thread): stop/join old sink, clear
    ring, start new sink, drop active/pending voice silently, emit
    `DeviceStarted`/`DeviceError` for the new sink.
  - `Command::SetObsInstallPath { path: Option<String> }`, `Command::SetPluginAutoInstall
    { enabled: bool }`, `Command::InstallOrUpdatePlugin` (manual), `Command::
    UninstallPlugin`, `Command::RestartObsForPlugin` (user consent to graceful
    close -> apply pending -> relaunch; refused while streaming/recording/not
    connected). All spawn/signal the single-flight `omm-plugin-install` worker; the
    engine stays non-blocking.
  - `ObsCommand::SetupSource { route: AudioRoute }` (or setup payload) -> worker picks
    cable vs plugin flow; `ObsEvent::SetupResult` shape unchanged.
  - `plugin::PluginEvent` -> `InternalEvent::Plugin(...)` pump -> engine updates
    `plugin_link` and publishes; `plugin::spawn()` returns `LinkHandle` passed to
    `audio::spawn`/sink. Handshake version/protocol updates also notify the install
    worker so an older spoken version queues an upgrade (when auto is on) or surfaces
    the status/action.
  - `omm-plugin-install` worker events -> `InternalEvent::PluginInstall(PluginInstallView)`
    -> engine stores/publishes `plugin_install`. Worker may call obs-websocket status
    via the existing worker state (or request stream/record status) and waits on the OBS
    process handle only on its own thread.
- **Files/modules (proposed):**
  - `src/plugin/{mod.rs, protocol.rs, server.rs, tests.rs}` — pipe server, framing,
    status/credits, ACL, mock-client tests.
  - `src/plugin/install.rs` (+ `install/{discover.rs, apply.rs, helper.rs, tests.rs}`) —
    OBS discovery/version/classification, bundled payload staging, install/upgrade/
    rollback/uninstall, legacy cleanup, running-OBS/elevation/restart helpers, mockable
    providers. `--plugin-helper` dispatch runs at the very start of `main`/lib before
    the single-instance guard, UI or console setup (no window, validates args, exits).
  - `src/audio/{sink.rs, plugin_sink.rs, mixer.rs, mod.rs}` (+ existing `wasapi.rs`
    wrapped as `CableSink`) — abstraction, pump, `SetRoute`, ring reuse.
  - `src/core/engine.rs` + tests — route state, switch/restart, plugin link/events,
    install view/commands, snapshot fields, setup payload.
  - `src/obs/{mod.rs, worker.rs, tests.rs}` — plugin-kind setup path.
  - `src/api.rs` — `AudioRoute`, `PluginLinkState/View/Stats`, `ObsKind`,
    `PluginInstallState/View`, `Command`, `Snapshot`.
  - `src/ui/settings/obs.rs`, `src/ui/help.rs`, `src/ui/demo.rs` — route picker, link
    status, OBS path/plugin install controls, instructions, demo fixtures.
  - `plugin/` — CMake, C++ sources/headers, version constants synced with the app,
    host tests, `README.md`, `LICENSE`; release packaging copies `obs-music-manager.dll`
    + `LICENSE` + `README.txt` into `<dist>\plugin\` beside the app exe.
  - CI workflow, `THIRD_PARTY_NOTICES.md`, `README.md`, `SPEC.md`, `AGENTS.md`,
    `docs/AUDIO_ROUTING.md`, `docs/BACKLOG.md`.

### 5.9 Failure handling and edge cases

| Case | Behavior |
| --- | --- |
| App not running | Plugin `CreateFileW` fails; retries 500 ms then 1 s; logs once per transition; emits silence; properties show "Waiting for Obs Music Manager"; no spam. |
| OBS not running / plugin not loaded | App listener waits; route = plugin keeps "playing" (mixer advances, frames dropped, no `DeviceError`/`TrackEnded`); switching to cable restores sound; no auto-fallback. |
| Plugin installed but source not added | No client connects; app status shows no handshake while the install block shows files present; UI/Help explains source setup; user can still change route. |
| Plugin missing at setup | Setup error names the install path/OBS restart; no scenes modified; install block offers Install/Update. |
| Handshake: version equal | Expected + protocol 1 -> Current; streaming allowed; no file writes. |
| Handshake: version lower / protocol older | Outdated: AUDIO blocked (`ERROR`/status), automatic upgrade staged, needs graceful OBS restart (blocked while streaming/recording); cable works meanwhile; after restart the new spoken version is verified. |
| Handshake: version newer, protocol 1 | Newer plugin reported (compatible); no downgrade, no writes; streaming allowed. |
| Handshake: protocol newer/incompatible | Incompatible: never delete; AUDIO refused; asks to update the app; cable fallback. |
| No handshake (missing, failed to load, OBS closed, old plugin cannot speak) | Direct route enabled: install/overwrite bundled plugin if OBS not running; if OBS running, "install/update requires OBS restart" + graceful close -> install -> restart offer (same guards). |
| OBS unsupported (< 33 / unsupported major) | No auto install; plugin route unavailable with clear message; cable fallback. |
| OBS running (locked DLL) | Never overwrite loaded DLL, never kill OBS; stage payload under `config/plugin-staging/`, mark RestartRequired; offer graceful "Restart OBS now" when connected+idle+consented, else defer. |
| OBS streaming or recording | Never prompt/close/restart/apply; update deferred until safe; plugin route blocked on mismatch, cable keeps working. |
| OBS running, not connected to app | Idle state unverified: never auto-close/restart; defer or write only non-loaded files; message "Restart OBS to finish". |
| Graceful OBS restart timeout/refusal | Abort without killing; keep pending state; report "Restart OBS manually". |
| Access denied on ProgramData/Program Files | Direct write fails -> helper mode UAC prompt; cancel/failure -> NeedsElevation, no partial state; portable OBS folder path avoids elevation. |
| Copy/move failure during apply | Rollback restores backup; temps removed; error reported; working old plugin intact. |
| Installer payload missing/unreadable (broken app distributable) | No writes; Error state names the missing payload file; cable unaffected. |
| Legacy duplicate plugin copies | Detected by exact owned names across current + legacy roots; removed during install/upgrade/uninstall so OBS cannot load two copies or an older DLL. |
| OBS exits mid-operation | Worker retries/stages and applies on process exit or next start; idempotent. |
| OBS restart / source re-created | Pipe drops -> Listening; plugin reconnects within ~1 s of source create/load; app feeds current audio after handshake/credits; silence gap only while OBS is restarting. |
| App restart | Pipe vanishes -> plugin sees EOF, reconnects every 500 ms/1 s; new app instance recreates listener; discovery/install scan re-runs; plugin resumes when app plays. |
| Pipe ACL / identity rejection | Connection rejected, logged once at warning, retried 1 s later; app stays Listening (or `Error` if its own pipe creation failed); no crash loop. |
| Two OBS instances / plugin clients | One active client; second waits/retries; when active disconnects, next accepted. Document single active OBS. |
| Underrun / overflow | Underrun = silence + counter + prefill; overflow = drop oldest + counter + credit return; never blocks audio path, never repeats/stretches. |
| Stalled peer | 3 s no-frame timeout closes; bounded queues drop instead of blocking; both reconnect. |
| App route switch | Old sink joined before new starts; voice restarted at position; YouTube seek/resolve may take seconds; failure follows the failed-seek path. |
| Both sources in OBS (cable + plugin) | Only the selected route receives signal; other source is silent; existing cable source never auto-deleted. |
| Scene collection change / new scene | Existing scene/playlist behavior unchanged; user re-runs "Set up OBS source" to cover new scenes (F-15 self-check stays separate). |
| Pause / crossfade / seek / track change / natural end | Pure PCM over the pipe; app already renders fades/silence; plugin plays frames and emits silence ticks when app is idle; no transport commands on the wire. |
| OBS audio rate != 48 kHz | OBS resamples plugin output; plugin always emits 48 kHz stereo f32. |
| Recording / stream | Plugin source mixes like any OBS audio source; Monitor NONE set by setup; verified via OBS recording in tests. |

**Fallback policy:** explicit only. No silent fallback to cable and never to the default
playback endpoint (fixed constraint). Switching back to **VB-Cable** is the user's
fallback and the app states when the plugin route has no signal.

### 5.10 Budgets, latency, measurements

- **App budgets (SPEC §1.1, unchanged):** hidden idle <= 12 MB, window idle <= 20 MB,
  streaming <= 30 MB flat, streaming CPU < 2% of one core, hidden idle ~0%. The pipe
  listener + link threads + install worker (idle: no polling loop; process/pipe
  events/staging cache only while working) must fit; measure with route cable vs
  plugin, connected vs disconnected, install worker idle; lazy listener start is the
  fallback if needed.
- **Plugin overhead (new, reported separately):** fixed buffers ~31 KB ring + planar
  arrays; target incremental OBS private working set < ~2 MB and CPU < ~0.5% typical
  (100 ticks/s, ~384 KB/s pipe). Record actual numbers.
- **Latency target (background music, not lip-sync critical):** pump phase <= 10 ms +
  prefill 20 ms + pipe (< ~2 ms) + OBS internal audio buffering (~20-50 ms,
  OBS-controlled) = **~50-80 ms typical, hard target <= 150 ms p95** from app mix to
  OBS. Measure in Phase 0 and Phase 4 (plugin receive->output timestamps plus
  end-to-end tone onset in an OBS recording vs app logged start, noting OBS
  recording-clock limits). **Phase 0 spike measurement (2026-12-22):** 26 ms from
  handshake to first audio output inside the plugin (plugin tick/prefill; OBS adds its own
  buffering) on portable OBS 33.0.3; the app-side pump phase and OBS-internal latency remain
  to be measured in Phase 4.

### 5.11 Test plan

- **Rust protocol/server tests (`src/plugin/`):** encode/decode round trip per kind;
  bad magic/oversized/truncated/unknown-kind rejection; HELLO validation and spoken
  `plugin_version`/`protocol` parsing; credit
  accounting (initial 8, decrement, increment, local return on drop, reset on
  reconnect); bounded queue drop-oldest; split/multi-chunk reads; real Windows named-pipe
  integration against the real server with a mock plugin client (handshake versions:
  equal, older, newer-compatible, protocol mismatch; audio delivery, backpressure/drop,
  reconnect, second client rejected, timeout) with injectable short timeouts and
  graceful skip if pipe creation is unavailable in CI.
- **Handshake version policy tests (pure):** semver compare table (equal, older, newer;
  prerelease/dirty strings handled predictably), protocol compare, matrix outcome
  (Current / Outdated / NewerCompatible / Incompatible / Unsupported); audio is never
  enabled for older or protocol-mismatched links; an older spoken version triggers the
  upgrade action when auto is on and is only recorded when off.
- **Installer tests (`src/plugin/install.rs`, temp dirs + injectable providers):**
  discovery from mock registry entries/default paths/running exe/user path; invalid and
  non-`obs64.exe` paths rejected; regular vs portable classification and target path
  mapping (ProgramData vs `<obs folder>\plugins\obs-music-manager\`); OBS version parse
  and unsupported-version refusal; legacy/duplicate ownership scan and cleanup removes
  only app-owned names and preserves sibling plugins/data/OBS scenes; auto-trigger
  rules + `plugin_auto_install` opt-out; install/upgrade copy, staging, atomic
  swap/backup, rollback on injected copy/move failure (old intact, no temps), idempotent
  repeat; uninstall removes target + legacy copies + staging and leaves OBS config
  untouched; running-OBS guard matrix (not running / running idle connected / running
  streaming / running recording / running disconnected) -> correct install/defer/prompt
  decisions; pending queue applied on mock OBS exit/next start; consent restart flow
  with mock process/window launcher (WM_CLOSE used, never TerminateProcess, abort on
  timeout or streaming); post-restart handshake verification (still older -> stays
  Outdated, equal -> Current); elevation helper argument validation (rejects unknown
  ops, arbitrary roots, `..`, reparse paths, payload dir outside app-owned folder;
  accepts validated ProgramData/portable roots only); no SHA/manifest code paths.
- **Rust sink/mixer/engine tests:** `PluginSink` with a mock `LinkHandle`/test clock
  (480 frames per 10 ms offer, zero-pad short pop, idle sends nothing, credit-zero drop
  policy, never blocks); `SetRoute` stops old sink before new, clears ring, drops voice
  silently (no `TrackEnded`), emits `DeviceStarted`; `SetDevice` remembered but not
  applied on plugin route; all existing audio/mixer/cable tests unchanged; engine route
  switch at saved position (playing + paused), preserves playlist cursor/mode/pause,
  ignores stale tokens, failed restart follows failed-seek path; settings
  serde/default/normalize (`audio_route`, `obs_install_path`, `plugin_auto_install`) +
  old-schema load; snapshot/demo fields for link + install states; setup/text commands
  update snapshot without blocking; OBS setup tests against the mock obs-websocket
  (missing kind error, create derived name, reuse existing kind input under another
  name, wrong-kind collision, re-enable disabled items, monitor NONE best effort, cable
  input untouched, failure messages).
- **Plugin C++ host tests (CTest, no OBS runtime):** frame parser edge cases, version
  constant reported in HELLO, ring prefill/underrun/overflow/drop-oldest, credit
  returns, silence fill, timestamp grid, `STATE.streaming` gating, PING/PONG; mock pipe
  integration test for connect/app-first handshake/credit/PONG/error paths (delivered in
  Phase 0 as `plugin-pipe-tests.exe`, CTest target `plugin_pipe_tests`). CI builds plugin
  debug/release against OBS 33 headers and runs these.
- **Live E2E (OBS 33.0.3 on this PC; Phase 0 spike and Phase 4):** Phase 0 spike done
  2026-12-22 (tone recorded by portable OBS 33.0.3 over the pipe with no WASAPI/cable path;
  see §5.12). The matrix below starts at Phase 1/3 features and stays open.
  1. Clean state: app detects installed OBS 33.0.3 at the default path, auto-installs
     the bundled plugin (UAC prompt if needed) into
     `C:\ProgramData\obs-studio\plugins\obs-music-manager\`; after OBS restart the kind
     appears in Add Source / `GetInputKindList`; Setup on plugin route creates/reuses
     source in every scene, enabled, Monitor Off.
  2. Handshake version checks: current (equal) streams; pre-seeded older plugin in
     ProgramData +/or legacy paths is detected as Outdated over the pipe, auto-upgraded
     (old copies removed), OBS restarted with consent, newly spoken version verified
     equal; a protocol-2 test build is reported incompatible and never streams; a
     newer-protocol build is not deleted.
  3. Simulated portable OBS folder under the user profile (copied OBS folder with
     `obs64.exe`): Choose OBS folder validates it and installs to
     `<folder>\plugins\obs-music-manager\` without elevation; invalid folder error is
     clear.
  4. Running-OBS guards: with OBS running idle, show restart prompt and apply via
     graceful close/relaunch; while streaming/recording, update is deferred (no close);
     with OBS unconnected, no auto-close; legacy DLL locked in running OBS is handled
     as pending restart.
  5. Route = plugin, play a 440 Hz test WAV/tone: OBS Audio Mixer meter moves; record
     ~10 s; ffmpeg `volumedetect`/`astats`/`silencedetect` confirms tone present and
     continuous; default device/cable capture stays silent (existing `cable_probe.py`)
     and speakers stay silent with Monitor Off.
  6. Scene switch, pause/resume crossfade, Next/Prev crossfade, seek, natural end and
     track change behave like cable; route switch preserves position/pause/playlist
     state with no spurious `TrackEnded`.
  7. OBS restart, app restart, source disable/re-enable, scene collection switch:
     reconnect within ~2 s, position kept, no deadlock.
  8. Remove/rename plugin, then explicit Uninstall: status/errors are clear; uninstall
     removes only owned plugin files (OBS scenes/sources/config intact); switching to
     cable restores audio; cable route unchanged when plugin present.
  9. Opt-out: with `plugin_auto_install` off, old plugin is not auto-updated; manual
     Install/Update still works.
  10. Soak ~1 h shuffle playback: flat memory, underrun count ~0, no crackle; measure
      latency, app hidden/window/streaming working set + CPU (cable vs plugin), plugin
      incremental OBS memory/CPU; record numbers in `plan.md`/README.
- **Gates:** existing `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test` + `tests/mvp_flow.rs`, UI smoke (`scripts\ui-smoke.ps1`) with a Settings
  -> OBS plugin-state snapshot, plugin CI build + tests. Live audio checks stay on
  demand, never in CI. Real UAC prompts are never automated in CI (manual E2E only).

### 5.12 Phased task plan

Rough size: **L, ~7-11 dev-days** (installer adds ~1.5-2.5 days over the audio/IPC
core); nothing else depends on it. Phase 0 is independent; Phase 1 depends on Phase 0's
ABI/protocol findings.

**Phase 0 — proof spike (~0.5-1 day) — DONE 2026-12-22.**
- [x] Minimal C++ plugin (kind `obs_music_manager_source`, one source with minimal pipe
      client or hardcoded test ring, `HELLO` reporting a `plugin_version` + `protocol`)
      built against OBS 33 SDK, loaded from
      `C:\ProgramData\obs-studio\plugins\obs-music-manager\` on OBS 33.0.3; listed in
      Add Source, shows in Audio Mixer, Monitor Off stays silent. **Delivered:**
      `plugin/src/plugin.cpp` (C++17) built with VS2022 CMake (`plugin/CMakeLists.txt`,
      `plugin/build.ps1`; sparse-cloned OBS 33.0.3 `libobs` headers, `obs.lib` generated
      from the installed `obs.dll`). Loaded on portable OBS 33.0.3 (DLL in
      `<portable OBS>\plugins\obs-music-manager\obs-music-manager.dll`, in OBS Loaded
      Modules), source `Obs Music Manager (Direct)` created via obs-websocket and listed in
      the Audio Mixer. Also copied manually to
      `C:\ProgramData\obs-studio\plugins\obs-music-manager\obs-music-manager.dll` for user
      testing (OBS restart required to load it).
- [x] Throwaway client (spec said Rust; delivered as C++ `plugin-tone.exe`) sends 440 Hz
      PCM over the pipe; record ~10 s in OBS; ffmpeg
      confirms tone in recording and silence on default/cable. **Delivered:** a C++
      throwaway client instead of Rust (`plugin/tools/tone_client.cpp` → `plugin-tone.exe`;
      opens the pipe server, does the app-side handshake, prints the plugin handshake
      `plugin 0.1.0, protocol 1, OBS 33.0.3`, streams a 440 Hz stereo tone at 100 packets/s).
      Recorded 6 s in OBS on portable OBS 33.0.3: ffmpeg measured the 440 Hz tone at mean
      −15.1 dB / max −11.4 dB; neither the plugin nor the tone client opens a WASAPI render
      endpoint or cable path.
- [x] Note build/SDK fetch commands, exact portable OBS plugin folder (simulate a copied
      portable OBS folder to confirm `<folder>\plugins\` loads), approximate latency;
      decide nothing else. **Delivered:** `plugin/README.md` + `plugin/build.ps1` document
      the sparse OBS 33.0.3 `libobs` header fetch and `obs.lib` generation from installed
      `obs.dll`; portable layout `<folder>\plugins\obs-music-manager\obs-music-manager.dll`
      confirmed on a portable OBS 33.0.3 copy; plugin-internal handshake→first-audio-output
      latency **26 ms** (plugin tick/prefill; OBS internal buffering adds its own). Plugin
      uses overlapped named-pipe I/O; `plugin/LICENSE` is GPL-2.0-or-later.
- Done when: tone recorded by OBS with no WASAPI render/cable path; build approach,
      portable layout and latency estimate documented. **Met 2026-12-22.**
- Follow-up hardening (2026-12-22, delivered): pure `plugin/src/{protocol.h, ring.h,
      playout.h}` shared by plugin, tone client and host tests (`plugin/tests/plugin_tests.cpp`
      → `plugin-tests.exe`, 1175 checks, CTest target `plugin_tests`); resynchronizable
      100 Hz `PlayoutClock` on a high-resolution waitable timer (coarse fallback only; >20 ms
      stall resyncs); safe pipe lifetime (`cancel()` + `CancelIoEx`; overlapped awaits cancel
      their specific OVERLAPPED and wait `GetOverlappedResult(..., TRUE)`; handle closed only
      after threads join); `plugin-tone.exe` concurrent reader with CREDIT flow control and
      PING/PONG, 15 s default up to 300 s (mock-plugin 5 s/60 s runs: 6000 packets/CREDIT,
      59 STATUS, 1 PONG). `plugin/CMakeLists.txt` option `OMM_BUILD_OBS_PLUGIN` (default ON;
      host targets build when OFF); `plugin/build.ps1` flags `-HostTestsOnly` and
      `-StubObsImportLib`, runs CTest; CI `plugin` job (windows-latest, OBS 33.0.3 headers,
      stub `obs.lib`) builds DLL + tone + tests and runs CTest. Verified locally: host-only
      build, full OBS 33 build via installed `obs.dll`, stub-OBS build, dumpbin symbol check.
- Round-2 hardening (2026-12-22, delivered): handshake order documented and enforced as
      app-first (app/server creates the pipe and sends app `HELLO` first; plugin rejects a
      non-`HELLO` first frame, validates the app `HELLO`, then sends plugin `HELLO` +
      `CREDIT(8)` + periodic `STATUS` and answers `PING` with `PONG`); `plugin-tone.exe`
      now requires at least one matching `PONG` (750 ms wait at reader stop/end) and fails
      non-zero on missing/mismatched `PONG`, plugin `ERROR`, credit/timeout, write or reader
      failure; `OMM_PIPE_NAME` env override added for tests (default pipe unchanged); new host
      pipe integration test `plugin/tests/pipe_integration_tests.cpp` →
      `plugin-pipe-tests.exe`, CTest target `plugin_pipe_tests` (valid handshake/credit/PONG
      exits 0; missing PONG, wrong nonce, plugin ERROR exit non-zero; unique
      `OMM_PIPE_NAME` pipe, no OBS). CTest now runs **2 tests** (`plugin_tests` +
      `plugin_pipe_tests`); host-only, full OBS 33, and stub-OBS builds verified with CTest
      2/2.

**Phase 1 — `AudioSink` + IPC core (~1.5-2.5 days).**
- [ ] `src/plugin/` protocol + server (ACL, accept, handshake carrying spoken
      `plugin_version`/`protocol`/`obs_version`, credits, bounded queue,
      reconnect/timeouts) with unit + real-pipe mock-client tests (incl. version matrix
      equal/older/newer/protocol mismatch at the link layer).
- [ ] `AudioSink` trait / `CableSink` refactor with no behavior change + `PluginSink`
      pump (100 Hz/480 frames, idle sleep, zero-pad, non-blocking offer) +
      `AudioCommand::SetRoute`; existing audio tests green.
- [ ] Settings data: `audio_route`, `obs_install_path`, `plugin_auto_install` + next
      schema bump + load/normalize tests; engine startup (`plugin::spawn`, link into
      audio); `Command::SetAudioRoute` with restart-at-position (playing + paused) and
      engine tests.
- [ ] Full C++ plugin (receiver + playout + properties + reported version constants) +
      host unit tests + local payload folder.
- Done when: Rust + plugin unit tests pass; real OBS plays audio/silence/reconnect with
      the plugin; spoken version shown in app status; cable route regression-free.

**Phase 2 — OBS setup, route UI, docs (~1.5-2.5 days).**
- [ ] `SetupSource` plugin path (kind availability, reuse/create derived name,
      collision, every-scene enabled coverage, monitor NONE, actionable error) + worker
      mock tests.
- [ ] Settings -> OBS route picker + plugin link status + instructions; Settings ->
      Audio note; Help section; notices; setup button targets selected route.
- [ ] Demo fixture + headless snapshots/trees for plugin route states (connected,
      waiting/outdated/mismatch, setup message); UI smoke updated if needed.
- [ ] `SPEC.md`, `README.md`, `AGENTS.md`, `docs/AUDIO_ROUTING.md`, plugin README
      updated in the change that lands the feature.
- Done when: full flow works from UI only; headless snapshots show real states; docs
      match behavior (no false claims before landing).

**Phase 3 — bundled payload, app-managed installer, CI, licensing (~2.5-4 days).**
- [ ] `plugin/` CMake + GPL-2.0-or-later LICENSE + README (**already present from Phase 0**);
      CI `plugin` job builds the DLL against OBS 33.0.3 headers with a stub `obs.lib` and
      runs host tests via CTest (**already present from Phase 0 hardening**); remaining:
      version constants kept in sync with the app build; release packaging copies the
      payload into `<dist>\plugin\` beside the exe; standalone plugin zip artifact.
- [ ] `src/plugin/install.rs` worker: OBS discovery (registry/default/running exe/user
      path; `obs64.exe` + version validation; regular vs portable target mapping);
      legacy/duplicate owned-copy scan/cleanup; staging + atomic install/upgrade +
      backup/rollback + uninstall; auto trigger rules + `plugin_auto_install` opt-out;
      handshake version policy (spoken version vs bundled; older -> upgrade, equal ->
      no-op, newer compatible -> keep, protocol incompatible -> block); no-handshake
      handling; pending-operation retry on OBS exit/start; running-OBS/streaming guards
      + consented graceful close/restart; UAC helper mode (`--plugin-helper`, early
      dispatch, validated roots/payload dir, no hash/manifest checks).
- [ ] Settings -> OBS install UI: OBS path picker/status, plugin version/state/
      progress, Install/Update, Uninstall (confirm), auto-update checkbox, Restart OBS
      now prompt; demo fixtures/snapshots for missing/outdated/pending-restart/
      needs-elevation/incompatible/error.
- [ ] Installer unit tests with mock providers (discovery, classification, version
      policy matrix, staging/swap/rollback, legacy cleanup, uninstall, guards, helper
      arg validation).
- [ ] `THIRD_PARTY_NOTICES.md` + About -> External tools entry (bundled GPL payload
      folder, source link); README/Help auto-install, UAC, restart, portable, manual
      fallback, uninstall instructions.
- Done when: app auto-installs/upgrades/uninstalls the plugin on temp-dir tests and a
      clean manual run; CI builds/tests plugin; notices/licenses accurate; MIT app
      binary contains no GPL code.

**Phase 4 — hardening, E2E, measurement, review (~1.5-2.5 days).**
- [ ] Full E2E matrix (§5.11), ~1 h soak, reconnect/handshake version/legacy-cleanup/
      missing-plugin/portable/auto-update/streaming-deferred/uninstall checks; real UAC
      flow on this PC.
- [ ] Measure and record latency + app/plugin memory/CPU for cable vs plugin routes;
      confirm app §1.1 budgets (install worker idle included); record in
      `plan.md`/README.
- [ ] Review fixes, all gates + live checks, verify no plugin binary/config/credentials
      committed (payload folder is release output, not committed), update backlog status
      row and `SPEC.md` §10 decision note.
- Done when: §5.14 checks pass, numbers recorded, review complete.

### 5.13 Open questions (with recommended defaults)

1. **Bundled payload placement:** `plugin\` folder beside the exe in the release
   distribution (recommended; keeps GPL payload separate from the MIT exe) vs embedding
   as an exe resource.
2. **Plugin repo location/licensing:** same repo `plugin/` directory with
   GPL-2.0-or-later (recommended) vs separate repo; confirm root app LICENSE and
   directory-level notice wording.
3. **OBS baseline:** OBS 33+ x64 only (recommended) vs also building for 28-32 legacy
   plugin paths.
4. **Auto-install scope:** auto-install/upgrade whenever an OBS 33+ install is detected
   with `plugin_auto_install` on, regardless of active route (recommended) vs only when
   `audio_route = obs_plugin`.
5. **Route switch:** restart voice at position (recommended; brief gap, no double
   output) vs live sink swap (seamless, riskier). Revisit only if the gap bothers users.
6. **Packetization:** 10 ms / 480 frames at 100 Hz fixed (recommended) vs 5 ms (lower
   latency, double IPC rate); not a UI tunable.
7. **Always-on listener vs lazy start** when route = cable: measure first, lazy is the
   fallback.
8. **Auto-fallback to cable when plugin missing:** none (recommended; explicit route and
   clear errors) vs auto-switch.
9. **Shared memory later:** only if measurements show pipe CPU/memory is material.
10. **Per-track metadata over IPC:** not in v1 (F-10 now-playing file stays separate).

### 5.14 Done when (whole feature)

**Phase 0 proof delivered 2026-12-22** (plugin + tone client in `plugin/`, verified E2E on
portable OBS 33.0.3, 26 ms plugin-internal handshake→output latency; host tests
`plugin-tests.exe` 1175 checks plus pipe integration `plugin-pipe-tests.exe` 4 scenarios,
CTest 2 tests, app-first handshake, `plugin-tone` requires a matching PONG; CI `plugin` job
with stub `obs.lib`; see §5.12). F-01 is
**not complete**: every remaining check below depends on Phases 1–4 and is still open.

- [ ] `AudioSink` abstraction: `CableSink` unchanged, `PluginSink` (100 Hz, 480-frame
      packets, non-blocking, idle-silent, zero-pad, drop policy); `SetRoute` drops voice
      silently and emits correct sink events; existing audio tests pass.
- [ ] `src/plugin/` server/protocol: current-user-only ACL, `PIPE_REJECT_REMOTE_CLIENTS`,
      single active client, versioned binary framing, HELLO validation, credits and
      bounded queues, reconnect/timeouts; unit + real-pipe tests.
- [ ] C++ plugin (`obs-music-manager.dll`, OBS 33+ x64) loads from the ProgramData
      layout, registers `obs_music_manager_source` ("Obs Music Manager (Direct)"),
      outputs 48 kHz stereo f32 planar PCM via `obs_source_output_audio` on a 100 Hz
      monotonic grid with silence prefill/underrun handling, reconnects 500 ms/1 s,
      shows status/errors in properties/log, destroys safely; CI builds + tests it.
- [ ] `settings.audio_route` (default cable), `obs_install_path`, `plugin_auto_install`
      (default true) + next schema bump + old-file normalization; Settings -> OBS route
      control, link status, instructions, Help; headless snapshot states.
- [ ] App-managed plugin lifecycle (`omm-plugin-install` worker): OBS discovery
      (default/registry/running exe/user path; `obs64.exe` + version validation; regular
      vs portable target mapping); bundled `plugin\` payload beside the exe; spoken
      handshake version is the source of truth (no SHA-256/manifest checks); older
      spoken version/protocol auto-upgrades (old current + legacy owned copies replaced,
      graceful consented OBS close/restart, blocked while streaming/recording, restart
      verification of the newly spoken version); equal = no-op; newer compatible = kept
      and reported; newer/incompatible protocol = blocked, app-update message; no
      handshake = install/overwrite when OBS closed or "requires OBS restart" flow when
      OBS runs; atomic copy/backup/rollback; explicit uninstall leaves OBS
      config/scenes intact; UAC helper mode (`--plugin-helper`) with validated args/roots
      and app payload source; `plugin_auto_install` opt-out; Settings -> OBS install
      controls/states + snapshots; unit tests (discovery/version matrix/staging/rollback/
      legacy cleanup/uninstall/guards/helper validation) and real-machine E2E on
      default + simulated portable OBS.
- [ ] `SetupSource` route-aware: plugin kind detected, existing plugin input reused or
      created as `"<cable source name> (Direct)"`, enabled in every scene, monitor NONE
      best effort, missing-plugin error actionable, cable source never auto-deleted.
- [ ] Route switch while playing restarts at same offset preserving pause/playlist
      state; no double output and no silent fallback; OBS/app restart reconnect within
      ~2 s; underrun = silence only.
- [ ] E2E on OBS 33.0.3: recorded audio has tone/music with plugin route and no cable or
      default-device signal; scene switch/pause/crossfade/seek/YouTube behave like
      cable.
- [ ] Latency measured (typical <= ~100 ms, p95 <= 150 ms target) and recorded; app
      hidden/window/streaming budget + CPU within §1.1 (measured); plugin incremental
      OBS memory/CPU recorded.
- [ ] Docs updated at landing: `SPEC.md` (§1, §2, §3, §4, §7, §8, §10),
      `docs/AUDIO_ROUTING.md`, `README.md`, `AGENTS.md`, `plugin/README.md`,
      `THIRD_PARTY_NOTICES.md`/About, `docs/BACKLOG.md` status; no DLL/config/credentials
      committed; fmt/clippy/tests/plugin CI/UI smoke green.
