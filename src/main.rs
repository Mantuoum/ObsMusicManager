#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let handle = obs_music_manager::core::spawn_core();
    obs_music_manager::ui::run(handle);
}
