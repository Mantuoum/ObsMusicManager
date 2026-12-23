#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(code) = obs_music_manager::plugin::install::helper_dispatch() {
        std::process::exit(code);
    }
    let handle = obs_music_manager::core::spawn_core();
    obs_music_manager::ui::run(handle);
}
