# Backlog & ext specs

Post-MVP features, the Streamer.bot integration spec, the playbook every new feature
follows, and the spec for F-24 (per-track + per-scene volume). The behaviour contract for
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
implemented yet — the schema is now **v4**, so F-24's data bump will be **v5**.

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

---

## 1. Feature backlog (post-MVP)

Sizes are rough: **S** ≤ a day, **M** a few days, **L** a week or more. Order is a
suggestion; each item becomes a milestone-style task list when picked up.

| ID | Feature | Value | Size | Notes / dependencies |
| --- | --- | --- | --- | --- |
| F-01 | **Native OBS audio source plugin** (agreed Phase 2, after MVP) | Drops the virtual cable; perfect isolation; lowest latency | L | `AudioSink` impl over localhost pipe; C/C++ `obs_source_info`; OBS 33 ABI; install step. Settled 2026-12-21: after the MVP |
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
| F-24 | **Per-track + per-scene volume** (layered on master volume) | Balance loudness per track and per scene without touching Windows or OBS faders | M | Expands F-09. Effective gain = master × scene × track (each 0..=1, default 1, clamped); spec in §4 below. Current schema v4 → bump v5 |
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
- Schema bump for both files whose shape changes (current schema is **v4**, so the bump
  will be **v5**); v4 files load with `volume = 1.0`. No new runtime state. `Snapshot`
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

- [ ] schema bump + v4 → v5 load test (missing fields default 1.0, out-of-range clamps)
- [ ] pure core tests for effective gain (master × scene × track, clamping, zero, finite)
- [ ] mixer test: per-voice gain applies on top of master, ramps without a click, never
      emits `TrackEnded`
- [ ] UI sliders in Library item, Scene Playlist item, Scene Playlist header + master;
      headless snapshots for List and Box views
- [ ] Settings/Help/README/SPEC updated; budgets measured and unchanged
