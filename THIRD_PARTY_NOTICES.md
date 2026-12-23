# Third-party notices

Obs Music Manager depends on the open-source components listed below. Generated from
`Cargo.lock` (`cargo metadata --format-version 1 --locked`) on 2026-12-22
(222 third-party Rust packages: 161 crates.io packages and 61 `rune` git
packages; the local `obs-music-manager` crate itself is excluded). When you update
dependencies, regenerate this file. F-01 (OBS plugin) added no Rust dependencies and left
`Cargo.lock` unchanged (only Windows crate features were enabled in `Cargo.toml`), so the
table and count remain current as of 2026-12-23.

## Rust dependencies (compiled into the application)

| License | Packages |
| --- | --- |
| MIT OR Apache-2.0 | base64 0.22.1, base64 0.23.1, bitflags 2.13.2, block-buffer 0.10.4, block-buffer 0.12.3, bumpalo 3.20.4, cc 1.15.0, cfg-if 1.0.5, chacha20 0.10.2, cmake 0.1.58, cpufeatures 0.2.17, cpufeatures 0.3.2, crc32fast 1.5.6, crossbeam-channel 0.5.17, crossbeam-utils 0.8.23, crypto-common 0.1.7, crypto-common 0.2.2, digest 0.10.7, digest 0.11.3, fdeflate 0.3.7, find-msvc-tools 0.1.18, flate2 1.1.11, futures-core 0.3.34, futures-task 0.3.34, futures-util 0.3.34, getrandom 0.2.17, getrandom 0.4.4, gif 0.14.2, http 1.6.0, httparse 1.10.1, hybrid-array 0.4.16, image 0.25.10, image-webp 0.2.5, itoa 1.0.19, jobserver 0.1.36, js-sys 0.3.107, lazy_static 1.5.1, libc 0.2.192, lofty 0.26.0, lofty_attr 0.14.0, log 0.4.35, num-complex 0.4.6, num-integer 0.1.47, num-traits 0.2.19, ogg_pager 0.8.0, once_cell 1.21.4, paste 1.0.15, percent-encoding 2.3.2, pkg-config 0.3.34, png 0.18.1, primal-check 0.3.4, proc-macro2 1.0.107, quote 1.0.47, rand 0.10.5, rand_core 0.10.1, regex-lite 0.1.9, rustfft 6.4.1, rustls-pki-types 1.16.0, rustversion 1.0.23, serde 1.0.230, serde_core 1.0.230, serde_derive 1.0.230, serde_json 1.0.157, sha1 0.11.0, sha2 0.10.9, shlex 2.0.1, smallvec 1.16.7, strength_reduce 0.2.4, syn 2.0.119, syn 3.0.10, thiserror 2.0.21, thiserror-impl 2.0.21, transpose 0.2.3, tungstenite 0.30.0, typenum 1.20.1, ureq 3.6.0, ureq-proto 0.7.2, utf8-zero 0.8.1, wasm-bindgen 0.2.130, wasm-bindgen-macro 0.2.130, wasm-bindgen-macro-support 0.2.130, wasm-bindgen-shared 0.2.130, web-sys 0.3.107, weezl 0.1.12, windows 0.62.2, windows-collections 0.3.2, windows-core 0.62.2, windows-future 0.3.2, windows-implement 0.60.2, windows-interface 0.59.3, windows-link 0.2.1, windows-numerics 0.3.1, windows-result 0.4.1, windows-strings 0.5.1, windows-sys 0.52.0, windows-targets 0.52.6, windows-threading 0.2.1, windows_aarch64_gnullvm 0.52.6, windows_aarch64_msvc 0.52.6, windows_i686_gnu 0.52.6, windows_i686_gnullvm 0.52.6, windows_i686_msvc 0.52.6, windows_x86_64_gnu 0.52.6, windows_x86_64_gnullvm 0.52.6, windows_x86_64_msvc 0.52.6 |
| MIT | bytes 1.12.2, color_quant 1.1.0, data-encoding 2.11.1, extended 0.1.0, generic-array 0.14.7, procwatch 0.1.0, rune 0.0.1, rune-a11y 0.0.1, rune-alloc 0.1.0, rune-codecs 0.1.0, rune-core 0.0.1, rune-cpu-boot 0.0.1, rune-dbus 0.0.1, rune-deflate 0.1.0, rune-devtools 0.0.1, rune-edit 0.0.1, rune-el 0.0.1, rune-font 0.1.0, rune-gpu 0.0.1, rune-headless 0.0.1, rune-host 0.0.1, rune-hunspell 0.1.0, rune-image 0.0.1, rune-jpeg 0.1.0, rune-json 0.1.0, rune-justify 0.1.0, rune-kit 0.0.1, rune-kit-core 0.0.1, rune-layout 0.0.1, rune-media-av 0.0.1, rune-media-surface 0.0.1, rune-motion 0.1.0, rune-objc 0.1.0, rune-paint 0.0.1, rune-present 0.0.1, rune-preview 0.0.1, rune-render-core 0.0.1, rune-render-fx 0.0.1, rune-runtime 0.0.1, rune-runtime-a11y 0.0.1, rune-runtime-paint 0.0.1, rune-shape 0.0.1, rune-shell 0.0.1, rune-spell 0.0.1, rune-staging 0.0.1, rune-text 0.0.1, rune-text-raster 0.0.1, rune-text-types 0.0.1, rune-time 0.1.0, rune-transfer 0.0.1, rune-unicode 0.1.0, rune-unix 0.1.0, rune-vector 0.0.1, rune-vk-ffi 0.0.1, rune-wayland 0.0.1, rune-webp 0.1.0, rune-wgsl 0.0.1, rune-wgsl-gpu 0.0.1, rune-win-com 0.0.1, rune-win32 0.1.0, rune-window 0.0.1, rune-x11 0.0.1, rune-xkb 0.1.0, simd-adler32 0.3.10, slab 0.4.12, winres 0.1.12, zmij 1.0.23 |
| MPL-2.0 | symphonia 0.6.1, symphonia-bundle-flac 0.6.1, symphonia-bundle-mp3 0.6.1, symphonia-codec-aac 0.6.1, symphonia-codec-adpcm 0.6.1, symphonia-codec-alac 0.6.1, symphonia-codec-pcm 0.6.1, symphonia-codec-vorbis 0.6.1, symphonia-common 0.6.1, symphonia-core 0.6.1, symphonia-format-isomp4 0.6.1, symphonia-format-mkv 0.6.1, symphonia-format-ogg 0.6.1, symphonia-format-riff 0.6.1, symphonia-metadata 0.6.1 |
| Apache-2.0 OR MIT | autocfg 1.5.2, const-oid 0.10.3, pin-project-lite 0.2.19, zeroize 1.9.2 |
| MIT OR Apache-2.0 OR Zlib | raw-window-handle 0.6.2, zune-core 0.5.5, zune-jpeg 0.5.17 |
| MIT/Apache-2.0 | quick-error 2.0.1, toml 0.5.11, version_check 0.9.5 |
| Unlicense OR MIT | byteorder 1.5.1, byteorder-lite 0.1.0, memchr 2.8.4 |
| BSD-3-Clause OR Apache-2.0 | moxcms 0.8.2, pxfm 0.2.2 |
| ISC | rustls-webpki 0.103.17, untrusted 0.9.0 |
| MIT OR Zlib OR Apache-2.0 | miniz_oxide 0.8.9, miniz_oxide 0.9.1 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | unicode-ident 1.0.27 |
| 0BSD OR MIT OR Apache-2.0 | adler2 2.0.1 |
| Apache-2.0 AND ISC | ring 0.17.14 |
| Apache-2.0 OR ISC OR MIT | rustls 0.23.49 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | wasi 0.11.1+wasi-snapshot-preview1 |
| BSD-3-Clause | subtle 2.6.1 |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | dunce 1.0.5 |
| CDLA-Permissive-2.0 | webpki-roots 1.0.12 |
| ISC AND (Apache-2.0 OR ISC) | aws-lc-rs 1.20.0 |
| ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | aws-lc-sys 0.48.0 |
| MIT AND Apache-2.0 | rune-highlights 0.0.1 |
| MIT AND BSD-3-Clause | rune-svg 0.0.1 |
| MIT AND OFL-1.1 | rune-text-fonts 0.0.1 |
| MIT OR Apache-2.0 OR LGPL-2.1-or-later | r-efi 7.2.0 |
| Zlib | zlib-rs 0.6.10 |
| Zlib OR Apache-2.0 OR MIT | bytemuck 1.25.2 |

Every package above is fetched from crates.io or from its upstream git repository and retains its own
license; full license texts are available in each package's repository. The UI framework Rune and its
`rune-kit` components come from https://github.com/anomalyco/rune (MIT). The table covers every
package in `Cargo.lock`; `winres` and `toml` are build-time only (see the next section).

## Build-time tools (not compiled into the application)

Used only during a Windows build. `build.rs` calls `winres` to embed `assets/app.ico` and
version metadata (ProductName, FileDescription, ProductVersion) into the executable; these tools
are not linked into or shipped with the app.

| Tool | Purpose | License |
| --- | --- | --- |
| [winres](https://github.com/mxre/winres) 0.1.12 | Compiles the Windows resource script in `build.rs` | MIT |
| [toml](https://github.com/toml-rs/toml) 0.5.11 | Parsed by winres for its configuration | MIT OR Apache-2.0 |

The icon generator `assets/make_icon.py` uses Python and Pillow (MIT-CMU) and is a developer
tool only: it is not needed to build or run the app, and the icon uses no third-party fonts or
images.

## Code attribution

- **SoundDeck** (https://github.com/Mantuoum/SoundDeck, MIT) — portions of the WASAPI/decoding/streaming structure were adapted from SoundDeck for this app.

## Separate OBS plugin component (not linked into the application)

- **Obs Music Manager OBS plugin** (`plugin/` directory) — a separate C++17 OBS Studio 33+
  audio source plugin (`plugin/src/plugin.cpp` with pure `protocol.h`/`ring.h`/`playout.h`
  helpers) and its flow-controlled test client (`plugin/tools/tone_client.cpp` →
  `plugin-tone.exe`), plus host tests (`plugin/tests/`). Licensed **GPL-2.0-or-later** with
  its own `plugin/LICENSE`; it is built against OBS Studio's libobs headers and is **not
  linked into** the MIT-licensed `obs-music-manager.exe`. The app sends playback to it over
  the local named pipe `\\.\pipe\obs-music-manager-audio-v1` (protocol 1; spoken HELLO
  version 0.1.0 is the version source of truth) when the user explicitly selects the **OBS
  plugin (direct)** audio route.
- **Shipping:** the plugin is a separate payload, not part of the Rust dependency table
  above. The app release zip (`obs-music-manager-<version>-windows-x64.zip`) includes the
  payload folder `plugin\` beside the MIT app exe containing `obs-music-manager.dll`,
  `LICENSE` and `README.txt` (mirrored from `plugin/README.md`); a standalone
  `obs-music-manager-plugin-<version>.zip` with `obs-music-manager\obs-music-manager.dll`,
  `obs-music-manager\LICENSE` and `obs-music-manager\README.txt` is published alongside it
  for manual installs. The source lives in this repository under `plugin/` (GPL-2.0-or-later);
  built DLLs are release artifacts and are never committed. VB-Cable remains the default
  audio route; installing/upgrading is triggered only by Settings → OBS actions (Install /
  Upgrade plugin for OBS, Choose OBS folder…, confirmed Uninstall plugin, Restart OBS now)
  — nothing changes from OBS detection, startup, route switch or an old handshake, and an
  already-staged pending action may complete at startup/OBS exit only without elevation
  (never an automatic UAC prompt).

## External tools (NOT bundled; installed separately by the user)

| Tool | Purpose | License |
| --- | --- | --- |
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | Resolves YouTube metadata and audio streams (can be installed from Settings; not bundled) | Unlicense (public domain) |
| [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) | Virtual audio device routing playback into OBS | Donationware (free to use; see VB-Audio terms) |
| [OBS Studio](https://obsproject.com/) | Scene control via obs-websocket; records/streams the audio | GPL-2.0 |
| [FFmpeg](https://ffmpeg.org/) | Used only by the test suite to generate audio fixtures | LGPL/GPL (not redistributed) |

YouTube is a trademark of Google LLC. This project is not affiliated with or endorsed by YouTube, OBS, or VB-Audio.
