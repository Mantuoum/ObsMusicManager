//! Headless demo scenes (`--scene <name>`): freeze the UI on a synthetic `Snapshot` so every
//! screen, dialog, toast, theme and scaling state can be captured without a core or OBS.
//!
//! `demo*` scenes freeze on `Snapshot::demo()`; the shorter aliases (`settings`, `help`,
//! `url-input`, ...) act on the live snapshot (used by headless UI snapshots of live state).

use std::sync::Arc;

use rune::TextEdit;

use super::{
    apply_theme, fix_selected_scene, sync_covers, sync_drafts, AppState, Confirm, DeviceList,
    LibraryFilter, Screen, SettingsTab, ToastKind, ToastState,
};
use crate::api::{
    CoverImage, CustomTheme, ItemScale, ItemView, JobView, LogLine, PlayState, ShortcutAction,
    Snapshot, ThemePalette, TrackId, YtdlpInstallState, YtdlpInstallView,
};
use crate::audio::AudioDevice;

pub(super) type SceneFn = fn(&mut AppState);
pub(super) type SceneEntry = (&'static str, SceneFn);

const TOAST_ERROR_TEXT: &str = "Could not import local files: D:\\Music\\Very Long Folder Name That Keeps Going\\Artist Collection\\Album (Deluxe Edition) [2024 Remaster]\\Disc 2\\Bonus Tracks\\01 - A Track With A Very Long File Name That Should Wrap Inside The Toast Without Being Cut Off.flac (unsupported format or unreadable file; check that the path exists and the file is not open in another program)";
const TOAST_WARNING_TEXT: &str =
    "The saved global shortcut could not be registered because another app is using it.";

/// Headless fixture: freeze the UI on `Snapshot::demo()` (ignores the live core), with the
/// shared showcase gradient covers for every library track that has no cover yet.
fn load_demo(s: &mut AppState) {
    s.demo_frozen = true;
    let mut snap = Snapshot::demo();
    let missing: Vec<TrackId> = snap
        .library
        .tracks
        .iter()
        .map(|t| t.id)
        .filter(|id| !snap.covers.contains_key(id))
        .collect();
    for id in missing {
        snap.covers.insert(id, demo_cover(id));
    }
    s.last_snapshot = Arc::new(snap);
    s.applied_custom_themes = s.last_snapshot.custom_themes.clone();
    let theme = s.last_snapshot.settings.theme.clone();
    apply_theme(s, &theme);
    fix_selected_scene(s);
    sync_drafts(s);
    sync_covers(s);
}

fn scene_demo(s: &mut AppState) {
    load_demo(s);
}

/// Showcase gradient cover for demo track `id` (same eight images shared by the fallback
/// showcase covers), distinct per track id so headless snapshots prove real decoded pixels.
fn demo_cover(id: TrackId) -> Arc<CoverImage> {
    let index = (id as usize).wrapping_sub(1) % crate::covers::SHOWCASE_COUNT;
    Arc::new(crate::covers::showcase_cover(index, 96))
}

/// `demo` with Box views for both panels (covers come from `load_demo`).
fn scene_demo_box(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.library_view = ItemView::Box;
    snap.settings.playlist_view = ItemView::Box;
    s.last_snapshot = Arc::new(snap);
    sync_covers(s);
}

/// Overrides the shared item-scale preset on the current (frozen) demo snapshot.
fn set_item_scale(s: &mut AppState, scale: ItemScale) {
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.item_scale = scale;
    s.last_snapshot = Arc::new(snap);
}

/// `demo` with the Large item-scale preset (headless scaling verification).
fn scene_demo_scaled(s: &mut AppState) {
    scene_demo(s);
    set_item_scale(s, ItemScale::Large);
}

/// `demo` with the Small item-scale preset (headless scaling verification).
fn scene_demo_scaled_small(s: &mut AppState) {
    scene_demo(s);
    set_item_scale(s, ItemScale::Small);
}

/// `demo-box` with the Large item-scale preset (headless Box scaling verification).
fn scene_demo_box_scaled(s: &mut AppState) {
    scene_demo_box(s);
    set_item_scale(s, ItemScale::Large);
}

/// `demo` on Settings → YouTube with a synthetic yt-dlp auto-install state.
fn scene_ytdlp(s: &mut AppState, state: YtdlpInstallState, message: &str) {
    scene_demo(s);
    s.screen = Screen::Settings;
    s.settings_tab = SettingsTab::Youtube;
    let mut snap = (*s.last_snapshot).clone();
    if state == YtdlpInstallState::Done {
        snap.settings.ytdlp_path = "config/tools/yt-dlp.exe".into();
    }
    snap.ytdlp_install = Some(YtdlpInstallView {
        state,
        message: message.to_string(),
    });
    s.last_snapshot = Arc::new(snap);
    sync_drafts(s);
}

fn scene_demo_selected(s: &mut AppState) {
    scene_demo(s);
    select_first_three(s);
}

fn select_first_three(s: &mut AppState) {
    for id in [1u64, 2, 3] {
        s.library_selection.insert(id);
    }
    s.library_anchor = Some(3);
}

fn open_url_input(s: &mut AppState) {
    s.url_input_open = true;
    s.url_input = TextEdit::new("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
}

fn scene_demo_url(s: &mut AppState) {
    scene_demo(s);
    open_url_input(s);
}

fn open_new_group(s: &mut AppState) {
    s.library_selection.insert(1);
    s.library_selection.insert(2);
    s.group_create_open = true;
}

fn scene_demo_new_group(s: &mut AppState) {
    scene_demo(s);
    open_new_group(s);
}

fn select_playlist_item(s: &mut AppState) {
    s.selected_scene = Some("Scene 1".into());
    s.selected_playlist_item = Some(3);
}

fn scene_demo_playlist_selected(s: &mut AppState) {
    scene_demo(s);
    select_playlist_item(s);
}

/// Pins a toast with no expiry (frozen demo snapshots never run `poll`).
fn frozen_toast(s: &mut AppState, kind: ToastKind, message: &str) {
    s.toast = Some(ToastState {
        message: message.to_string(),
        kind,
        expires_at: f64::INFINITY,
    });
}

fn scene_demo_toast_error(s: &mut AppState) {
    scene_demo(s);
    frozen_toast(s, ToastKind::Error, TOAST_ERROR_TEXT);
}

fn scene_demo_toast_warning(s: &mut AppState) {
    scene_demo(s);
    frozen_toast(s, ToastKind::Warning, TOAST_WARNING_TEXT);
}

fn scene_demo_log(s: &mut AppState) {
    scene_demo(s);
    s.log_open = true;
}

fn open_confirm_remove(s: &mut AppState) {
    s.confirm = Some(Confirm::RemoveTracks(vec![1, 2]));
}

fn scene_demo_confirm(s: &mut AppState) {
    scene_demo(s);
    open_confirm_remove(s);
}

fn scene_demo_confirm_delete_theme(s: &mut AppState) {
    scene_demo_custom_theme(s);
    s.confirm = Some(Confirm::DeleteTheme {
        id: "ocean-custom".into(),
        name: "Ocean Custom".into(),
    });
}

fn jobs_fixture() -> Vec<JobView> {
    vec![
        JobView {
            id: 1,
            label: "Resolving YouTube URL\u{2026}".into(),
        },
        JobView {
            id: 2,
            label: "Expanding playlist (12/42)".into(),
        },
    ]
}

fn set_jobs(s: &mut AppState) {
    let mut snap = (*s.last_snapshot).clone();
    snap.jobs = jobs_fixture();
    s.last_snapshot = Arc::new(snap);
}

fn scene_demo_jobs(s: &mut AppState) {
    scene_demo(s);
    set_jobs(s);
}

/// Realistic OBS-offline fixture: the library stays, OBS is disconnected with no scenes, the
/// transport is stopped/silent and the log ends on the reconnect wait.
fn scene_demo_offline(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.obs.connected = false;
    snap.obs.current_scene = None;
    snap.obs.scenes.clear();
    snap.obs.error = Some(
        "Could not connect to OBS at 127.0.0.1:4455: connection refused (os error 10061)".into(),
    );
    snap.obs.setup_message = None;
    snap.playback.state = PlayState::Stopped;
    snap.playback.scene = None;
    snap.playback.playlist_id = None;
    snap.playback.track_id = None;
    snap.playback.title.clear();
    snap.playback.position_ms = 0;
    snap.playback.duration_ms = None;
    snap.playback.last_error = None;
    snap.logs = vec![
        LogLine {
            level: "warn".into(),
            text: "OBS disconnected: connection refused (os error 10061)".into(),
        },
        LogLine {
            level: "info".into(),
            text: "Waiting for OBS at 127.0.0.1:4455 (retrying\u{2026})".into(),
        },
    ];
    s.last_snapshot = Arc::new(snap);
    s.selected_scene = None;
    s.selected_playlist_item = None;
    s.library_filter = LibraryFilter::All;
    sync_covers(s);
}

fn go_settings(s: &mut AppState, tab: SettingsTab) {
    s.screen = Screen::Settings;
    s.settings_tab = tab;
}

fn scene_demo_settings(s: &mut AppState, tab: SettingsTab) {
    scene_demo(s);
    go_settings(s, tab);
}

/// Settings → Audio with synthetic output endpoints so the output and preview device pickers
/// both render in headless snapshots; preview volume stays at its 50% default.
fn scene_demo_settings_audio(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Audio);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.preview_volume = 0.5;
    snap.settings.output_device = Some("demo-cable-input".into());
    snap.settings.output_device_name = "CABLE Input (VB-Audio Virtual Cable)".into();
    snap.settings.output_device_selected = true;
    s.last_snapshot = Arc::new(snap);
    s.devices = DeviceList::Loaded(vec![
        AudioDevice {
            id: "demo-speakers".into(),
            name: "Speakers (Realtek(R) Audio)".into(),
            is_default: true,
        },
        AudioDevice {
            id: "demo-cable-input".into(),
            name: "CABLE Input (VB-Audio Virtual Cable)".into(),
            is_default: false,
        },
    ]);
}

fn scene_demo_help(s: &mut AppState) {
    scene_demo(s);
    s.screen = Screen::Help;
}

fn scene_demo_shortcuts(s: &mut AppState) {
    scene_demo(s);
    s.screen = Screen::Shortcuts;
}

fn scene_demo_shortcuts_recording(s: &mut AppState) {
    scene_demo_shortcuts(s);
    s.recording_shortcut = Some(ShortcutAction::PlayPause);
}

fn scene_demo_shortcuts_error(s: &mut AppState) {
    scene_demo_shortcuts(s);
    s.shortcut_error = Some(
        "Global shortcut \"Ctrl+Alt+P\" could not be registered: shortcut is already registered (already in use by another app?)".into(),
    );
}

fn scene_demo_custom_theme(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.custom_themes = vec![CustomTheme {
        id: "ocean-custom".into(),
        palette: ThemePalette {
            name: "Ocean Custom".into(),
            light: false,
            bg: "#08111F".into(),
            panel: "#0E1B2E".into(),
            panel_deep: "#0A1423".into(),
            card: "#15263D".into(),
            card_hover: "#1E3452".into(),
            field: "#0A1423".into(),
            border: "#2C4A6E".into(),
            border_soft: "#1E3452".into(),
            text: "#E6F3FF".into(),
            muted: "#9BB4CF".into(),
            faint: "#6B86A3".into(),
            accent: "#22D3EE".into(),
            accent_soft: "#0D3B4A".into(),
            purple: "#A78BFA".into(),
            amber: "#FBBF24".into(),
            red: "#F87171".into(),
        },
    }];
    snap.settings.theme = "ocean-custom".into();
    s.last_snapshot = Arc::new(snap);
    s.applied_custom_themes = s.last_snapshot.custom_themes.clone();
    s.screen = Screen::Settings;
    s.settings_tab = SettingsTab::Appearance;
    apply_theme(s, "ocean-custom");
}

fn scene_demo_theme(s: &mut AppState, name: &str) {
    scene_demo(s);
    apply_theme(s, name);
}

fn scene_demo_box_theme(s: &mut AppState) {
    scene_demo_box(s);
    apply_theme(s, "latte");
}

// Demo scenes (`demo*`) freeze on Snapshot::demo(); the short aliases below operate on the
// live snapshot. Both sets stay available because headless docs/screenshots use both forms.
pub(super) const SCENES: &[SceneEntry] = &[
    ("default", |_| {}),
    ("demo", scene_demo),
    ("demo-selected", scene_demo_selected),
    ("demo-url", scene_demo_url),
    ("demo-new-group", scene_demo_new_group),
    ("demo-playlist-selected", scene_demo_playlist_selected),
    ("demo-toast-error", scene_demo_toast_error),
    ("demo-toast-warning", scene_demo_toast_warning),
    ("demo-log", scene_demo_log),
    ("demo-confirm", scene_demo_confirm),
    ("demo-confirm-delete-theme", scene_demo_confirm_delete_theme),
    ("demo-jobs", scene_demo_jobs),
    ("demo-offline", scene_demo_offline),
    ("demo-settings", |s| {
        scene_demo_settings(s, SettingsTab::Obs)
    }),
    ("demo-settings-audio", scene_demo_settings_audio),
    ("demo-settings-playback", |s| {
        scene_demo_settings(s, SettingsTab::Playback)
    }),
    ("demo-settings-youtube", |s| {
        scene_demo_settings(s, SettingsTab::Youtube)
    }),
    ("demo-settings-appearance", |s| {
        scene_demo_settings(s, SettingsTab::Appearance)
    }),
    ("demo-settings-about", |s| {
        scene_demo_settings(s, SettingsTab::About)
    }),
    ("demo-help", scene_demo_help),
    ("demo-shortcuts", scene_demo_shortcuts),
    ("demo-shortcuts-recording", scene_demo_shortcuts_recording),
    ("demo-shortcuts-error", scene_demo_shortcuts_error),
    ("demo-custom-theme", scene_demo_custom_theme),
    ("demo-theme-macchiato", |s| scene_demo_theme(s, "macchiato")),
    ("demo-theme-mocha", |s| scene_demo_theme(s, "mocha")),
    ("demo-theme-frappe", |s| scene_demo_theme(s, "frappe")),
    ("demo-theme-latte", |s| scene_demo_theme(s, "latte")),
    ("demo-box", scene_demo_box),
    ("demo-box-scaled", scene_demo_box_scaled),
    ("demo-scaled", scene_demo_scaled),
    ("demo-scaled-small", scene_demo_scaled_small),
    ("demo-box-latte", scene_demo_box_theme),
    ("demo-ytdlp-downloading", |s| {
        scene_ytdlp(
            s,
            YtdlpInstallState::Downloading,
            "Downloading yt-dlp from the official GitHub release\u{2026}",
        );
    }),
    ("demo-ytdlp-done", |s| {
        scene_ytdlp(s, YtdlpInstallState::Done, "yt-dlp installed and verified");
    }),
    ("demo-ytdlp-failed", |s| {
        scene_ytdlp(
            s,
            YtdlpInstallState::Failed,
            "Download failed: connection timed out",
        );
    }),
    ("settings", |s| go_settings(s, SettingsTab::Obs)),
    ("settings-audio", |s| go_settings(s, SettingsTab::Audio)),
    ("settings-playback", |s| {
        go_settings(s, SettingsTab::Playback)
    }),
    ("settings-youtube", |s| go_settings(s, SettingsTab::Youtube)),
    ("settings-appearance", |s| {
        go_settings(s, SettingsTab::Appearance)
    }),
    ("settings-about", |s| go_settings(s, SettingsTab::About)),
    ("help", |s| s.screen = Screen::Help),
    ("shortcuts", |s| s.screen = Screen::Shortcuts),
    ("theme-macchiato", |s| apply_theme(s, "macchiato")),
    ("theme-mocha", |s| apply_theme(s, "mocha")),
    ("theme-frappe", |s| apply_theme(s, "frappe")),
    ("theme-latte", |s| apply_theme(s, "latte")),
    ("selected", select_first_three),
    ("url-input", open_url_input),
    ("new-group", open_new_group),
    ("playlist-selected", select_playlist_item),
    ("toast-error", |s| {
        frozen_toast(s, ToastKind::Error, TOAST_ERROR_TEXT)
    }),
    ("log", |s| s.log_open = true),
    ("confirm-remove", open_confirm_remove),
    ("offline", scene_demo_offline),
    ("populated-jobs", set_jobs),
];
