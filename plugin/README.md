# Obs Music Manager OBS plugin (Phase 0)

An OBS Studio 33+ source plugin for **direct** audio from Obs Music Manager into OBS,
without VB-Audio Virtual Cable.

This is the Phase 0 proof of concept specified in `docs/BACKLOG.md` §5:

- Registers the audio-only input source **Obs Music Manager (Direct)**
  (id `obs_music_manager_source`).
- Connects as a named-pipe client to `\\.\pipe\obs-music-manager-audio-v1`.
- Speaks protocol v1: `HELLO` (including its own `plugin_version` `0.1.0` and
  `protocol 1`), `STATE`, `AUDIO`, `CREDIT`, `STATUS`, `PING`/`PONG`.
- Receives 48 kHz stereo f32 interleaved 480-frame packets (10 ms) into an 8-packet
  ring and outputs 48 kHz stereo f32 **planar** audio to OBS at a 100 Hz grid
  via `obs_source_output_audio`. Prefill is 2 packets (20 ms); underrun outputs silence.
- Playout timestamps come from a resynchronizable 100 Hz `next_tick` clock fed by a fresh
  monotonic reading after each wait: a stall over 20 ms resyncs the grid to real time so
  later timestamps do not lag permanently. The playout wait uses a high-resolution
  waitable timer (with a documented coarse-sleep fallback) instead of a busy-wait loop.
- Pipe handles are closed only after all threads release the connection: writer failures
  and teardown cancel pending overlapped I/O without closing a handle under a pending
  read, then stop signals + thread joins finish before the handle closes.
- Reconnects every 500 ms / 1 s when the app/pipe is absent.
- Shows version, connection, buffer, underrun/overflow status in source Properties.
- Uses overlapped Windows named-pipe I/O so reading and writing run concurrently.

`plugin-tone.exe` is a Phase 0 host-side test client (no OBS headers): it opens the
named-pipe server, performs the app side of the handshake (sends app `HELLO` first,
then requires the plugin `HELLO`), and streams a 440 Hz stereo tone at 100 packets/s
for the requested number of seconds (default 15, up to 300). A concurrent reader
drains and validates the plugin's `HELLO`/`CREDIT`/`STATUS`/`PONG`/`ERROR` frames;
`CREDIT` frames provide flow control so long runs do not fill the plugin's outbound
pipe buffer. It sends one `PING` and requires at least one `PONG` with the matching
nonce: a missing `PONG` or a nonce mismatch fails with a non-zero exit. It also
fails clearly on a missing or invalid `HELLO`, plugin `ERROR`, malformed frame,
flow-control timeout, or write failure, and prints credit/status/PONG counts at the
end. Shutdown cancels and drains the pending overlapped read, joins the reader,
then closes the pipe handle.

## Handshake order (required for Phase 1)

The app owns the pipe and the plugin connects to it, so the handshake is strictly
app-first:

1. The **app** creates the named-pipe server `\\.\pipe\obs-music-manager-audio-v1`
   (one connection) and **must send its app `HELLO` first**.
2. The **plugin** connects as the named-pipe client, waits for the first app frame
   and **rejects any first frame that is not `HELLO`** (logs `first app frame was
   not HELLO`, resets the ring and reconnects).
3. After receiving and validating the app `HELLO`, the plugin sends its own
   `HELLO`, the initial `CREDIT(8)` (the ring capacity) and periodic `STATUS`
   frames (~1 Hz), then `AUDIO`/`CREDIT` frames as playback proceeds.
4. The app sends `PING`; the plugin replies `PONG` with the same nonce. The host
   tone client requires at least one matching `PONG` before reporting success.

Do not make the app wait for the plugin `HELLO` before sending its own `HELLO`:
both sides would wait forever (the plugin does not send anything until it has
accepted the app `HELLO`).

## Layout / testable units

- `src/plugin.cpp` — OBS source, named-pipe receiver/writer threads, playout loop.
- `src/protocol.h` — pure C++17 protocol v1 framing, `HELLO`/`STATE`/`AUDIO`/`CREDIT`/
  `STATUS`/nonce codecs and validation (shared by plugin, tone client and tests).
- `src/ring.h` — pure jitter ring with overflow-drop-oldest, 2-packet prefill and
  underrun policy.
- `src/playout.h` — pure 100 Hz `PlayoutClock` with stall resync.
- `tests/plugin_tests.cpp` — host unit tests (`plugin-tests.exe`, run via CTest) covering
  frame roundtrip and bad magic/protocol/oversize rejection, `HELLO`/`STATE`/`AUDIO`
  validation (including non-finite sample sanitization), ring overflow/prefill/underrun,
  and playout timestamp cadence + stall resync.
- `tests/pipe_integration_tests.cpp` — Windows host integration test
  (`plugin-pipe-tests.exe`, run via CTest, needs no OBS): launches `plugin-tone.exe`
  on a private `OMM_PIPE_NAME` pipe and acts as the mock plugin client. Verifies the
  app-first `HELLO` handshake, plugin `HELLO`/`CREDIT`, `STATE`, `PING`/`PONG` and
  per-packet credit flow (valid run exits 0), and that a missing `PONG`, a wrong
  `PONG` nonce or a plugin `ERROR` makes `plugin-tone.exe` exit non-zero.
- `tools/tone_client.cpp` — `plugin-tone.exe`, the Phase 0 flow-controlled test client.

## Build

Prerequisites for the full plugin: OBS Studio 33+ installed (default
`C:\Program Files\obs-studio`), Visual Studio 2022 with the C++ desktop workload, CMake
(bundled with VS), Git, Python.

```powershell
powershell -ExecutionPolicy Bypass -File plugin\build.ps1
```

`build.ps1` sparse-clones the OBS 33.0.3 `libobs` headers, generates `obs.lib` from the
installed `obs.dll`, builds with CMake into a temporary folder (default
`%TEMP%\omm-plugin-build`) and runs the host tests with CTest. Override with:

```powershell
plugin\build.ps1 -ObsDir "C:\Program Files\obs-studio" -BuildDir "C:\temp\omm-plugin-build"
```

Host-only build (no OBS install/headers; builds `plugin-tests`, `plugin-pipe-tests` and
`plugin-tone` and runs CTest):

```powershell
plugin\build.ps1 -HostTestsOnly -BuildDir "C:\temp\omm-plugin-host"
```

CI compile/link check without OBS: `-StubObsImportLib` sparse-clones the OBS 33.0.3
headers and generates a stub `obs.lib` from the libobs symbols the plugin imports, then
builds the DLL, tone client and tests and runs CTest. Release builds should still use the
real installed `obs.dll` path.

Outputs:

- `layout\obs-music-manager\obs-music-manager.dll` — OBS 33 plugin payload
- `bin\Release\obs-music-manager.dll` — the same plugin DLL
- `bin\Release\plugin-tone.exe` — Phase 0 test tone client
- `bin\Release\plugin-tests.exe` — host protocol/ring/playout tests
- `bin\Release\plugin-pipe-tests.exe` — Windows named-pipe integration test for `plugin-tone`

Manual CMake build after preparing `OBS_INCLUDE_DIR` (OBS 33 `libobs` headers including
`obs.h`/`obs-module.h`) and `OBS_IMPORT_LIB` (import library generated from `obs.dll`):

```powershell
cmake -S plugin -B $env:TEMP\omm-plugin-build -G "Visual Studio 17 2022" -A x64 `
  -DOBS_INCLUDE_DIR=C:\path\to\obs-studio\libobs `
  -DOBS_IMPORT_LIB=C:\path\to\obs.lib
cmake --build $env:TEMP\omm-plugin-build --config Release
ctest --test-dir $env:TEMP\omm-plugin-build -C Release --output-on-failure
```

Pass `-DOMM_BUILD_OBS_PLUGIN=OFF` to build only `plugin-tone`, `plugin-tests` and
`plugin-pipe-tests` without OBS headers/import library. CI runs the host tests, the
pipe integration test and the full plugin compile/link check in a separate `plugin`
job in `.github/workflows/ci.yml`.

The pipe integration test sets `OMM_PIPE_NAME` for its child `plugin-tone.exe` so it
uses a private per-run pipe name and can run alongside a live OBS instance. Manual
`plugin-tone.exe` runs keep the default pipe
`\\.\pipe\obs-music-manager-audio-v1` unless `OMM_PIPE_NAME` is set.

## Install (Phase 0 manual; later phases make this app-managed)

- **Installed OBS (OBS 33+ layout):**
  copy `layout\obs-music-manager\` to
  `C:\ProgramData\obs-studio\plugins\obs-music-manager\`
  so that `obs-music-manager.dll` sits directly in that folder.
- **Portable OBS:**
  copy `layout\obs-music-manager\` to `<OBS portable folder>\plugins\obs-music-manager\`.

This PC was tested with a portable OBS 33.0.3 copy and the layout above.

## Test end-to-end

1. Restart OBS so it loads the plugin.
2. Add source **Obs Music Manager (Direct)** to a scene (the source is under
   *Audio* / *Deprecated* input list; plugin source names show in Add Source).
3. Run the test client:
   ```powershell
   plugin-tone.exe 10
   ```
   It waits for the OBS plugin to connect, sends the app `HELLO` first, requires
   the plugin handshake `HELLO`, prints version/status, and streams a 440 Hz tone
   for 10 seconds while draining plugin frames (reports credits/status/PONGs). It
   must receive a matching `PONG` for its `PING` or it exits non-zero. Long
   durations (`plugin-tone.exe 60` … `300`) are supported.
4. In OBS, record or use *Monitor and Output*; verify the source meter moves / the
   recording contains the 440 Hz tone.

Phase 0 verification on this PC (OBS 33.0.3 portable, 6 s OBS recording): plugin loaded
and registered the source; test client handshake reported `plugin 0.1.0, protocol 1,
OBS 33.0.3`; recording contained a 440 Hz tone (mean −15.1 dB / max −11.4 dB, peak
~0.27 full-scale). No WASAPI render endpoint or VB-Cable path is used by the plugin or
test client.

## Current Phase 0 limitations

- The app itself does not yet route its playback into the pipe; that is Phase 1
  (`AudioSink`/`ObsPluginSink`).
- No installer/upgrade/uninstaller yet; that is Phase 3 (see `docs/BACKLOG.md` §5).
- Windows x64 and OBS 33+ only.
- Source name/id and protocol are experimental until Phase 1 lands.

## License

GPL-2.0-or-later (same license family as OBS Studio/libobs). See `LICENSE`.
The rest of Obs Music Manager remains MIT.
