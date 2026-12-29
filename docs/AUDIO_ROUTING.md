# Sending audio to OBS — options and recommendation

The question: how does audio decoded by our app reach **one OBS source** so that OBS
mixes it (stream, recording, monitor) like any other source, while staying inaudible to
the rest of Windows (including Discord's screen-share audio) until OBS monitoring is
turned on?

> **Current state (2026-12-29):** the **OBS plugin (direct) route is the default** on
> fresh installs (`settings.audio_route = "obs_plugin"`). Pre-v7 settings files without
> `audio_route` migrate to VB-Cable (`cable`); explicit v7+ values stay; unknown/missing
> falls back to `obs_plugin`. The main mixer starts on the saved route via
> `audio::spawn_with_link(link, initial_route)`. VB-Cable remains a fully supported
> optional route (Settings → OBS → Audio route; disabled output picker on the plugin
> route with a VB-Cable-only note). Preview and tone/example mixers stay on the Cable
> path, and `Snapshot::demo()` is pinned to Cable. Schema is **v9** (v8's
> `obs_source_audio_tracks` field was removed in v9; older v8 files still load and the
> unknown field is dropped on the next save). The app never calls
> `SetInputAudioTracks`/`GetInputAudioTracks`; the source keeps OBS's default audio
> tracks — there are no audio-track controls, settings, or two-way track sync.
>
> Automatic OBS source management (`auto_manage_obs_source`, default on) governs
> placement/cleanup in non-excluded scenes whose playlist has songs: it adds the active
> route's resolved source an enabled top-level scene item where missing (creating it only
> in a target scene; plugin route requires the plugin loaded), never re-enables a disabled
> item or duplicates, and **keeps an existing placed source** when a playlist later
> becomes empty (it does not remove the active source from non-excluded scenes). Source
> resolution is unified on the plugin route across setup, remove, auto-sync and
> watch/presence: the exact derived plugin-kind input `"<base> (Direct)"` wins when present
> (a wrong-kind input with that exact name is still a collision/failure); otherwise the
> alphabetically first existing `obs_music_manager_source` plugin-kind input is reused (so
> legacy/custom names like `Obs Music Manager (Direct)` work consistently). Cable stays
> exact-name only. Remove messages name the actual resolved input; pending exact
> `CleanupSource { route, name }` entries keep no plugin fallback and never touch the
> resolved active source. After an `ok` manual `RemoveSource` the worker drains queued
> commands into deferred and skips/drops queued `SyncAutoSources` (one `AutoSourcesSynced
> { ok: true, changed: false, skipped... }` each), and the engine's `RemoveObsSource`
> command calls `invalidate_sync_requests()` immediately, so a manual removal is never
> re-added by older/in-flight auto-sync; `WatchSource` caches the resolved input name and
> forces a fresh presence scan if it changes. It also
> cleans up pending exact cleanup sources from route changes/source renames (run even
> with empty targets without creating inputs; cleanup and excluded-scene cleanup failures
> set `cleanup_failed: true`, keep pending cleanup entries, clear the signature, dedupe repeated warn logs
> and arm a ~3 s automatic retry (`AUTO_SYNC_CLEANUP_RETRY`, cleared on success/route/name
> change/disconnect/suppression/invalidation); inputs never deleted; generation guards
> ignore stale results; stale old items in scenes excluded at cleanup time or appearing
> later are not retroactively cleaned once confirmed). On the plugin route sync waits for
> the first `PluginKindObserved` or a Connected handshake (whichever first; plugin-kind
> component pinned out of the signature while Connected) so initial connect sends one sync,
> and a successful sync optimistically marks all sent `target_scenes` present (auto-start
> still uses only genuinely `added_scenes`; poll-reported missing scenes still resend).
> Excluded scenes are hidden from the Scenes panel, Scene Playlist selection
> and Library "Add to…" menu (placeholder `No visible scene playlists` when playlists
> exist but all are excluded, else `No playlists yet`), play silence when OBS switches to
> them (engine saves the old position, fades/stops the old voice with scene-transition
> semantics, clears playback bindings and active runtime, keeps `live_scene` internally;
> while the live scene is excluded `live_playlist_id()` is `None`, so transport commands/
> media keys/tray/shortcuts cannot activate or retain its playlist and `Stop` leaves
> `playback.scene` unset; un-excluding the live scene reactivates it per `on_enter`), and
> the app's active resolved source is removed from
> them via `SyncAutoSources.excluded_scenes` (filtered to current OBS scenes in OBS order;
> stale saved names never sent) without creating/deleting inputs; excluded-scene cleanup
> failures also flag `cleanup_failed` and retry automatically; while auto management is
> off and exclusions exist the engine sends a cleanup-only sync so exclusion still removes
> the source without placement. Auto-start runs when the source was added to the live
> scene while playback was Stopped (not Paused), never after a manual Stop or in an
> excluded scene. Manual **Remove source from all scenes** removes the current route's
> resolved source's top-level items from all scenes (plugin exact derived name else first
> plugin-kind input; cable exact name; message names the resolved input; confirm dialog;
> no-op Info, failure Warning) and pauses automatic placement (`auto_source_suppressed`)
> until **Set up OBS source**/successful setup, a route change, toggling auto management,
> or reconnect;
> auto-sync failures show in the card/wizard (`auto_source_error`) with one deduped
> Warning notice per distinct message. While OBS is connected the worker polls input
> presence every 1.5 s and scans scene-item presence on the first poll/changed/every 4th
> poll (~6 s) with a 2 s overall poll budget; the watch survives reconnect and is re-sent
> on Connected (no polling while disconnected). Top-level scene items only — items inside
> OBS groups are not seen or changed. Periodic plugin health detection is **detect-and-guide
> only**: the installer worker's idle health poll (every 2 s; cheap OBS-process check while
> closed, target-DLL view rebuild while OBS is open, view emitted only when changed) and
> the OBS worker's `GetInputKindList` probe (right after connect + every 2 s while
> connected → `PluginKindObserved` → runtime `ObsState.plugin_kind_available`) never
> install/update/uninstall/restart/elevate/log/notice or write anything; install/update/
> uninstall/restart + UAC remain manual-only. The health tick keeps doing read-only checks
> while a pending action is blocked on `NeedsElevation`, and `rescan()` updates
> `obs_running_last` so an engine-triggered Scan does not add a discovery pass; repeated
> identical OBS `Disconnected` retries refresh installer context/Scan only on a real
> transition (`was_connected || reason_changed`). Settings → OBS combines files/OBS-loaded/
> source-communication health chips and completes the plugin setup step from either a
> healthy current handshake with ready files or OBS reporting the loaded plugin kind with
> ready files (`Loaded in OBS — waiting for a source`). A healthy current handshake with no
> pending action overrides lagging installer discovery (`Missing`/`NoHandshake`/`Outdated`):
> plugin step done, Done tile `Connected` (Ok), Continue unblocked, while the Files chip
> stays `Files: installed`; unhealthy/outdated/incompatible/error/working/pending states
> are unchanged. The `NoHandshake` button label is `Reinstall plugin` (non-primary when not
> actionable) and incompatible guidance is `Update the app, or uninstall and reinstall the
> plugin`. The Automatic source management
> switch card and Scene exclusions card are separate (`obs-auto-source-card`,
> `obs-scene-exclusions-card`, collapsed by default behind `obs-scene-exclusions-toggle`
> header toggle showing title + summary count; expanded rows have Include switches — checked/on
> by default = scene included, off = excluded; persisted `source_excluded_scenes` still
> stores excluded names, empty = none excluded; existing hidden/silent/source-removal
> behavior unchanged). The exclusions summary counts stale saved exclusions
> separately (e.g. `1 of 4 scenes excluded · 1 not in OBS`; stale-only `1 saved exclusion
> not in OBS`), and Help places exclusions in the collapsible `Scene exclusions` card under
> Manage & details with the Include-switch semantics. OBS UI is lean: wizard Step 3 and
> Plugin details keep secondary content (health chips, bundled meta, non-error link detail,
> target folders, OBS installations, folder picker, Uninstall) behind a collapsed-by-default
> `Show details`/`Hide details` toggle (`obs-plugin-details-toggle`), while primary status,
> error/warning detail and primary action stay visible; the Done summary card is only badge
> + title `You're all set up` (`obs-done-title`) + `Edit setup`. Help (`F1`) is truthful that source management auto-changes
> OBS placement/cleanup when enabled, excluded scenes are hidden/silent with the source
> removed, and the plugin is never auto-installed. Stats-only plugin-link updates,
> duplicate installer views and no-op observations skip snapshot republish/repaint. Older
> phases below are kept as historical record.

## What we know about the pieces

- **obs-websocket 5.x** (built into OBS 28+; this PC has OBS 33.0.3) can switch scenes,
  create/configure inputs, and fire `CurrentProgramSceneChanged` events. It has **no
  API that carries audio**. Audio has to travel outside the WebSocket.
- **OBS only mixes sources that are present in the active program scene.** A capture
  source that exists in the scene collection but not in the current scene is silent.
  So whatever source we use must be added to every scene (the app can automate this
  over WebSocket with `CreateSceneItem`).
- **Discord screen-share audio captures the Windows default playback device.**
  Anything rendered to the default endpoint can be picked up by other apps. Playing
  to some other endpoint (or not to an audio endpoint at all) is the only isolation
  that works without depending on how each app captures audio.
- **"I only hear it when I enable the monitor source in OBS"** is exactly OBS audio
  monitoring: the source's monitor type is Off by default, so it is heard nowhere but
  the stream/recording. Switching it to *Monitor and Output* in Advanced Audio
  Properties is the one switch that lets the user hear it.
- **OBS audio input kinds available today:** Audio Input Capture (WASAPI capture
  endpoint, e.g. a virtual cable's output), Audio Output Capture (loopback of a render
  endpoint), Application Audio Capture (BETA, WASAPI process loopback), Media Source
  (file/URL/playlist), Browser Source (CEF, can be "controlled by OBS" as an audio
  source).

## The options

| # | Path | How it works | Added latency | Extra install | Isolation from other apps | Works for YouTube | Verdict |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **A** | **Virtual cable** (VB-Cable) | App renders WASAPI to `CABLE Input`; OBS has one **Audio Input Capture** source on `CABLE Output` | ~30–100 ms | VB-Cable driver (**already installed on this PC**) | Clean: default output stays untouched | Yes — the app streams and decodes everything | **MVP recommendation** |
| **B** | **Custom OBS source plugin** over localhost | App decodes/mixes to 48 kHz stereo PCM and pushes it over a named pipe/TCP; a small OBS plugin exposes it as an `obs_source_info` audio source | ~15–40 ms | Plugin DLL installed into OBS (admin once; tied to OBS ABI) | Perfect: audio never touches an audio endpoint | Yes | Phase 2 upgrade, cable-free |
| C | Application Audio Capture (BETA) on our process | OBS captures our process tree's audio via process loopback | ~50–150 ms | None | Not by itself: our app still has to render somewhere; if that is the default device, the user and Discord hear it. Needs a second output device, at which point A is simpler | Yes | Reject as the primary path |
| D | OBS Browser Source with "Control audio via OBS" | App serves a tiny local web player; OBS's Chromium plays the audio; app drives it via a local socket | ~100–300 ms | None | Good (audio lives inside OBS) | Fragile (embed restrictions, ads, no login) | Reject: CEF costs 100s of MB inside OBS, known Chromium audio bugs, split playback logic |
| E | OBS Media Source driven by WebSocket | OBS plays the local file itself; app only swaps `local_file` and restarts the source | 0.2–1 s gap per track | None | Good | No (OBS's ffmpeg cannot run yt-dlp) | Reject: gaps, no gapless shuffle, no YouTube |
| F | OBS Media Source reading a continuous HTTP stream from the app | App decodes any source (file or YouTube), re-encodes it to one infinite stream (MP3/Opus), serves `http://127.0.0.1:PORT`; OBS Media Source plays the URL | ~0.5–2 s (media buffering) | None | Good | Yes, after re-encode | Possible no-install fallback; extra encoder, buffering and reconnection edge cases |
| G | NDI / VLC / third-party bridge | Extra runtime and plugin | varies | Large | Good | varies | Reject: heavy |

### Why A is the recommendation

- **Zero new dependencies.** VB-Audio Virtual Cable is already installed on this
  machine (`VB-Audio Virtual Cable` is in the device list).
- **The app stays tiny.** WASAPI shared-mode output to one chosen device is the same
  low-level code SoundDeck already runs (we can adapt its MIT-licensed `audio/wasapi.rs`
  and `audio/engine.rs`, simplified to a single output and a single streamed voice).
- **All playback logic stays in our app**, which is what shuffle/no-repeat, ordered
  mode, pause, scene handoff and YouTube streaming need.
- **OBS sees exactly one source** — e.g. `Scene Music` (Audio Input Capture →
  `CABLE Output`). It gets its own fader, filter, monitor switch and track in OBS like
  any other source. The app can create it and add it to every scene over WebSocket
  ("Set up OBS" button), and force Monitor Off with `SetInputAudioMonitorType`.
- **Nothing else hears it.** Other apps capture the default device; our audio only ever
  goes to the cable's render endpoint. Discord screen shares stay clean.
- Caveat: the cable is a driver install. For machines without it, the app says so
  plainly and points at the download; that is also the argument for B later.

### Phase 2: native OBS source (option B)

Once the app works, a ~200-line OBS plugin (audio-only source, receives PCM over a
localhost pipe) removes the cable entirely. It slots behind the same trait as the
WASAPI sink (`AudioSink`), so the player, playlists and UI do not change. Not in the
MVP because it adds a C/C++ component, an install step and an OBS-version coupling.

**Phase 0 proof delivered 2026-12-22 (F-01).** The separate GPL-2.0-or-later C++17 plugin
lives in `plugin/` (`plugin/README.md`; source id `obs_music_manager_source`, display
**Obs Music Manager (Direct)**). It connects as a named-pipe client to
`\\.\pipe\obs-music-manager-audio-v1` (protocol v1) and outputs 48 kHz stereo f32 planar
audio to OBS via `obs_source_output_audio`; `plugin-tone.exe` is a throwaway test client
that streams a 440 Hz tone. Verified end-to-end on a portable OBS 33.0.3 copy: plugin loaded,
source appeared in the Audio Mixer, handshake reported `plugin 0.1.0, protocol 1, OBS
33.0.3`, and a 6 s OBS recording captured the tone (mean −15.1 dB / max −11.4 dB) with no
WASAPI render endpoint or VB-Cable path; plugin-internal handshake→first-output latency was
26 ms. The Phase 0 proof was hardened with pure C++17 `protocol.h`/`ring.h`/`playout.h`
helpers, 1175-check host tests (`plugin-tests.exe`) and a 4-scenario host pipe integration
test (`plugin-pipe-tests.exe`, mock plugin on a private `OMM_PIPE_NAME` pipe, no OBS) — CTest
runs 2 tests (`plugin_tests`, `plugin_pipe_tests`), a resynchronizable high-resolution playout
clock, safe pipe cancellation/teardown, an app-first handshake (the app/server creates the
pipe and sends app `HELLO` first; the plugin client rejects a non-`HELLO` first frame,
validates app `HELLO`, then sends plugin `HELLO` + `CREDIT(8)` + periodic `STATUS` and
answers `PING` with `PONG`), and `plugin-tone.exe` requiring at least one matching `PONG`
(750 ms wait) with non-zero exit on missing/wrong PONG, plugin `ERROR` or credit/timeout/
write/reader failure. A CI `plugin` job builds the full DLL against OBS 33.0.3 headers with
a stub `obs.lib` and runs CTest's 2 tests.

**Phases 1–4 landed 2026-12-23 (F-01; historical — VB-Cable was the default then, fresh
installs now default to the OBS plugin since 2026-12-26 / schema v8, see Current state):**
the app routes playback either through
VB-Cable (optional) or directly through the OBS plugin (**OBS plugin (direct)** route in
Settings → OBS; the default now). The app owns an always-on named-pipe server
(`src/plugin/`), `PluginSink`/`CableSink` behind the `AudioSink` route, plugin OBS source
setup (`"<source name> (Direct)"`, kind `obs_music_manager_source`, enabled in every scene,
monitoring NONE), and a manual installer worker (`omm-plugin-install`) with a UAC helper
(`--plugin-helper ... [config-dir]`) that installs/upgrades/uninstalls the bundled `plugin\` payload with
staging/backup/rollback and running-OBS/streaming guards. There is **no auto-install or
auto-upgrade from detection/startup/route change/handshake** and no `plugin_auto_install`
setting: discovery and new installs/upgrades start only from the Settings → OBS plugin
button (label follows state: **Install plugin** / **Update plugin** / **Reinstall
plugin**; plus explicit **Choose OBS folder…**, **Uninstall plugin**, or a **Restart OBS
now** click for a staged update). Staged/deferred actions are
recorded in `<config>/plugin-pending.json` (pending Uninstall clears staging); an
already-staged pending action may complete at startup/after OBS exits only when that
marker matches and no elevation is needed (never auto-UAC). Version
truth is the plugin's spoken `HELLO` version (0.1.0, protocol 1; no hash/manifest checks);
**no silent fallback** to cable/speakers and OBS is never force-killed. Regular OBS 33+
targets `C:\ProgramData\obs-studio\plugins\obs-music-manager\`, portable OBS targets
`<OBS folder>\plugins\obs-music-manager\`; settings schema was v7 then (`audio_route`,
`obs_install_path`; now v9 as above). Release packaging ships the plugin payload in `plugin\` beside the
exe plus a standalone `obs-music-manager-plugin-<version>.zip` (see
`.github/workflows/release.yml`, `scripts/package-release.ps1`, `plugin/README.md`).

### What to verify first (M0 spike)

1. A test tone from a throwaway Rust binary rendered to `CABLE Input` shows up in OBS,
   in a source created through WebSocket on `CABLE Output`, present in every scene.
2. With Monitor Off, the tone is only in the OBS meter and stream/recording, not in
   speakers and not in a Discord screen share. With Monitor and Output, it is audible.
3. Switching scenes while the tone plays does not interrupt it (source is in every
   scene); removing it from the active scene does.
4. `CurrentProgramSceneChanged` arrives reliably on scene switches, including scene
   collection switches.

## Decision (2026-12-21) and outcome (2026-12-23)

**Cable now, native plugin later — historical decision (2026-12-21), superseded
2026-12-26.** The MVP used **A** (VB-Cable → OBS Audio Input Capture), with the sink
behind an `AudioSink` trait. Once the MVP was done, **B** (the native OBS audio source
plugin, backlog item F-01) replaced the cable with no changes to playlists, player or UI.
F-01 Phase 0 proof completed 2026-12-22 (`plugin/`); Phases 1–4 (**app `PluginSink` +
named-pipe server, OBS source setup/route UI, manual installer + UAC helper,
packaging/hardening**) landed 2026-12-23. Since 2026-12-26 the **OBS plugin (direct) route
is the default** on fresh installs while **VB-Cable stays available as an optional
route**; pre-v7 settings migrate to VB-Cable and explicit v7+ choices are preserved. The
plugin route is installed/upgraded only by the manual plugin button (state-dependent
label **Install plugin** / **Update plugin** / **Reinstall plugin**) and never silently
falls back; automatic source management + scene exclusions, periodic detect-and-guide
plugin health checks, the split automatic-management/exclusions cards and the bugfix/
speedup pass (suppression after manual Remove, deduped errors, pending cleanup, leaner
polling, no stats-only repaints; OBS audio tracks 1–6 and two-way track sync were later
removed in schema v9) are summarized in Current state at the top.
