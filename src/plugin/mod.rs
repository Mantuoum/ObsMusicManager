//! Direct OBS audio source plugin link (F-01): protocol helpers and the named-pipe server that
//! carries 48 kHz stereo f32 audio from the app to `obs-music-manager.dll`.
//!
//! The installer submodule (`pub mod install;`) is added separately.

pub mod install;
pub mod protocol;
mod server;
#[cfg(test)]
mod tests;

pub use protocol::{
    compare_semver, compare_spoken_version, Compatibility, HelloInfo, StatusInfo, AUDIO_SAMPLES,
    PIPE_NAME, PLUGIN_VERSION, PROTOCOL_VERSION, RING_PACKETS, SAMPLE_RATE,
};
pub use server::{
    spawn, spawn_configured, spawn_with_config, spawn_with_pipe, LinkHandle, PluginEvent,
    ServerConfig,
};
