//! Headless demo scenes (`--scene <name>`): freeze the UI on a synthetic `Snapshot` so every
//! screen, dialog, toast, theme and scaling state can be captured without a core or OBS.
//!
//! `demo*` scenes freeze on `Snapshot::demo()`; the shorter aliases (`settings`, `help`,
//! `url-input`, ...) act on the live snapshot (used by headless UI snapshots of live state).

use std::path::PathBuf;
use std::sync::Arc;

use rune::TextEdit;

use super::{
    apply_theme, fix_selected_scene, sync_covers, sync_drafts, AppState, Confirm, DeviceList,
    LibraryFilter, Screen, SettingsTab, ToastKind, ToastState, WizardStep,
};
use crate::api::{
    AudioRoute, CoverImage, CustomTheme, ItemScale, ItemView, JobView, LogLine, Notice,
    NoticeLevel, ObsInstallView, ObsKind, ObsSourcePresence, PendingPluginAction, PlayState,
    PluginInstallState, PluginInstallView, PluginLinkState, PluginLinkView, PluginStats,
    PluginTargetView, ShortcutAction, Snapshot, ThemePalette, TrackId, YtdlpInstallState,
    YtdlpInstallView,
};
use crate::audio::AudioDevice;

pub(super) type SceneFn = fn(&mut AppState);
pub(super) type SceneEntry = (&'static str, SceneFn);

const TOAST_ERROR_TEXT: &str = "Could not import local files: D:\\Music\\Very Long Folder Name That Keeps Going\\Artist Collection\\Album (Deluxe Edition) [2024 Remaster]\\Disc 2\\Bonus Tracks\\01 - A Track With A Very Long File Name That Should Wrap Inside The Toast Without Being Cut Off.flac (unsupported format or unreadable file; check that the path exists and the file is not open in another program)";
const TOAST_WARNING_TEXT: &str =
    "The saved global shortcut could not be registered because another app is using it.";

/// Consistent default plugin-install view for frozen demo scenes: one detected running OBS
/// install with the plugin not installed yet (no "OBS not found" contradiction next to a
/// connected OBS status).
fn demo_plugin_install_missing() -> PluginInstallView {
    PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Missing,
        detail: Some(
            "The OBS plugin is not installed for OBS (target C:\\ProgramData\\obs-studio\\plugins\\obs-music-manager). Click Install / Upgrade plugin for OBS."
                .into(),
        ),
        targets: vec![plugin_target(false, None)],
        pending: None,
    }
}

/// Headless fixture: freeze the UI on `Snapshot::demo()` (ignores the live core), with the
/// shared showcase gradient covers for every library track that has no cover yet.
fn load_demo(s: &mut AppState) {
    s.demo_frozen = true;
    s.theme_editor = None;
    s.open_select = None;
    let mut snap = Snapshot::demo();
    snap.plugin_install = demo_plugin_install_missing();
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

/// Main screen with Scene 2 excluded: the Scenes panel hides it, a selection on the excluded
/// scene falls back to the visible current scene (Scene 1), and Scene Playlist shows Scene 1.
fn scene_demo_excluded_main(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.source_excluded_scenes = vec!["Scene 2".into()];
    s.last_snapshot = Arc::new(snap);
    s.selected_scene = Some("Scene 2".into());
    fix_selected_scene(s);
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

/// Confirmation dialog for uninstalling the OBS plugin, over a connected Settings → OBS on
/// the plugin route with a current plugin.
fn scene_demo_confirm_uninstall_plugin(s: &mut AppState) {
    scene_demo_plugin_connected(s);
    s.confirm = Some(Confirm::UninstallPlugin);
}

/// Confirmation dialog for removing the plugin route's OBS source from every scene, over a
/// connected Settings → OBS where Remove is enabled (plugin connected/current).
fn scene_demo_confirm_remove_obs_source(s: &mut AppState) {
    scene_demo_plugin_connected(s);
    s.confirm = Some(Confirm::RemoveObsSource {
        route: AudioRoute::ObsPlugin,
        base: "Scene Music".into(),
    });
}

/// Same confirmation on the VB-Cable route over a connected Settings → OBS.
fn scene_demo_confirm_remove_obs_source_cable(s: &mut AppState) {
    scene_demo_settings_cable(s);
    s.confirm = Some(Confirm::RemoveObsSource {
        route: AudioRoute::Cable,
        base: "Scene Music".into(),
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
    snap.obs.plugin_kind_available = None;
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(false)],
        ..demo_plugin_install_missing()
    };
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
    if tab == SettingsTab::Obs {
        // Existing OBS fixtures cover the expanded Scene exclusions list; the collapsed
        // default is asserted by `demo-source-exclusions-collapsed`.
        s.obs_scene_exclusions_open = true;
    }
}

/// Settings → Audio with synthetic output endpoints so the output and preview device pickers
/// both render in headless snapshots; preview volume stays at its 50% default. Explicitly on
/// the VB-Cable route so the VB-Cable output device picker is in use.
fn scene_demo_settings_audio(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Audio);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::Cable;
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

fn obs_regular_install(running: bool) -> ObsInstallView {
    ObsInstallView {
        path: PathBuf::from(r"C:\Program Files\obs-studio"),
        exe_path: PathBuf::from(r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"),
        version: "33.0.3".into(),
        kind: ObsKind::Regular,
        source: "registry".into(),
        running,
    }
}

fn plugin_target(present: bool, spoken_version: Option<&str>) -> PluginTargetView {
    PluginTargetView {
        path: PathBuf::from(r"C:\ProgramData\obs-studio\plugins\obs-music-manager"),
        present,
        spoken_version: spoken_version.map(str::to_string),
    }
}

fn set_frozen_snapshot(s: &mut AppState, snap: Snapshot) {
    s.last_snapshot = Arc::new(snap);
}

/// Settings → OBS on the default OBS plugin (direct) route: connected OBS, waiting for the
/// plugin handshake, plugin not installed yet, one detected running regular OBS install.
fn scene_demo_settings_obs(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.connected = true;
    snap.obs.streaming = false;
    snap.obs.recording = false;
    snap.obs.plugin_kind_available = Some(false);
    snap.plugin_link = PluginLinkView::default();
    snap.plugin_install = demo_plugin_install_missing();
    set_frozen_snapshot(s, snap);
}

/// Settings → OBS on the optional VB-Cable route: connected OBS, plugin link diagnostic card
/// hidden, plugin install card still reachable, connection collapsed.
fn scene_demo_settings_cable(s: &mut AppState) {
    scene_demo_settings_obs(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::Cable;
    set_frozen_snapshot(s, snap);
}

/// Pins the Settings → OBS guided-setup wizard to `step`. Plugin-state fixtures show the
/// Install plugin step directly; jumping past the Audio route step confirms the current
/// route choice so the stepper marks it done (the real flow does the same).
fn focus_wizard_step(s: &mut AppState, step: WizardStep) {
    s.obs_wizard_step = Some(step);
    if matches!(step, WizardStep::Plugin | WizardStep::Source) {
        s.obs_route_confirmed = true;
    }
}

/// Settings → OBS on the default plugin route, connected, viewing the completed Connect step
/// with the Connection fields manually expanded.
fn scene_demo_settings_obs_expanded(s: &mut AppState) {
    scene_demo_settings_obs(s);
    focus_wizard_step(s, WizardStep::Connect);
    s.obs_connection_open = true;
}

/// Guided setup wizard, Step 3 (Install plugin): connected OBS on the default plugin route
/// after the Audio route step was confirmed, plugin not installed yet. The automatic step
/// lands here with no explicit step pinned.
fn scene_wizard_install(s: &mut AppState) {
    scene_demo_settings_obs(s);
    s.obs_route_confirmed = true;
}

/// Guided setup wizard, Step 3 (Install plugin) with the secondary plugin details expanded:
/// health chips, bundled version, target folders, OBS installations, folder picker and the
/// Uninstall action below the footer.
fn scene_wizard_install_details(s: &mut AppState) {
    scene_wizard_install(s);
    s.obs_install_details_open = true;
}

/// Guided setup wizard, Step 2 (Audio route) with VB-Cable selected: not yet confirmed, so
/// the wizard stays on the route step; the stepper drops the plugin install step.
fn scene_wizard_route_cable(s: &mut AppState) {
    scene_demo_settings_obs(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::Cable;
    set_frozen_snapshot(s, snap);
    s.obs_wizard_step = Some(WizardStep::Route);
    s.obs_route_confirmed = false;
}

/// Guided setup wizard, Step 4 (Set up source) on the VB-Cable route with OBS offline: the
/// readiness line explains the block and Set up / Remove / Finish are disabled.
fn scene_wizard_source_offline(s: &mut AppState) {
    scene_demo_settings_first_run(s);
    focus_wizard_step(s, WizardStep::Source);
}

/// Guided setup wizard, Step 1 (Connect) with an inline validation error: the draft port is
/// not a number, so "Save & Connect" was rejected and the error shows under the fields.
fn scene_wizard_connect_error(s: &mut AppState) {
    scene_demo_settings_first_run(s);
    s.obs_port = TextEdit::new("abc");
    s.obs_connect_error = Some("Port must be a number from 1 to 65535".into());
}

/// Guided setup complete on the VB-Cable route: connected OBS, plugin installed, cable source
/// added to the scenes -> "You're set up" summary with the cable result and management cards.
fn scene_wizard_cable_done(s: &mut AppState) {
    scene_demo_settings_cable(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.obs.setup_ok = true;
    snap.obs.setup_message = Some(
        "Created 'Scene Music'; added it to 2 scenes; select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet."
            .into(),
    );
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Current,
        detail: None,
        targets: vec![plugin_target(true, Some("0.1.0"))],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
}

/// Completed setup being edited through the wizard ("Edit setup"): all steps done, the Audio
/// route step is open and the Done pill is available to return to the summary.
fn scene_wizard_edit(s: &mut AppState) {
    scene_demo_setup_message(s);
    focus_wizard_step(s, WizardStep::Route);
}

/// Completed setup summary with the plugin card's quiet install details expanded.
fn scene_wizard_done_details(s: &mut AppState) {
    scene_demo_setup_message(s);
    s.obs_install_details_open = true;
}

/// Settings → OBS on the OBS plugin (direct) route with a connected current plugin, live
/// stats and a streaming OBS.
fn scene_demo_plugin_connected(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    snap.obs.connected = true;
    snap.obs.streaming = true;
    snap.obs.recording = false;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Connected,
        plugin_version: Some("0.1.0".into()),
        protocol: Some(1),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: Some(PluginStats {
            buffered_packets: 3,
            capacity: 8,
            underruns: 0,
            overflows: 0,
            plugin_flags: 0,
            packets_sent: 1234,
            packets_dropped: 0,
            streaming: true,
            route: AudioRoute::ObsPlugin,
        }),
    };
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Current,
        detail: None,
        targets: vec![plugin_target(true, Some("0.1.0"))],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
}

/// Settings → OBS with an older spoken plugin (v0.0.9), a staged upgrade pending and OBS
/// connected idle, so the Restart OBS now button is offered and enabled.
fn scene_demo_plugin_upgrade(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    snap.obs.connected = true;
    snap.obs.streaming = false;
    snap.obs.recording = false;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Connected,
        plugin_version: Some("0.0.9".into()),
        protocol: Some(1),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: Some(PluginStats {
            buffered_packets: 0,
            capacity: 8,
            underruns: 0,
            overflows: 0,
            plugin_flags: 0,
            packets_sent: 0,
            packets_dropped: 0,
            streaming: false,
            route: AudioRoute::ObsPlugin,
        }),
    };
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::RestartRequired,
        detail: Some(
            "Restart OBS to finish the plugin update (use Restart OBS now when idle).".into(),
        ),
        targets: vec![plugin_target(true, Some("0.0.9"))],
        pending: Some(PendingPluginAction::Upgrade),
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS with the installer reporting that administrator permission (UAC) is
/// required and the plugin files are not in place yet (OBS detected and running, connected).
fn scene_demo_plugin_elevation(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.plugin_kind_available = Some(false);
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::NeedsElevation,
        detail: Some(
            "Administrator permission is required to write into C:\\ProgramData\\obs-studio\\plugins\\obs-music-manager. Retry and accept the Windows UAC prompt, or choose a portable OBS folder that does not need administrator permission."
                .into(),
        ),
        targets: vec![plugin_target(false, None)],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS while OBS is streaming: a staged upgrade is deferred, the Restart OBS now
/// button is shown but disabled, and the inline note explains the deferral.
fn scene_demo_plugin_deferred(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    snap.obs.connected = true;
    snap.obs.streaming = true;
    snap.obs.recording = false;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Connected,
        plugin_version: Some("0.0.9".into()),
        protocol: Some(1),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: Some(PluginStats {
            buffered_packets: 0,
            capacity: 8,
            underruns: 0,
            overflows: 0,
            plugin_flags: 0,
            packets_sent: 0,
            packets_dropped: 0,
            streaming: true,
            route: AudioRoute::ObsPlugin,
        }),
    };
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::UpdateDeferred,
        detail: Some(
            "OBS is streaming or recording; the plugin update is deferred until it is safe to restart OBS."
                .into(),
        ),
        targets: vec![plugin_target(true, Some("0.0.9"))],
        pending: Some(PendingPluginAction::Upgrade),
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS with a stale saved invalid OBS folder (no obs64.exe found): red inline
/// error detail, `(not valid)` selected-folder line, no detected OBS, disabled Install and
/// Uninstall buttons and the Use automatic discovery undo control.
fn scene_demo_plugin_error(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.connected = false;
    snap.obs.version.clear();
    snap.obs.plugin_kind_available = None;
    snap.obs.error = Some(
        "Could not connect to OBS at 127.0.0.1:4455: connection refused (os error 10061)".into(),
    );
    snap.logs = vec![
        LogLine {
            level: "warn".into(),
            text: "OBS disconnected: connection refused (os error 10061)".into(),
        },
        LogLine {
            level: "warn".into(),
            text:
                "Invalid OBS folder: D:\\Games\\OBS \u{2014} No obs64.exe found in D:\\Games\\OBS"
                    .into(),
        },
    ];
    snap.plugin_install = PluginInstallView {
        obs: Vec::new(),
        selected_obs_path: Some(r"D:\Games\OBS".into()),
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Error,
        detail: Some(
            "Invalid OBS folder: D:\\Games\\OBS \u{2014} No obs64.exe found in D:\\Games\\OBS"
                .into(),
        ),
        targets: Vec::new(),
        pending: None,
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS right after a rejected folder pick while a valid OBS was already detected:
/// same invalid-folder error plus a Warning toast notice.
fn scene_demo_plugin_rejected(s: &mut AppState) {
    scene_demo_plugin_error(s);
    let mut snap = (*s.last_snapshot).clone();
    // Rejected pick while OBS itself is still connected and running normally.
    snap.obs.connected = true;
    snap.obs.version = "5.5.0".into();
    snap.obs.error = None;
    snap.obs.plugin_kind_available = Some(false);
    snap.plugin_install.obs = vec![obs_regular_install(true)];
    let notice = Notice {
        seq: 1,
        level: NoticeLevel::Warning,
        message: "No obs64.exe found in D:\\Games\\OBS".into(),
    };
    snap.notice = Some(notice.clone());
    snap.recent_notices = vec![notice];
    set_frozen_snapshot(s, snap);
    frozen_toast(
        s,
        ToastKind::Warning,
        "No obs64.exe found in D:\\Games\\OBS",
    );
}

/// Settings → OBS while the installer is working: spinner + progress detail, Install and
/// Uninstall disabled, no inline restart/close note.
fn scene_demo_plugin_working(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Working,
        detail: Some("Copying plugin files into the OBS plugin folder\u{2026}".into()),
        targets: vec![plugin_target(true, Some("0.0.9"))],
        pending: Some(PendingPluginAction::Upgrade),
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS with an older spoken plugin (v0.0.9) that was not yet staged: Outdated,
/// Install enabled and the inline note explains the idle OBS close/reopen.
fn scene_demo_plugin_outdated(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    snap.obs.connected = true;
    snap.obs.streaming = false;
    snap.obs.recording = false;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Connected,
        plugin_version: Some("0.0.9".into()),
        protocol: Some(1),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: None,
    };
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Outdated,
        detail: Some(
            "OBS is running plugin 0.0.9 (protocol 1); bundled version is 0.1.0 (protocol 1). Click Install / Upgrade plugin for OBS to update it."
                .into(),
        ),
        targets: vec![plugin_target(true, Some("0.0.9"))],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS with plugin files present but no OBS handshake yet (link listening).
fn scene_demo_plugin_nohandshake(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.connected = true;
    snap.obs.streaming = false;
    snap.obs.recording = false;
    snap.obs.plugin_kind_available = Some(false);
    snap.plugin_link = PluginLinkView::default();
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::NoHandshake,
        detail: Some(
            "Plugin files are installed \u{2014} click Set up OBS source to add it (or restart OBS to load the plugin)."
                .into(),
        ),
        targets: vec![plugin_target(true, None)],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS with plugin files installed and OBS reporting the plugin kind loaded, but no
/// source handshake yet: the plugin step reads "Loaded in OBS — waiting for a source", its
/// health chips show files installed, plugin loaded and source waiting, and Continue is enabled.
fn scene_demo_plugin_loaded_waiting(s: &mut AppState) {
    scene_demo_plugin_nohandshake(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.obs.plugin_kind_available = Some(true);
    set_frozen_snapshot(s, snap);
}

/// Settings → OBS with OBS 32 installed (too old for the direct plugin): UnsupportedObs,
/// Install and Uninstall disabled, no inline close/reopen note.
fn scene_demo_plugin_unsupported(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.plugin_kind_available = Some(false);
    snap.plugin_install = PluginInstallView {
        obs: vec![ObsInstallView {
            path: PathBuf::from(r"C:\Program Files\obs-studio"),
            exe_path: PathBuf::from(r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"),
            version: "32.1.0".into(),
            kind: ObsKind::Regular,
            source: "registry".into(),
            running: true,
        }],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::UnsupportedObs,
        detail: Some(
            "OBS 32.1.0 at C:\\Program Files\\obs-studio is not supported; the direct audio plugin requires OBS 33 or newer."
                .into(),
        ),
        targets: Vec::new(),
        pending: None,
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Settings → OBS with a valid user-chosen portable OBS folder: portable install row,
/// `Selected OBS folder: D:\PortableOBS`, Use automatic discovery available and an outdated
/// plugin ready to upgrade.
fn scene_demo_plugin_selected_folder(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.connected = true;
    snap.obs.streaming = false;
    snap.obs.recording = false;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Connected,
        plugin_version: Some("0.0.9".into()),
        protocol: Some(1),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: None,
    };
    snap.plugin_install = PluginInstallView {
        obs: vec![ObsInstallView {
            path: PathBuf::from(r"D:\PortableOBS"),
            exe_path: PathBuf::from(r"D:\PortableOBS\bin\64bit\obs64.exe"),
            version: "33.0.3".into(),
            kind: ObsKind::Portable,
            source: "user".into(),
            running: true,
        }],
        selected_obs_path: Some(r"D:\PortableOBS".into()),
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Outdated,
        detail: Some(
            "OBS is running plugin 0.0.9 (protocol 1); bundled version is 0.1.0 (protocol 1). Click Install / Upgrade plugin for OBS to update it."
                .into(),
        ),
        targets: vec![PluginTargetView {
            path: PathBuf::from(r"D:\PortableOBS\plugins\obs-music-manager"),
            present: true,
            spoken_version: Some("0.0.9".into()),
        }],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
    // The portable folder row lives in the expanded plugin details.
    s.obs_install_details_open = true;
}

/// Settings → Audio on the OBS plugin (direct) route: the output device picker shows the
/// route-only note, the current-route warning and the active plugin sink engine line while
/// the preview picker stays usable.
fn scene_demo_settings_audio_plugin(s: &mut AppState) {
    scene_demo_settings_audio(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    set_frozen_snapshot(s, snap);
}

/// Settings → OBS with an incompatible newer-protocol plugin (protocol 2): both link and
/// install report the incompatibility and the Install button is disabled.
fn scene_demo_plugin_incompatible(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Incompatible,
        plugin_version: Some("0.2.0".into()),
        protocol: Some(2),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: None,
    };
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Incompatible,
        detail: Some(
            "The OBS plugin speaks protocol 2, which is incompatible with this app (expected protocol 1). Update Obs Music Manager."
                .into(),
        ),
        targets: vec![plugin_target(true, Some("0.2.0"))],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
    focus_wizard_step(s, WizardStep::Plugin);
}

/// Main screen on the OBS plugin route with playback active and the plugin pipe link lost:
/// shows the plugin link error chip, status-bar link text and red status dot.
fn scene_demo_plugin_route_offline(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    snap.obs.plugin_kind_available = Some(true);
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Error,
        plugin_version: None,
        protocol: None,
        obs_version: None,
        detail: Some(
            "Pipe link lost: OBS source plugin disconnected while playback was active.".into(),
        ),
        stats: None,
    };
    set_frozen_snapshot(s, snap);
}

/// Main screen on the OBS plugin route with the plugin not installed yet: the chip and
/// status audio text name the install action instead of a generic waiting state.
fn scene_demo_plugin_route_missing(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    snap.obs.plugin_kind_available = Some(false);
    snap.plugin_link = PluginLinkView::default();
    snap.plugin_install = demo_plugin_install_missing();
    set_frozen_snapshot(s, snap);
}

/// Settings → OBS with a coherent OBS plugin (direct) setup result shown under the quick
/// actions: connected plugin route, current plugin, running OBS and present target.
fn scene_demo_setup_message(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.audio.device_name = "OBS source plugin (direct)".into();
    snap.audio.device_ok = true;
    snap.obs.connected = true;
    snap.obs.version = "5.5.0".into();
    snap.obs.plugin_kind_available = Some(true);
    snap.obs.setup_ok = true;
    snap.obs.setup_message = Some(
        "Plugin source 'Scene Music (Direct)' added to 2 scenes (2 added). The VB-Cable source 'Scene Music' is left in place."
            .into(),
    );
    snap.plugin_link = PluginLinkView {
        state: PluginLinkState::Connected,
        plugin_version: Some("0.1.0".into()),
        protocol: Some(1),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: None,
    };
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(true)],
        selected_obs_path: None,
        bundled_plugin_version: "0.1.0".into(),
        state: PluginInstallState::Current,
        detail: None,
        targets: vec![plugin_target(true, Some("0.1.0"))],
        pending: None,
    };
    set_frozen_snapshot(s, snap);
}

/// Settings → OBS clean disconnected first run: OBS offline with no error, a valid detected
/// (not running) OBS install, OBS plugin (direct) route selected (fresh default) and the plugin
/// not installed yet. Fields follow the status card.
fn scene_demo_settings_first_run(s: &mut AppState) {
    scene_demo_settings(s, SettingsTab::Obs);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.audio_route = AudioRoute::ObsPlugin;
    snap.obs.connected = false;
    snap.obs.version.clear();
    snap.obs.scenes.clear();
    snap.obs.current_scene = None;
    snap.obs.error = None;
    snap.obs.plugin_kind_available = None;
    snap.obs.setup_message = None;
    snap.logs = vec![LogLine {
        level: "info".into(),
        text: "Waiting for OBS at 127.0.0.1:4455 (retrying\u{2026})".into(),
    }];
    snap.plugin_install = PluginInstallView {
        obs: vec![obs_regular_install(false)],
        ..demo_plugin_install_missing()
    };
    set_frozen_snapshot(s, snap);
}

/// Settings → OBS manage screen (setup complete) with automatic source management active:
/// one excluded scene and mixed per-scene live source status from the snapshot (Present,
/// Disabled in OBS, Excluded, No songs — skipped for the empty Scene 4 playlist), with the
/// separate Scene exclusions card scrolled into view.
fn scene_demo_settings_source_management(s: &mut AppState) {
    scene_demo_setup_message(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.auto_manage_obs_source = true;
    snap.settings.source_excluded_scenes = vec!["Scene 3".into()];
    snap.obs.scenes = vec![
        "Scene 1".into(),
        "Scene 2".into(),
        "Scene 3".into(),
        "Scene 4".into(),
    ];
    snap.obs.current_scene = Some("Scene 1".into());
    snap.obs.source_presence = ObsSourcePresence {
        source_found: true,
        present_scenes: vec!["Scene 1".into(), "Scene 2".into()],
        disabled_scenes: vec!["Scene 2".into()],
    };
    set_frozen_snapshot(s, snap);
    scroll_demo_to(s, "obs-scene-exclusions-card");
}

/// Completed setup with the Scene exclusions card collapsed (the default state): only the
/// header toggle and count summary show until expanded.
fn scene_source_exclusions_collapsed(s: &mut AppState) {
    scene_demo_settings_source_management(s);
    s.obs_scene_exclusions_open = false;
}

/// Guided setup complete from live source presence only (`setup_message` is `None`):
/// plugin route connected with a current plugin, source found and enabled in every
/// song-bearing scene (Scene 1–3; Scene 4 has an empty playlist). Expected: the "You're
/// set up" summary, without a setup result callout.
fn scene_wizard_live_done(s: &mut AppState) {
    scene_demo_plugin_connected(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.obs.setup_message = None;
    snap.obs.setup_ok = true;
    snap.obs.source_presence = ObsSourcePresence {
        source_found: true,
        present_scenes: vec!["Scene 1".into(), "Scene 2".into(), "Scene 3".into()],
        disabled_scenes: Vec::new(),
    };
    set_frozen_snapshot(s, snap);
}

/// Wizard Set up source step with a failed automatic source sync: the readiness line
/// turns red and the engine error shows inline (also in the Automatic source management
/// card below).
fn scene_wizard_auto_source_error(s: &mut AppState) {
    scene_demo_plugin_connected(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.obs.auto_source_error = Some(
        "Could not add the source to scene \"Scene 2\": OBS refused the scene item request.".into(),
    );
    set_frozen_snapshot(s, snap);
}

/// Completed setup with a failed automatic source sync: the Automatic source management
/// card shows the engine error in red (scrolled into view).
fn scene_auto_source_error(s: &mut AppState) {
    scene_demo_setup_message(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.obs.auto_source_error = Some(
        "Could not add the source to scene \"Scene 2\": OBS refused the scene item request.".into(),
    );
    set_frozen_snapshot(s, snap);
    scroll_demo_to(s, "obs-auto-source-card");
}

/// Completed setup after a manual Remove source from all scenes while automatic source
/// management is on: the card shows the paused-placement hint.
fn scene_source_paused(s: &mut AppState) {
    scene_demo_setup_message(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.auto_manage_obs_source = true;
    snap.obs.auto_source_suppressed = true;
    set_frozen_snapshot(s, snap);
    scroll_demo_to(s, "obs-auto-source-card");
}

/// Completed setup with a saved exclusion whose scene OBS no longer reports: the exclusion
/// list still shows the stale name as "Not in OBS" (checked, so it can be un-excluded, with
/// the Scene exclusions card scrolled into view).
fn scene_source_stale_exclusion(s: &mut AppState) {
    scene_demo_setup_message(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.source_excluded_scenes = vec!["Scene 3".into(), "Deleted Scene".into()];
    snap.obs.source_presence = ObsSourcePresence {
        source_found: true,
        present_scenes: vec![
            "Scene 1".into(),
            "Scene 2".into(),
            "Scene 3".into(),
            "Scene 4".into(),
        ],
        disabled_scenes: Vec::new(),
    };
    set_frozen_snapshot(s, snap);
    scroll_demo_to(s, "obs-scene-exclusions-card");
}

/// Completed setup with OBS connected but reporting no scenes: the Scene exclusions card
/// says "No scenes reported by OBS." (not the offline connect hint).
fn scene_source_no_scenes(s: &mut AppState) {
    scene_demo_setup_message(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.source_excluded_scenes.clear();
    snap.obs.scenes.clear();
    snap.obs.current_scene = None;
    snap.obs.source_presence = ObsSourcePresence::default();
    set_frozen_snapshot(s, snap);
    scroll_demo_to(s, "obs-scene-exclusions-card");
}

/// Headless fixture helper: queues a scroll-into-view for `key` so the first rendered
/// frame shows the lower management cards (the manage page is longer than one viewport).
fn scroll_demo_to(s: &AppState, key: &'static str) {
    let app = s.app.clone();
    app.update(move |_st, tx| {
        tx.scroll_into_view(key);
    });
}

/// Settings → OBS on a truly offline first-run style screen with automatic source
/// management off and no scenes known: the wizard shows the offline Connect step, the
/// Automatic source management card sits above and the Scene exclusions card (scrolled into
/// view) shows the offline connect hint.
fn scene_demo_settings_source_management_offline(s: &mut AppState) {
    scene_demo_setup_message(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.auto_manage_obs_source = false;
    snap.settings.source_excluded_scenes.clear();
    snap.obs.connected = false;
    snap.obs.version.clear();
    snap.obs.scenes.clear();
    snap.obs.current_scene = None;
    snap.obs.setup_message = None;
    snap.obs.error = None;
    snap.obs.plugin_kind_available = None;
    snap.obs.source_presence = ObsSourcePresence::default();
    snap.plugin_link = PluginLinkView::default();
    set_frozen_snapshot(s, snap);
    scroll_demo_to(s, "obs-scene-exclusions-card");
}

/// Settings → OBS with a failed source removal result (`setup_ok = false`): the setup message
/// card renders in the failure tone with the exact-name collision message.
fn scene_demo_setup_failed(s: &mut AppState) {
    scene_demo_plugin_connected(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.obs.setup_ok = false;
    snap.obs.setup_message = Some(
        "Could not remove the OBS source \"Scene Music (Direct)\": an input with that name exists but is not the Obs Music Manager plugin source. Nothing was removed."
            .into(),
    );
    set_frozen_snapshot(s, snap);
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

/// Settings → Appearance with the Theme maker open for a new theme, prefilled from the
/// active built-in palette (Nordic Frost light so the light editor/preview is exercised)
/// and a blank name.
fn scene_demo_theme_maker(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.theme = "nordic-frost".into();
    s.last_snapshot = Arc::new(snap);
    s.applied_custom_themes = s.last_snapshot.custom_themes.clone();
    apply_theme(s, "nordic-frost");
    s.screen = Screen::Settings;
    s.settings_tab = SettingsTab::Appearance;
    super::theme_editor::open_new_theme(s);
}

/// Settings → Appearance with the Theme maker editing the existing custom Ocean Custom
/// theme, prefilled with its name, dark mode and colours.
fn scene_demo_theme_maker_edit(s: &mut AppState) {
    scene_demo_custom_theme(s);
    let _ = super::theme_editor::open_edit_theme(s, "ocean-custom");
}

/// Theme maker validation state: blank name, an invalid accent hex (red input/swatch,
/// fallback preview colour), the inline error banner and no contrast hint.
fn scene_demo_theme_maker_error(s: &mut AppState) {
    scene_demo_theme_maker_edit(s);
    if let Some(ed) = s.theme_editor.as_mut() {
        ed.name = TextEdit::new("  ");
        ed.colors[11] = TextEdit::new("#12");
        ed.error = Some(
            "Theme name is required. Invalid colours: Accent (accent). Use #RRGGBB hex values."
                .into(),
        );
    }
}

fn scene_demo_box_theme(s: &mut AppState) {
    scene_demo_box(s);
    apply_theme(s, "latte");
}

// Demo scenes (`demo*`) freeze on Snapshot::demo(); the short aliases below operate on the
// live snapshot. Both sets stay available because local headless snapshots use both forms.
pub(super) const SCENES: &[SceneEntry] = &[
    ("default", |_| {}),
    ("demo", scene_demo),
    ("demo-selected", scene_demo_selected),
    ("demo-url", scene_demo_url),
    ("demo-new-group", scene_demo_new_group),
    ("demo-playlist-selected", scene_demo_playlist_selected),
    ("demo-excluded-main", scene_demo_excluded_main),
    ("demo-toast-error", scene_demo_toast_error),
    ("demo-toast-warning", scene_demo_toast_warning),
    ("demo-log", scene_demo_log),
    ("demo-confirm", scene_demo_confirm),
    ("demo-confirm-delete-theme", scene_demo_confirm_delete_theme),
    (
        "demo-confirm-uninstall-plugin",
        scene_demo_confirm_uninstall_plugin,
    ),
    (
        "demo-confirm-remove-obs-source",
        scene_demo_confirm_remove_obs_source,
    ),
    (
        "demo-confirm-remove-obs-source-cable",
        scene_demo_confirm_remove_obs_source_cable,
    ),
    ("demo-jobs", scene_demo_jobs),
    ("demo-offline", scene_demo_offline),
    ("demo-settings", scene_demo_settings_first_run),
    ("demo-settings-audio", scene_demo_settings_audio),
    (
        "demo-settings-audio-plugin",
        scene_demo_settings_audio_plugin,
    ),
    ("demo-settings-obs", scene_demo_settings_obs),
    ("demo-settings-cable", scene_demo_settings_cable),
    (
        "demo-settings-obs-expanded",
        scene_demo_settings_obs_expanded,
    ),
    ("demo-plugin-connected", scene_demo_plugin_connected),
    ("demo-plugin-upgrade", scene_demo_plugin_upgrade),
    ("demo-plugin-elevation", scene_demo_plugin_elevation),
    ("demo-plugin-deferred", scene_demo_plugin_deferred),
    ("demo-plugin-error", scene_demo_plugin_error),
    ("demo-plugin-rejected", scene_demo_plugin_rejected),
    ("demo-plugin-incompatible", scene_demo_plugin_incompatible),
    ("demo-plugin-working", scene_demo_plugin_working),
    ("demo-plugin-outdated", scene_demo_plugin_outdated),
    ("demo-plugin-nohandshake", scene_demo_plugin_nohandshake),
    (
        "demo-plugin-loaded-waiting",
        scene_demo_plugin_loaded_waiting,
    ),
    ("demo-plugin-unsupported", scene_demo_plugin_unsupported),
    (
        "demo-plugin-selected-folder",
        scene_demo_plugin_selected_folder,
    ),
    ("demo-plugin-route-offline", scene_demo_plugin_route_offline),
    ("demo-plugin-route-missing", scene_demo_plugin_route_missing),
    ("demo-setup-message", scene_demo_setup_message),
    ("demo-setup-failed", scene_demo_setup_failed),
    (
        "demo-settings-source-management",
        scene_demo_settings_source_management,
    ),
    (
        "demo-settings-source-management-offline",
        scene_demo_settings_source_management_offline,
    ),
    ("demo-source-no-scenes", scene_source_no_scenes),
    ("demo-source-stale-exclusion", scene_source_stale_exclusion),
    (
        "demo-source-exclusions-collapsed",
        scene_source_exclusions_collapsed,
    ),
    ("demo-source-paused", scene_source_paused),
    ("demo-auto-source-error", scene_auto_source_error),
    // Guided OBS setup states (numbered checklist + step-by-step wizard + Done action tiles).
    // Aliases name the flow steps explicitly; the setup card derives its expanded step from
    // the snapshot (Connect offline, Route once connected on the default route, Plugin once
    // confirmed, Source when the plugin is ready, Done when the source setup succeeded or the
    // live source presence already covers every song-bearing scene) unless a fixture pins one.
    ("demo-wizard-connect", scene_demo_settings_first_run),
    ("demo-wizard-route", scene_demo_settings_obs),
    ("demo-wizard-install", scene_wizard_install),
    ("demo-wizard-install-details", scene_wizard_install_details),
    ("demo-wizard-source", scene_demo_plugin_connected),
    ("demo-wizard-done", scene_demo_setup_message),
    ("demo-wizard-live-done", scene_wizard_live_done),
    (
        "demo-wizard-auto-source-error",
        scene_wizard_auto_source_error,
    ),
    ("demo-wizard-cable-source", scene_demo_settings_cable),
    ("demo-wizard-cable-done", scene_wizard_cable_done),
    ("demo-wizard-edit", scene_wizard_edit),
    ("demo-wizard-done-details", scene_wizard_done_details),
    ("demo-wizard-connect-error", scene_wizard_connect_error),
    ("demo-wizard-route-cable", scene_wizard_route_cable),
    ("demo-wizard-source-offline", scene_wizard_source_offline),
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
    ("demo-theme-maker", scene_demo_theme_maker),
    ("demo-theme-maker-edit", scene_demo_theme_maker_edit),
    ("demo-theme-maker-error", scene_demo_theme_maker_error),
    ("demo-theme-macchiato", |s| scene_demo_theme(s, "macchiato")),
    ("demo-theme-mocha", |s| scene_demo_theme(s, "mocha")),
    ("demo-theme-frappe", |s| scene_demo_theme(s, "frappe")),
    ("demo-theme-ember", |s| scene_demo_theme(s, "ember")),
    ("demo-theme-mosslight", |s| scene_demo_theme(s, "mosslight")),
    ("demo-theme-foundry", |s| scene_demo_theme(s, "foundry")),
    ("demo-theme-latte", |s| scene_demo_theme(s, "latte")),
    ("demo-theme-nordic-frost", |s| {
        scene_demo_theme(s, "nordic-frost")
    }),
    ("demo-theme-oatgrass", |s| scene_demo_theme(s, "oatgrass")),
    ("demo-theme-lavender-haze", |s| {
        scene_demo_theme(s, "lavender-haze")
    }),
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
