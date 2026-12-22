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
  ring and outputs 48 kHz stereo f32 **planar** audio to OBS at a 100 Hz monotonic grid
  via `obs_source_output_audio`. Prefill is 2 packets (20 ms); underrun outputs silence.
- Reconnects every 500 ms / 1 s when the app/pipe is absent.
- Shows version, connection, buffer, underrun/overflow status in source Properties.
- Uses overlapped Windows named-pipe I/O so reading and writing can run concurrently.

`plugin-tone.exe` is a throwaway Phase 0 test client: it opens the named-pipe server,
performs the app side of the handshake and streams a 440 Hz stereo tone at 100 packets/s
for the requested number of seconds (default 15).

## Build

Prerequisites: OBS Studio 33+ installed (default `C:\Program Files\obs-studio`),
Visual Studio 2022 with the C++ desktop workload, CMake (bundled with VS), Git, Python.

```powershell
powershell -ExecutionPolicy Bypass -File plugin\build.ps1
```

`build.ps1` sparse-clones the OBS 33.0.3 `libobs` headers, generates `obs.lib` from the
installed `obs.dll`, and builds with CMake into a temporary folder (default
`%TEMP%\omm-plugin-build`). Override with:

```powershell
plugin\build.ps1 -ObsDir "C:\Program Files\obs-studio" -BuildDir "C:\temp\omm-plugin-build"
```

Outputs:

- `layout\obs-music-manager\obs-music-manager.dll` — OBS 33 plugin payload
- `bin\Release\obs-music-manager.dll` — the same plugin DLL
- `bin\Release\plugin-tone.exe` — Phase 0 test tone client

Manual CMake build after preparing `OBS_INCLUDE_DIR` (OBS 33 `libobs` headers including
`obs.h`/`obs-module.h`) and `OBS_IMPORT_LIB` (import library generated from `obs.dll`):

```powershell
cmake -S plugin -B $env:TEMP\omm-plugin-build -G "Visual Studio 17 2022" -A x64 `
  -DOBS_INCLUDE_DIR=C:\path\to\obs-studio\libobs `
  -DOBS_IMPORT_LIB=C:\path\to\obs.lib
cmake --build $env:TEMP\omm-plugin-build --config Release
```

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
   It waits for the OBS plugin to connect, prints the plugin handshake version, and
   streams a 440 Hz tone for 10 seconds.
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
