//! Settings → OBS: connection fields, audio route, plugin link/install status, source setup
//! and scene refresh.

use rune::{col, el, icon, row, text, Color, Cursor, El, FileDialogOptions, Key, KeyEvent, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner, TextInput};

use super::super::theme::{Pal, Radius, Space, Widths};
use super::super::widgets::{self, *};
use super::super::{toast, toast_error, toast_info, AppState, Confirm};
use super::common::{field_block, heading_style, info_card, note_card, section_title};
use crate::api::{
    AudioRoute, Command, ObsKind, ObsState, PendingPluginAction, PluginInstallState,
    PluginInstallView, PluginLinkState, PluginLinkView, PluginStats,
};
use crate::plugin::{compare_spoken_version, Compatibility, PROTOCOL_VERSION};

/// Severity tone for plugin link/install status rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusTone {
    Ok,
    Info,
    Warn,
    Error,
}

impl StatusTone {
    fn dot_color(self, p: &Pal) -> Color {
        match self {
            StatusTone::Ok => p.accent,
            StatusTone::Info => p.muted,
            StatusTone::Warn => p.amber,
            StatusTone::Error => p.red,
        }
    }

    fn text_color(self, p: &Pal) -> Color {
        match self {
            StatusTone::Ok => p.accent_text(),
            StatusTone::Info => p.text,
            StatusTone::Warn => p.amber_text(),
            StatusTone::Error => p.red_text(),
        }
    }
}

/// Human-readable plugin link line plus its tone and any secondary detail line.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StatusSummary {
    label: String,
    tone: StatusTone,
    detail: Option<String>,
}

/// Route context appended to a connected plugin line so the row is honest about what the app
/// is actually sending.
fn route_suffix(route: AudioRoute) -> &'static str {
    match route {
        AudioRoute::Cable => " \u{2014} app audio route is VB-Cable",
        AudioRoute::ObsPlugin => " \u{2014} audio route: OBS plugin (direct)",
    }
}

/// Map the plugin link handshake to an honest status line (protocol/version compatibility,
/// route context and error detail). `pending` keeps the older-plugin line neutral/staged when
/// an upgrade is already queued instead of repeating restart instructions.
fn plugin_link_summary(
    link: &PluginLinkView,
    bundled_version: &str,
    route: AudioRoute,
    pending: Option<PendingPluginAction>,
) -> StatusSummary {
    match link.state {
        PluginLinkState::Listening => StatusSummary {
            label: "Waiting for OBS plugin".to_string(),
            tone: StatusTone::Info,
            detail: match route {
                AudioRoute::Cable => Some(
                    "VB-Cable playback works without it. Install the plugin only if you want the direct OBS plugin route."
                        .to_string(),
                ),
                AudioRoute::ObsPlugin => Some(
                    "The audio route is OBS plugin (direct), but no plugin has connected yet. Install / upgrade the plugin if needed, then click Set up OBS source; if files are already installed, just press Set up OBS source."
                        .to_string(),
                ),
            },
        },
        PluginLinkState::Connected => match link.protocol {
            Some(PROTOCOL_VERSION) => {
                let spoken = link
                    .plugin_version
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .unwrap_or("unknown");
                let suffix = route_suffix(route);
                // Match the engine/installer version policy exactly (SemVer, no UI-local parser).
                let (label, tone) = match compare_spoken_version(PROTOCOL_VERSION, spoken) {
                    Compatibility::Current => {
                        (format!("Plugin connected (v{spoken}){suffix}"), StatusTone::Ok)
                    }
                    Compatibility::Outdated => {
                        let stage = if pending == Some(PendingPluginAction::Upgrade) {
                            "upgrade staged"
                        } else {
                            "upgrade available"
                        };
                        (
                            format!(
                                "Plugin v{spoken} is older than v{bundled_version} \u{2014} {stage}{suffix}"
                            ),
                            StatusTone::Warn,
                        )
                    }
                    Compatibility::NewerCompatible => (
                        format!(
                            "Plugin v{spoken} is newer than v{bundled_version} (protocol compatible){suffix}"
                        ),
                        StatusTone::Ok,
                    ),
                    Compatibility::Incompatible(_) => (
                        format!(
                            "Plugin reports an unrecognised version \u{2014} reinstall or update the plugin{suffix}"
                        ),
                        StatusTone::Error,
                    ),
                };
                StatusSummary {
                    label,
                    tone,
                    detail: link
                        .detail
                        .as_deref()
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                        .map(str::to_string),
                }
            }
            Some(n) => StatusSummary {
                label: format!("Plugin protocol {n} is incompatible \u{2014} update the app"),
                tone: StatusTone::Error,
                detail: link
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string),
            },
            None => StatusSummary {
                label: "Plugin protocol is incompatible \u{2014} update the app".to_string(),
                tone: StatusTone::Error,
                detail: link
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string),
            },
        },
        PluginLinkState::Incompatible => {
            let label = match link.protocol {
                Some(n) => format!("Plugin protocol {n} is incompatible \u{2014} update the app"),
                None => "Plugin protocol is incompatible \u{2014} update the app".to_string(),
            };
            StatusSummary {
                label,
                tone: StatusTone::Error,
                detail: link
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string),
            }
        }
        PluginLinkState::Error => {
            let detail = link
                .detail
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .unwrap_or("unknown error");
            StatusSummary {
                label: format!("Plugin link error: {detail}"),
                tone: StatusTone::Error,
                detail: None,
            }
        }
    }
}

/// Compact one-line stats summary while the plugin link is connected.
fn plugin_stats_line(stats: &PluginStats) -> String {
    format!(
        "Buffered {} / {} packets \u{00b7} underruns {} \u{00b7} overflows {} \u{00b7} sent {} \u{00b7} dropped {}",
        stats.buffered_packets,
        stats.capacity,
        stats.underruns,
        stats.overflows,
        stats.packets_sent,
        stats.packets_dropped
    )
}

/// Label and tone for each OBS plugin install/update state.
fn plugin_install_summary(state: PluginInstallState) -> (&'static str, StatusTone) {
    match state {
        PluginInstallState::Idle => ("Not checked yet", StatusTone::Info),
        PluginInstallState::Working => ("Working\u{2026}", StatusTone::Info),
        PluginInstallState::Missing => ("Plugin not installed", StatusTone::Warn),
        PluginInstallState::NoHandshake => (
            "Plugin files present \u{2014} waiting for OBS handshake",
            StatusTone::Info,
        ),
        PluginInstallState::Current => ("Plugin installed and current", StatusTone::Ok),
        PluginInstallState::Outdated => ("Plugin is older than bundled", StatusTone::Warn),
        PluginInstallState::NewerCompatible => ("Newer compatible plugin", StatusTone::Ok),
        PluginInstallState::Incompatible => ("Plugin protocol incompatible", StatusTone::Error),
        PluginInstallState::RestartRequired => {
            ("Restart OBS to finish plugin update", StatusTone::Warn)
        }
        PluginInstallState::UpdateDeferred => (
            "Plugin update deferred \u{2014} OBS is streaming or recording",
            StatusTone::Warn,
        ),
        PluginInstallState::NeedsElevation => (
            "Administrator permission required \u{2014} retry and accept the UAC prompt, or use a portable OBS folder",
            StatusTone::Warn,
        ),
        PluginInstallState::UnsupportedObs => ("OBS 33 or newer is required", StatusTone::Error),
        PluginInstallState::Error => ("Plugin setup error", StatusTone::Error),
    }
}

/// Tone for the install `detail` callout, or `None` for a plain muted detail line.
fn install_detail_tone(state: PluginInstallState) -> Option<StatusTone> {
    match state {
        PluginInstallState::Error
        | PluginInstallState::UnsupportedObs
        | PluginInstallState::Incompatible => Some(StatusTone::Error),
        PluginInstallState::NeedsElevation | PluginInstallState::UpdateDeferred => {
            Some(StatusTone::Warn)
        }
        _ => None,
    }
}

/// `"install" / "upgrade" / "uninstall"` for the pending-action line.
fn pending_action_label(action: PendingPluginAction) -> &'static str {
    match action {
        PendingPluginAction::Install => "install",
        PendingPluginAction::Upgrade => "upgrade",
        PendingPluginAction::Uninstall => "uninstall",
    }
}

/// The "Restart OBS now" consent button is shown while a staged action is pending or the
/// install state explicitly asks for a restart, except while the installer is actively working.
fn restart_obs_visible(install: &PluginInstallView) -> bool {
    install.state != PluginInstallState::Working
        && (install.pending.is_some()
            || matches!(
                install.state,
                PluginInstallState::RestartRequired | PluginInstallState::UpdateDeferred
            ))
}

/// Consent restart is blocked while OBS is connected and streaming/recording, and while the
/// installer is Working. A pending action is enabled even when OBS is offline (the worker can
/// apply/complete the pending change, with elevation if needed, and start OBS if required);
/// restart-required states without a pending action still require OBS to be connected first.
fn restart_obs_enabled(install: &PluginInstallView, obs: &ObsState) -> bool {
    if !restart_obs_visible(install) {
        return false;
    }
    if obs.connected && (obs.streaming || obs.recording) {
        return false;
    }
    if install.pending.is_some() {
        true
    } else {
        obs.connected
    }
}

/// Help text/tooltip explaining what the restart button will do or why it is blocked.
fn restart_obs_help(install: &PluginInstallView, obs: &ObsState) -> String {
    if obs.connected && (obs.streaming || obs.recording) {
        "OBS is streaming or recording \u{2014} the restart is deferred until it is safe"
            .to_string()
    } else if !obs.connected {
        if install.pending.is_some() {
            "OBS is offline \u{2014} applies the pending plugin change now (with elevation if needed) and starts OBS if required".to_string()
        } else {
            "OBS is offline \u{2014} connect to OBS first, then restart it to finish the plugin update".to_string()
        }
    } else {
        "Gracefully close OBS, finish the pending plugin action, and relaunch OBS (never forced)"
            .to_string()
    }
}

/// Uninstall stays available while plugin files may be installed: it is disabled while working
/// and when no target is present and no plugin action is pending.
fn uninstall_enabled(install: &PluginInstallView) -> bool {
    if install.state == PluginInstallState::Working {
        return false;
    }
    install.targets.iter().any(|t| t.present) || install.pending.is_some()
}

/// True when the chosen/persisted OBS folder was rejected (production view exposes the raw
/// path with `Error` and an `"Invalid OBS folder: …"` detail).
fn invalid_selected_folder(install: &PluginInstallView) -> bool {
    install.state == PluginInstallState::Error
        && install.selected_obs_path.is_some()
        && install
            .detail
            .as_deref()
            .is_some_and(|d| d.starts_with("Invalid OBS folder:"))
}

/// Tooltip for the Uninstall button: explains why it is unavailable in each disabled case.
fn uninstall_help(install: &PluginInstallView) -> String {
    if install.state == PluginInstallState::Working {
        "Uninstall is unavailable while a plugin install or update is running".to_string()
    } else if uninstall_enabled(install) {
        "Remove the Obs Music Manager OBS plugin files from the active OBS target folder (installed ProgramData or portable folder) and legacy plugin copies (asks for confirmation first). OBS scenes, sources and config are untouched.".to_string()
    } else {
        "No installed plugin files found to remove".to_string()
    }
}

/// The manual Install / Upgrade button is disabled while working, when the selected OBS
/// folder is invalid, when no OBS installation is known, and for states where the worker would
/// refuse or no-op (incompatible/newer plugin or unsupported OBS). Everything else stays
/// clickable so the worker can install or repair.
fn install_button_enabled(install: &PluginInstallView) -> bool {
    if install.state == PluginInstallState::Working {
        return false;
    }
    if invalid_selected_folder(install) {
        return false;
    }
    if install.obs.is_empty() {
        return false;
    }
    !matches!(
        install.state,
        PluginInstallState::Incompatible
            | PluginInstallState::NewerCompatible
            | PluginInstallState::UnsupportedObs
    )
}

/// Tooltip for the Install / Upgrade button: explains the action when enabled and the exact
/// reason when disabled.
fn install_button_help(install: &PluginInstallView) -> String {
    if install.state == PluginInstallState::Working {
        return "Install or upgrade is already running\u{2026}".to_string();
    }
    if invalid_selected_folder(install) {
        return "Use automatic discovery or choose a valid OBS folder first".to_string();
    }
    if install.obs.is_empty() {
        return "OBS not found \u{2014} choose your OBS folder first, or install OBS 33 or newer"
            .to_string();
    }
    match install.state {
        PluginInstallState::Incompatible => {
            "The installed plugin is incompatible; update the app instead of reinstalling the plugin"
                .to_string()
        }
        PluginInstallState::NewerCompatible => {
            "The installed plugin is newer and protocol compatible \u{2014} no update is needed"
                .to_string()
        }
        PluginInstallState::UnsupportedObs => {
            "OBS 33 or newer is required to install the plugin".to_string()
        }
        _ => format!(
            "Install or upgrade the bundled plugin v{} into the OBS plugin folder (ProgramData for regular OBS, or <OBS folder>\\plugins for portable OBS). Windows may ask for administrator permission (UAC). Connected OBS is restarted only when idle; while streaming or recording the update is deferred. Nothing is installed automatically and other plugins are never touched.",
            install.bundled_plugin_version
        ),
    }
}

/// Inline note next to the Install / Upgrade and Restart actions. Depends on the install state,
/// whether the Install button is actionable, and any pending action, so it never promises a
/// close/reopen when the button is disabled or blames Install for a pending action. Returns
/// `None` when the state row/detail already says everything (current, working, incompatible,
/// newer compatible, unsupported OBS) or no OBS installation is known.
fn invalid_obs_folder_hint(install: &PluginInstallView) -> Option<(String, StatusTone)> {
    if install.state == PluginInstallState::Working {
        return None;
    }
    if invalid_selected_folder(install) {
        return Some((
            "Use automatic discovery or choose a valid OBS folder first.".to_string(),
            StatusTone::Warn,
        ));
    }
    None
}

fn install_obs_note(install: &PluginInstallView, obs: &ObsState) -> Option<(String, StatusTone)> {
    if install.state == PluginInstallState::Working {
        return None;
    }
    if let Some(hint) = invalid_obs_folder_hint(install) {
        return Some(hint);
    }
    let obs_running = obs.connected || install.obs.iter().any(|o| o.running);
    let mode = if obs.streaming && obs.recording {
        Some("streaming and recording")
    } else if obs.streaming {
        Some("streaming")
    } else if obs.recording {
        Some("recording")
    } else {
        None
    };

    // Elevation is blocked until an explicit click (never auto-applied on startup/OBS exit).
    if install.state == PluginInstallState::NeedsElevation {
        let note = match install.pending {
            Some(PendingPluginAction::Uninstall) => {
                "Administrator permission is required to remove the plugin \u{2014} click Uninstall plugin to retry with elevation (or Restart OBS now if enabled)."
            }
            Some(PendingPluginAction::Install) | Some(PendingPluginAction::Upgrade) => {
                "Administrator permission is required \u{2014} click Install / Upgrade plugin for OBS or Restart OBS now to retry with elevation."
            }
            None => {
                "Administrator permission is required \u{2014} retry the action you clicked (Install / Upgrade plugin for OBS or Uninstall plugin) and accept the UAC prompt."
            }
        };
        return Some((note.to_string(), StatusTone::Warn));
    }

    // A pending action always has explicit Restart OBS now guidance (never "Install stages").
    // The pending row names the action, so the note only explains what happens to OBS.
    if install.pending.is_some() {
        let (note, tone) = if obs.connected && mode.is_some() {
            let mode = mode.unwrap_or("busy");
            (
                format!("OBS is {mode} \u{2014} deferred; press Restart OBS now when it is safe."),
                StatusTone::Warn,
            )
        } else if obs.connected {
            (
                "OBS is open and idle \u{2014} press Restart OBS now to close and reopen OBS."
                    .to_string(),
                StatusTone::Info,
            )
        } else if obs_running {
            (
                "OBS is running but not connected \u{2014} connect to OBS, then press Restart OBS now."
                    .to_string(),
                StatusTone::Info,
            )
        } else {
            (
                "OBS is offline \u{2014} it will finish when OBS next starts or exits; connect and press Restart OBS now if needed."
                    .to_string(),
                StatusTone::Info,
            )
        };
        return Some((note, tone));
    }

    // Disabled-by-state views already carry their guidance in the state row/detail; never
    // promise a close/reopen that the disabled Install button cannot perform.
    if matches!(
        install.state,
        PluginInstallState::Current
            | PluginInstallState::Working
            | PluginInstallState::NoHandshake
            | PluginInstallState::Incompatible
            | PluginInstallState::NewerCompatible
            | PluginInstallState::UnsupportedObs
    ) {
        return None;
    }

    if install.obs.is_empty() {
        return Some((
            "Choose an OBS folder (or install OBS 33 or newer) to enable Install / Upgrade."
                .to_string(),
            StatusTone::Info,
        ));
    }

    if !install_button_enabled(install) {
        return None;
    }

    // Restart-required states guide the explicit Restart OBS now button (shown for these
    // states even without a pending action).
    if matches!(
        install.state,
        PluginInstallState::RestartRequired | PluginInstallState::UpdateDeferred
    ) {
        let (note, tone) = if obs.connected && mode.is_some() {
            let mode = mode.unwrap_or("busy");
            (
                format!(
                    "OBS is {mode} \u{2014} the plugin update is deferred; press Restart OBS now when it is safe."
                ),
                StatusTone::Warn,
            )
        } else if obs.connected {
            (
                "OBS is open and idle \u{2014} press Restart OBS now to close and reopen OBS and finish the plugin update."
                    .to_string(),
                StatusTone::Info,
            )
        } else if obs_running {
            (
                "OBS is running but not connected \u{2014} connect to OBS, then press Restart OBS now to finish the plugin update."
                    .to_string(),
                StatusTone::Info,
            )
        } else {
            (
                "The plugin update is staged \u{2014} start OBS afterwards (or connect and press Restart OBS now) to finish it."
                    .to_string(),
                StatusTone::Info,
            )
        };
        return Some((note, tone));
    }

    // Actionable install/retry states: Missing, NoHandshake, Outdated, NeedsElevation (no
    // pending), Error with OBS present, Idle.
    let outcome = match install.state {
        PluginInstallState::Missing => "install the plugin files to disk",
        PluginInstallState::Outdated => "update the plugin files on disk",
        _ => "install or update the plugin files on disk",
    };
    let (note, tone) = if obs.connected && mode.is_some() {
        let mode = mode.unwrap_or("busy");
        (
            format!(
                "OBS is {mode} \u{2014} Install / Upgrade stages the plugin and defers the update until OBS is idle; press Restart OBS now when it is safe."
            ),
            StatusTone::Warn,
        )
    } else if obs.connected {
        (
            "OBS is open and idle \u{2014} Install / Upgrade will close and reopen OBS to load the plugin."
                .to_string(),
            StatusTone::Info,
        )
    } else if obs_running {
        (
            format!(
                "OBS is running but not connected \u{2014} Install / Upgrade will {outcome}; connect to OBS, then restart OBS to load the plugin."
            ),
            StatusTone::Info,
        )
    } else {
        (
            format!(
                "OBS is offline \u{2014} Install / Upgrade will {outcome}; start OBS afterwards to load the plugin."
            ),
            StatusTone::Info,
        )
    };
    Some((note, tone))
}

/// Title line for the install card; single source so a literal backslash can never creep back
/// into `"Bundled plugin v0.1.0"`.
fn plugin_install_title(bundled_version: &str) -> String {
    format!("Bundled plugin v{bundled_version} (GPL-2.0-or-later, protocol 1).")
}

/// True when the install detail row should be shown. RestartRequired/UpdateDeferred with a
/// pending action suppress the detail because it duplicates the state label and inline note.
fn install_detail_visible(install: &PluginInstallView) -> bool {
    let duplicates_pending = install.pending.is_some()
        && matches!(
            install.state,
            PluginInstallState::RestartRequired | PluginInstallState::UpdateDeferred
        );
    !duplicates_pending
        && install
            .detail
            .as_deref()
            .map(str::trim)
            .is_some_and(|d| !d.is_empty())
}

/// One of the five sections on the OBS tab, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObsTabSection {
    Status,
    Route,
    Link,
    Install,
    Fields,
}

/// Connected OBS keeps the F-01 route/link/install controls first; disconnected first-run puts
/// the connection fields right below the status card so host/port/password are visible early.
fn obs_tab_order(connected: bool) -> [ObsTabSection; 5] {
    if connected {
        [
            ObsTabSection::Status,
            ObsTabSection::Route,
            ObsTabSection::Link,
            ObsTabSection::Install,
            ObsTabSection::Fields,
        ]
    } else {
        [
            ObsTabSection::Status,
            ObsTabSection::Fields,
            ObsTabSection::Route,
            ObsTabSection::Link,
            ObsTabSection::Install,
        ]
    }
}

/// Compact settings card used on the OBS tab so the route, link and install controls stay in
/// the first viewport. Uses the same palette tokens as the standard settings card.
fn compact_card(p: &Pal) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .padding(Space::MD)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
}

fn route_slug(route: AudioRoute) -> &'static str {
    match route {
        AudioRoute::Cable => "cable",
        AudioRoute::ObsPlugin => "plugin",
    }
}

fn other_route(route: AudioRoute) -> AudioRoute {
    match route {
        AudioRoute::Cable => AudioRoute::ObsPlugin,
        AudioRoute::ObsPlugin => AudioRoute::Cable,
    }
}

const ROUTE_CABLE_LABEL: &str = "VB-Cable (default)";
const ROUTE_PLUGIN_LABEL: &str = "OBS plugin (direct)";

fn save_obs(s: &mut AppState, tx: &mut Tx) -> bool {
    let port_txt = s.obs_port.text.trim().to_string();
    let port = match port_txt.parse::<u16>() {
        Ok(0) | Err(_) => {
            toast_error(s, tx, "Port must be a number from 1 to 65535");
            return false;
        }
        Ok(p) => p,
    };
    let host = s.obs_host.text.trim().to_string();
    let password = s.obs_password.text.clone();
    let source = s.obs_source.text.trim().to_string();
    s.update_settings(move |st| {
        st.obs_host = host;
        st.obs_port = port;
        st.obs_password = password;
        st.obs_source_name = source;
    });
    true
}

fn apply_obs(s: &mut AppState, tx: &mut Tx) {
    if save_obs(s, tx) {
        toast(s, tx, "OBS settings saved");
    }
}

fn choose_obs_folder(_s: &mut AppState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Choose OBS folder".into(),
        confirm_label: Some("Use folder".into()),
        ..Default::default()
    };
    tx.open_folders(options, |s: &mut AppState, result, tx| match result {
        Ok(Some(folders)) if !folders.is_empty() => {
            let path = folders[0].to_string_lossy().into_owned();
            s.send(Command::SetObsInstallPath(Some(path)));
            toast_info(s, tx, "Checking OBS folder\u{2026}");
        }
        Ok(_) => {}
        Err(e) => toast_error(s, tx, format!("Folder dialog failed: {e}")),
    });
}

/// Folder picker / reset controls shared by the normal OBS block and the inline invalid-folder
/// remediation slot (keys stay unique because only one slot renders them at a time).
fn folder_actions_row(k: &Kit, has_selected: bool) -> El {
    let mut row_el = row()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .flex_wrap()
        .child(
            Button::new("Choose OBS folder\u{2026}")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::FOLDER)
                .help("Pick a portable or custom OBS folder that contains obs64.exe. The app validates the folder and remembers it as the plugin target.")
                .on_press(choose_obs_folder)
                .build(k)
                .key("obs-plugin-choose-folder"),
        );
    if has_selected {
        row_el = row_el.child(
            Button::new("Use automatic discovery")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .icon(&widgets::REFRESH)
                .help("Forget the chosen OBS folder and detect OBS automatically again")
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.send(Command::SetObsInstallPath(None));
                    toast_info(s, tx, "Using automatic OBS discovery\u{2026}");
                })
                .build(k)
                .key("obs-plugin-clear-folder"),
        );
    }
    row_el
}

/// Status callout for an install detail message (errors / UAC instructions stand out).
fn detail_callout(k: &Kit, p: &Pal, body: &str, tone: StatusTone) -> El {
    let ink = tone.text_color(p);
    let (fill, border, glyph) = match tone {
        StatusTone::Error => (p.red.alpha(0.10), p.red.alpha(0.6), &widgets::ERROR),
        StatusTone::Warn => (p.amber.alpha(0.10), p.amber.alpha(0.55), &widgets::WARNING),
        _ => (p.card, p.border_soft, &widgets::WARNING),
    };
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .items_start()
        .padding(Space::MD)
        .radius(Radius::MD)
        .fill(fill)
        .border(1.0, border)
        .child(el().mt(Space::XXS).child(icon(glyph, 14.0).color(ink)))
        .child(
            text(body.to_string())
                .key("obs-plugin-detail")
                .font(k.ty.small)
                .color(ink)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// One interactive radio row for the audio route (pointer press, Enter/Space activation via
/// `widgets::key_activate`, and arrow keys move between the two routes).
fn audio_route_row(
    k: &Kit,
    p: &Pal,
    route: AudioRoute,
    label: &'static str,
    desc: &'static str,
    active: bool,
) -> El {
    let row_el = row()
        .key(format!("obs-route-{}", route_slug(route)))
        .role("radio")
        .label(label)
        .checked(active)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .padding(Space::SM)
        .radius(Radius::LG)
        .fill(if active {
            p.selected_fill()
        } else {
            Color::TRANSPARENT
        })
        .border(1.0, if active { p.accent } else { p.border_soft })
        .hover(p.hover())
        .press(p.press())
        .on_press(move |s: &mut AppState| {
            s.set_audio_route(route);
        })
        .child(
            el().mt(Space::XXS)
                .size(Space::XL, Space::XL)
                .radius(Radius::PILL)
                .border(1.5, if active { p.accent } else { p.border })
                .center()
                .child(if active {
                    dot(p.accent, Space::MD)
                } else {
                    el()
                }),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(Space::XXS)
                .child(text(label).font(k.ty.ui_medium).color(p.text))
                .child(text(desc).font(k.ty.small).color(p.muted).wrap()),
        );
    let row_el = widgets::key_activate(row_el, move |s: &mut AppState, _tx: &mut Tx| {
        s.set_audio_route(route);
    });
    row_el.chain_on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
        match ev.key {
            Key::Down | Key::Right | Key::Up | Key::Left => {}
            _ => return false,
        }
        let next = other_route(route);
        s.set_audio_route(next);
        tx.focus(format!("obs-route-{}", route_slug(next)), true);
        true
    })
}

pub(super) fn tab_obs(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let st = s.settings();
    let obs = &snap.obs;
    let connected = obs.connected;
    let route = st.audio_route;
    let link = &snap.plugin_link;
    let install = &snap.plugin_install;
    let source_base = match s.obs_source.text.trim() {
        "" => "Scene Music",
        name => name,
    };
    let plugin_source_name = format!("{source_base} (Direct)");
    let setup_help = format!(
        "Save these OBS settings, then create or reuse the source for the selected audio route and add it to every scene (monitoring off). VB-Cable: Audio Input Capture \u{201c}Scene Music\u{201d} on CABLE Output. OBS plugin (direct): the \u{201c}{plugin_source_name}\u{201d} plugin source. Only the active route receives audio and the other route\u{2019}s source is left in place."
    );

    let status_line = if connected {
        if obs.version.is_empty() {
            "Connected to OBS".to_string()
        } else {
            // `obs.version` is the obs-websocket protocol version, not the OBS Studio version.
            format!("Connected to OBS (WebSocket {})", obs.version)
        }
    } else {
        "Not connected".to_string()
    };

    let mut status = compact_card(p).key("obs-status-card").child(
        row()
            .w_full()
            .gap(Space::MD)
            .center_y()
            .child(dot(if connected { p.accent } else { p.red }, 10.0))
            .child(
                text(status_line)
                    .key("obs-status")
                    .font(k.ty.ui_medium)
                    .color(if connected { p.text } else { p.red_text() }),
            )
            .child(el().grow(1.0))
            .child(
                Button::new("Reconnect")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .icon(&widgets::REFRESH)
                    .help("Save these OBS settings and reconnect now")
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if save_obs(s, tx) {
                            s.send(Command::ReconnectObs);
                            toast_info(s, tx, "Reconnecting to OBS\u{2026}");
                        }
                    })
                    .build(k)
                    .key("obs-reconnect"),
            )
            .child(
                Button::new("Refresh scenes")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help(if connected {
                        "Ask OBS for the current scene list"
                    } else {
                        "OBS is offline \u{2014} reconnect first"
                    })
                    .disabled(!connected)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if !s.snap().obs.connected {
                            return;
                        }
                        s.send(Command::RefreshObsScenes);
                        toast_info(s, tx, "Requested the scene list from OBS");
                    })
                    .build(k)
                    .key("obs-refresh-scenes"),
            )
            .child(
                Button::new("Set up OBS source")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .icon(&widgets::EXPAND)
                    .disabled(!connected)
                    .help(if connected {
                        setup_help
                    } else {
                        "OBS is offline \u{2014} reconnect first".to_string()
                    })
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if !s.snap().obs.connected {
                            return;
                        }
                        if save_obs(s, tx) {
                            s.send(Command::SetupObsSource);
                            toast_info(s, tx, "Setting up the OBS source\u{2026}");
                        }
                    })
                    .build(k)
                    .key("obs-setup-source"),
            ),
    );
    if let Some(msg) = &obs.setup_message {
        status = status.child(info_card(k, p, msg).key("obs-setup-message"));
    }
    if invalid_selected_folder(install) && !connected {
        status = status.child(
            text("Selected OBS folder is not valid \u{2014} choose a valid folder or use automatic discovery:")
                .font(k.ty.small)
                .color(p.red_text())
                .wrap(),
        );
        status = status.child(folder_actions_row(k, true));
    }
    if let Some(err) = &obs.error {
        status = status.child(
            text(format!("Last error: {err}"))
                .key("obs-error")
                .font(k.ty.small)
                .color(p.red_text())
                .wrap(),
        );
    }

    let fields = compact_card(p)
        .key("obs-fields-card")
        .child(
            row()
                .key("obs-host-port-row")
                .w_full()
                .gap(Space::LG)
                .items_start()
                .child(field_block(
                    k,
                    p,
                    "Host",
                    None,
                    TextInput::new(&s.obs_host)
                        .label("OBS WebSocket host")
                        .placeholder("127.0.0.1")
                        .width(None)
                        .on_edit(|s: &mut AppState| &mut s.obs_host)
                        .on_submit(apply_obs)
                        .build(k)
                        .key("obs-host"),
                ))
                .child(
                    col()
                        .gap(Space::XS)
                        .w(Widths::FIELD_PORT)
                        .shrink_by(0.0)
                        .child(text("Port").font(k.ty.small_medium).color(p.muted))
                        .child(
                            TextInput::new(&s.obs_port)
                                .label("OBS WebSocket port")
                                .placeholder("4455")
                                .width(Some(Widths::FIELD_PORT))
                                .on_edit(|s: &mut AppState| &mut s.obs_port)
                                .on_submit(apply_obs)
                                .build(k)
                                .key("obs-port"),
                        ),
                ),
        )
        .child(field_block(
            k,
            p,
            "Password",
            Some("Stored only in config/settings.json. Leave empty if the OBS server has no password."),
            TextInput::new(&s.obs_password)
                .label("OBS WebSocket password")
                .placeholder("OBS WebSocket password")
                .secure()
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.obs_password)
                .on_submit(apply_obs)
                .build(k)
                .key("obs-password")
                // Rune redacts fields inside secure nodes from headless trees, so name the
                // non-secure wrapper group as well for verifiable accessibility naming.
                .label("OBS WebSocket password"),
        ))
        .child(field_block(
            k,
            p,
            "Source name",
            Some("The Audio Input Capture source the app creates on the VB-Cable route, or the base name for the \u{201c}<name> (Direct)\u{201d} plugin source on the OBS plugin route."),
            TextInput::new(&s.obs_source)
                .label("OBS source name")
                .placeholder("Scene Music")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.obs_source)
                .on_submit(apply_obs)
                .build(k)
                .key("obs-source"),
        ))
        .child(
            row().key("obs-actions").w_full().gap(Space::MD).center_y().child(
                Button::new("Save OBS settings")
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .icon(&widgets::CHECK)
                    .help("Save the OBS connection fields above")
                    .on_press(apply_obs)
                    .build(k)
                    .key("obs-save"),
            ),
        );

    // Audio route: VB-Cable default vs explicit OBS plugin (direct). Optimistic overlay flips
    // the rows at once while the core persists and swaps the sink at the saved position.
    let route_card = compact_card(p)
        .key("obs-audio-route-card")
        .child(section_title(
            k,
            p,
            "Audio route",
            "Main playback audio. VB-Cable is the default; the OBS plugin route is explicit and never falls back automatically.",
        ))
        .child(
            col()
                .key("obs-audio-route-options")
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .child(audio_route_row(
                    k,
                    p,
                    AudioRoute::Cable,
                    ROUTE_CABLE_LABEL,
                    "Plays into the output device in Settings \u{2192} Audio (default: CABLE Input); OBS captures that cable with \u{201c}Scene Music\u{201d}.",
                    route == AudioRoute::Cable,
                ))
                .child(audio_route_row(
                    k,
                    p,
                    AudioRoute::ObsPlugin,
                    ROUTE_PLUGIN_LABEL,
                    "Sends 48 kHz stereo straight to the OBS source plugin over a local pipe; no cable or capture source needed.",
                    route == AudioRoute::ObsPlugin,
                )),
        );

    // Plugin link status + stats from the live pipe handshake.
    let link_summary = plugin_link_summary(
        link,
        &install.bundled_plugin_version,
        route,
        install.pending,
    );
    let mut link_card = compact_card(p)
        .key("obs-plugin-link-card")
        .child(section_title(
            k,
            p,
            "Plugin link status",
            "Live handshake and audio statistics from the OBS source plugin over its local pipe.",
        ))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(dot(link_summary.tone.dot_color(p), 10.0))
                .child(
                    text(link_summary.label.clone())
                        .key("obs-plugin-link-state")
                        .font(k.ty.ui_medium)
                        .color(link_summary.tone.text_color(p))
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    if let Some(detail) = &link_summary.detail {
        link_card = link_card.child(
            text(detail.clone())
                .key("obs-plugin-link-detail")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    }
    if let Some(stats) = &link.stats {
        link_card = link_card.child(
            text(plugin_stats_line(stats))
                .key("obs-plugin-link-stats")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    }

    // OBS plugin install/update block: detected OBS, manual install button, uninstall,
    // pending-action restart and inline validation/detail messages.
    let (install_label, install_tone) = plugin_install_summary(install.state);
    let working = install.state == PluginInstallState::Working;
    let mut install_card = compact_card(p)
        .key("obs-plugin-install-card")
        .child(section_title(
            k,
            p,
            "OBS plugin (direct audio)",
            &plugin_install_title(&install.bundled_plugin_version),
        ))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(if working {
                    Spinner::new().size(14.0).color(p.accent).build(k)
                } else {
                    dot(install_tone.dot_color(p), 10.0)
                })
                .child(
                    text(install_label)
                        .key("obs-plugin-state")
                        .font(k.ty.ui_medium)
                        .color(install_tone.text_color(p))
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(pill(
                    format!("bundled v{}", install.bundled_plugin_version),
                    p.card,
                    p.muted,
                    k.ty.small,
                )),
        );

    if install_detail_visible(install) {
        let detail = install.detail.as_deref().map(str::trim).unwrap_or_default();
        install_card = install_card.child(match install_detail_tone(install.state) {
            Some(tone) => detail_callout(k, p, detail, tone),
            None => text(detail.to_string())
                .key("obs-plugin-detail")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        });
    }

    if invalid_selected_folder(install) && connected {
        install_card = install_card.child(folder_actions_row(k, true));
    }

    // Secondary install details (targets, detected OBS, folder picker) sit below the actions
    // and notes so the primary Install button stays in the first viewport at 960×600.
    let mut extras = col().w_full().min_w(0.0).gap(Space::SM);

    if !install.targets.is_empty() {
        let mut targets = col()
            .key("obs-plugin-targets")
            .w_full()
            .min_w(0.0)
            .gap(Space::XXS);
        for (i, target) in install.targets.iter().enumerate() {
            let path = target.path.display().to_string();
            let mut info = if target.present {
                "present".to_string()
            } else {
                "missing".to_string()
            };
            if let Some(spoken) = target
                .spoken_version
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                info.push_str(&format!(", spoken v{spoken}"));
            }
            targets = targets.child(
                row()
                    .key(format!("obs-plugin-target-{i}"))
                    .w_full()
                    .min_w(0.0)
                    .gap(Space::SM)
                    .center_y()
                    .child(dot(if target.present { p.accent } else { p.faint }, 7.0))
                    .child(
                        text(path.clone())
                            .font(k.ty.small)
                            .color(p.muted)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0)
                            .help(path.clone()),
                    )
                    .child(
                        text(info)
                            .font(k.ty.small)
                            .color(if target.present { p.text } else { p.faint })
                            .nowrap(),
                    ),
            );
        }
        extras = extras.child(targets);
    }

    // Detected OBS installations + folder picker for portable/custom OBS.
    let mut obs_block = col()
        .key("obs-plugin-obs-list")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .child(
            text("Detected OBS installations")
                .font(k.ty.small_medium)
                .color(p.muted),
        );
    if install.obs.is_empty() {
        obs_block = obs_block.child(
            row()
                .key("obs-plugin-obs-empty")
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .child(icon(&widgets::WARNING, 14.0).color(p.amber))
                .child(
                    text("OBS not found. Install OBS 33 or newer, or choose your portable OBS folder below.")
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    } else {
        for (i, found) in install.obs.iter().enumerate() {
            let path = found.path.display().to_string();
            let version = if found.version.trim().is_empty() {
                "version unknown".to_string()
            } else {
                format!("v{}", found.version.trim())
            };
            let kind_label = match found.kind {
                ObsKind::Regular => "Installed",
                ObsKind::Portable => "Portable",
            };
            let mut obs_row = row()
                .key(format!("obs-plugin-obs-row-{i}"))
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .child(dot(if found.running { p.accent } else { p.faint }, 7.0))
                .child(
                    text(path.clone())
                        .font(k.ty.small)
                        .color(p.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .help(path.clone()),
                )
                .child(text(version).font(k.ty.small).color(p.muted).nowrap())
                .child(pill(kind_label, p.card, p.muted, k.ty.small));
            if found.running {
                obs_row =
                    obs_row.child(pill("Running", p.accent_soft, p.accent_text(), k.ty.small));
            }
            obs_block = obs_block.child(obs_row);
        }
    }
    let selected_obs = install
        .selected_obs_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let selected_obs_invalid = install.state == PluginInstallState::Error
        && selected_obs.is_some()
        && install
            .detail
            .as_deref()
            .is_some_and(|d| d.starts_with("Invalid OBS folder:"));
    if let Some(selected) = selected_obs {
        obs_block = obs_block.child(
            text(format!(
                "Selected OBS folder: {selected}{}",
                if selected_obs_invalid {
                    " (not valid)"
                } else {
                    ""
                }
            ))
            .key("obs-plugin-selected-obs")
            .font(k.ty.small)
            .color(if selected_obs_invalid {
                p.red_text()
            } else {
                p.muted
            })
            .wrap(),
        );
    }
    if !invalid_selected_folder(install) {
        obs_block = obs_block.child(folder_actions_row(k, selected_obs.is_some()));
    }
    extras = extras.child(obs_block);

    // Manual actions: the Install / Upgrade button is the ONLY install/update trigger.
    let can_install = install_button_enabled(install);
    let install_help = install_button_help(install);
    let can_uninstall = uninstall_enabled(install);
    let uninstall_help = uninstall_help(install);
    let mut actions = row()
        .key("obs-plugin-actions")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .flex_wrap()
        .child(
            Button::new("Install / Upgrade plugin for OBS")
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .icon(&widgets::IMPORT)
                .disabled(!can_install)
                .help(install_help)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.send(Command::InstallOrUpdatePlugin);
                    toast_info(
                        s,
                        tx,
                        "Installing / updating the OBS plugin\u{2026} OBS may restart.",
                    );
                })
                .build(k)
                .key("obs-plugin-install"),
        )
        .child(
            Button::new("Uninstall plugin")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::TRASH)
                .disabled(!can_uninstall)
                .help(uninstall_help)
                .on_press(|s: &mut AppState| {
                    s.confirm = Some(Confirm::UninstallPlugin);
                })
                .build(k)
                .key("obs-plugin-uninstall"),
        );
    if restart_obs_visible(install) {
        let can_restart = restart_obs_enabled(install, obs);
        actions = actions.child(
            Button::new("Restart OBS now")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .icon(&widgets::REFRESH)
                .disabled(!can_restart)
                .help(restart_obs_help(install, obs))
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.send(Command::RestartObsForPlugin);
                    toast_info(s, tx, "Restarting OBS to finish the plugin update\u{2026}");
                })
                .build(k)
                .key("obs-plugin-restart-obs"),
        );
    }
    install_card = install_card.child(actions);

    if let Some((obs_note, note_tone)) = install_obs_note(install, obs) {
        let note_lead = if note_tone == StatusTone::Warn {
            el().child(icon(&widgets::WARNING, 14.0).color(p.amber))
        } else {
            dot(p.faint, 7.0)
        };
        install_card = install_card.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .child(note_lead)
                .child(
                    text(obs_note)
                        .key("obs-plugin-obs-note")
                        .font(k.ty.small)
                        .color(if note_tone == StatusTone::Warn {
                            p.amber_text()
                        } else {
                            p.muted
                        })
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    if let Some(pending) = install.pending {
        install_card = install_card.child(
            row()
                .key("obs-plugin-pending")
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .child(icon(&widgets::WARNING, 14.0).color(p.amber))
                .child(
                    text(format!("Pending: {}", pending_action_label(pending)))
                        .font(k.ty.small)
                        .color(p.amber_text())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    install_card = install_card.child(extras);

    let mut out = col().key("settings-obs").w_full().gap(Space::LG).child(
        row()
            .w_full()
            .center_y()
            .child(text("OBS Studio").font(heading_style(k)).color(p.text)),
    );
    let mut status = Some(status);
    let mut route_card = Some(route_card);
    let mut link_card = Some(link_card);
    let mut install_card = Some(install_card);
    let mut fields = Some(fields);
    for section in obs_tab_order(connected) {
        let part = match section {
            ObsTabSection::Status => status.take(),
            ObsTabSection::Route => route_card.take(),
            ObsTabSection::Link => link_card.take(),
            ObsTabSection::Install => install_card.take(),
            ObsTabSection::Fields => fields.take(),
        };
        if let Some(part) = part {
            out = out.child(part);
        }
    }

    out.child(note_card(
        k,
        p,
        "How to connect OBS",
        "In OBS open Tools \u{2192} WebSocket Server Settings, enable \u{201c}WebSocket Server\u{201d} (port 4455) and set a password, then enter the same values above. After connecting, choose an audio route and press \u{201c}Set up OBS source\u{201d}: on VB-Cable it creates (or reuses) the Audio Input Capture source named \u{201c}Scene Music\u{201d} on the VB-Audio CABLE Output endpoint; on the OBS plugin (direct) route it creates (or reuses) the plugin source \u{201c}Scene Music (Direct)\u{201d}. Either source is set to monitoring off and added to every scene so music never stops on a scene switch, and the other route\u{2019}s source is left in place.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::PluginInstallState::*;
    use crate::api::PluginLinkState;

    const ALL_INSTALL_STATES: [PluginInstallState; 13] = [
        Idle,
        Working,
        Missing,
        NoHandshake,
        Current,
        Outdated,
        NewerCompatible,
        Incompatible,
        RestartRequired,
        UpdateDeferred,
        NeedsElevation,
        UnsupportedObs,
        Error,
    ];

    fn link(state: PluginLinkState) -> PluginLinkView {
        PluginLinkView {
            state,
            ..Default::default()
        }
    }

    fn summary_for(state: PluginInstallState) -> (&'static str, StatusTone) {
        plugin_install_summary(state)
    }

    #[test]
    fn every_install_state_has_a_non_empty_label_and_tone() {
        for state in ALL_INSTALL_STATES {
            let (label, _tone) = summary_for(state);
            assert!(!label.trim().is_empty(), "empty label for {state:?}");
        }
        assert_eq!(summary_for(Current).1, StatusTone::Ok);
        assert_eq!(summary_for(NewerCompatible).1, StatusTone::Ok);
        assert_eq!(summary_for(Error).1, StatusTone::Error);
        assert_eq!(summary_for(UnsupportedObs).1, StatusTone::Error);
        assert_eq!(summary_for(Incompatible).1, StatusTone::Error);
        assert_eq!(summary_for(Missing).1, StatusTone::Warn);
        assert_eq!(summary_for(NeedsElevation).1, StatusTone::Warn);
        assert_eq!(summary_for(UpdateDeferred).1, StatusTone::Warn);
        assert_eq!(summary_for(RestartRequired).1, StatusTone::Warn);
        assert_eq!(summary_for(Working).1, StatusTone::Info);
        assert_eq!(summary_for(Idle).1, StatusTone::Info);
        // Manual-only wording stays honest: restart/elevation states name OBS/UAC.
        assert!(summary_for(RestartRequired).0.contains("Restart OBS"));
        assert!(summary_for(NeedsElevation).0.contains("UAC"));
        assert!(summary_for(UpdateDeferred)
            .0
            .contains("streaming or recording"));
        assert!(summary_for(UnsupportedObs).0.contains("33"));
    }

    #[test]
    fn install_detail_callout_tones_match_state_severity() {
        assert_eq!(install_detail_tone(Error), Some(StatusTone::Error));
        assert_eq!(install_detail_tone(UnsupportedObs), Some(StatusTone::Error));
        assert_eq!(install_detail_tone(Incompatible), Some(StatusTone::Error));
        assert_eq!(install_detail_tone(NeedsElevation), Some(StatusTone::Warn));
        assert_eq!(install_detail_tone(UpdateDeferred), Some(StatusTone::Warn));
        assert_eq!(install_detail_tone(Current), None);
        assert_eq!(install_detail_tone(Missing), None);
        assert_eq!(install_detail_tone(RestartRequired), None);
    }

    #[test]
    fn link_summary_uses_engine_version_policy() {
        // Prerelease is older per SemVer (engine policy); leading `v` is not a valid SemVer
        // string and is reported as incompatible rather than silently normalised.
        let mut pre = link(PluginLinkState::Connected);
        pre.plugin_version = Some("0.1.0-beta".into());
        pre.protocol = Some(1);
        let summary = plugin_link_summary(&pre, "0.1.0", AudioRoute::Cable, None);
        assert!(summary.label.contains("older than v0.1.0"));
        assert!(summary.label.contains("upgrade available"));
        assert_eq!(summary.tone, StatusTone::Warn);

        let mut leading_v = link(PluginLinkState::Connected);
        leading_v.plugin_version = Some("v0.1.0".into());
        leading_v.protocol = Some(1);
        let summary = plugin_link_summary(&leading_v, "0.1.0", AudioRoute::Cable, None);
        assert!(summary
            .label
            .contains("Plugin reports an unrecognised version"));
        assert!(summary.label.contains("reinstall or update the plugin"));
        assert!(!summary.label.contains("update the app"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut build = link(PluginLinkState::Connected);
        build.plugin_version = Some("0.1.0+abc".into());
        build.protocol = Some(1);
        let summary = plugin_link_summary(&build, "0.1.0", AudioRoute::Cable, None);
        assert_eq!(
            summary.label,
            "Plugin connected (v0.1.0+abc) \u{2014} app audio route is VB-Cable"
        );
        assert!(matches!(
            compare_spoken_version(1, "0.1.0-beta"),
            Compatibility::Outdated
        ));
        assert!(matches!(
            compare_spoken_version(2, "0.1.0"),
            Compatibility::Incompatible(_)
        ));
    }

    #[test]
    fn install_title_and_detail_visibility() {
        let title = plugin_install_title("0.1.0");
        assert_eq!(
            title,
            "Bundled plugin v0.1.0 (GPL-2.0-or-later, protocol 1)."
        );
        assert!(!title.contains('\\'));

        let pending_restart = PluginInstallView {
            state: RestartRequired,
            detail: Some("Restart OBS to finish the plugin update.".into()),
            pending: Some(PendingPluginAction::Upgrade),
            ..Default::default()
        };
        assert!(!install_detail_visible(&pending_restart));
        let pending_deferred = PluginInstallView {
            state: UpdateDeferred,
            detail: Some("OBS is streaming or recording; deferred.".into()),
            pending: Some(PendingPluginAction::Install),
            ..Default::default()
        };
        assert!(!install_detail_visible(&pending_deferred));
        let outdated = PluginInstallView {
            state: Outdated,
            detail: Some("Older than bundled.".into()),
            pending: Some(PendingPluginAction::Upgrade),
            ..Default::default()
        };
        assert!(install_detail_visible(&outdated));
        let no_detail = PluginInstallView {
            state: Current,
            detail: None,
            ..Default::default()
        };
        assert!(!install_detail_visible(&no_detail));
    }

    #[test]
    fn obs_tab_order_puts_fields_first_when_disconnected() {
        assert_eq!(
            obs_tab_order(true),
            [
                ObsTabSection::Status,
                ObsTabSection::Route,
                ObsTabSection::Link,
                ObsTabSection::Install,
                ObsTabSection::Fields,
            ]
        );
        assert_eq!(
            obs_tab_order(false),
            [
                ObsTabSection::Status,
                ObsTabSection::Fields,
                ObsTabSection::Route,
                ObsTabSection::Link,
                ObsTabSection::Install,
            ]
        );
    }

    #[test]
    fn link_summary_reports_listening_and_route_context() {
        let listening = plugin_link_summary(
            &link(PluginLinkState::Listening),
            "0.1.0",
            AudioRoute::Cable,
            None,
        );
        assert_eq!(listening.label, "Waiting for OBS plugin");
        assert_eq!(listening.tone, StatusTone::Info);
        assert!(listening.detail.unwrap().contains("VB-Cable"));

        let listening_plugin = plugin_link_summary(
            &link(PluginLinkState::Listening),
            "0.1.0",
            AudioRoute::ObsPlugin,
            None,
        );
        assert_eq!(listening_plugin.label, "Waiting for OBS plugin");
        let detail = listening_plugin.detail.unwrap();
        assert!(detail.contains("Install / upgrade"));
        assert!(detail.contains("Set up OBS source"));
        assert!(detail.contains("already installed"));

        let mut connected = link(PluginLinkState::Connected);
        connected.plugin_version = Some("0.1.0".into());
        connected.protocol = Some(1);
        let cable = plugin_link_summary(&connected, "0.1.0", AudioRoute::Cable, None);
        assert_eq!(
            cable.label,
            "Plugin connected (v0.1.0) \u{2014} app audio route is VB-Cable"
        );
        assert_eq!(cable.tone, StatusTone::Ok);
        let plugin = plugin_link_summary(&connected, "0.1.0", AudioRoute::ObsPlugin, None);
        assert_eq!(
            plugin.label,
            "Plugin connected (v0.1.0) \u{2014} audio route: OBS plugin (direct)"
        );
    }

    #[test]
    fn link_summary_compares_spoken_version_and_protocol() {
        let mut older = link(PluginLinkState::Connected);
        older.plugin_version = Some("0.0.9".into());
        older.protocol = Some(1);
        let summary = plugin_link_summary(&older, "0.1.0", AudioRoute::Cable, None);
        assert!(summary.label.contains("Plugin v0.0.9 is older than v0.1.0"));
        assert!(summary.label.contains("upgrade available"));
        assert!(!summary.label.contains("restart OBS"));
        assert_eq!(summary.tone, StatusTone::Warn);

        let staged = plugin_link_summary(
            &older,
            "0.1.0",
            AudioRoute::ObsPlugin,
            Some(PendingPluginAction::Upgrade),
        );
        assert!(staged.label.contains("upgrade staged"));
        assert!(!staged.label.contains("restart OBS"));
        assert_eq!(staged.tone, StatusTone::Warn);

        let mut newer = link(PluginLinkState::Connected);
        newer.plugin_version = Some("0.2.0".into());
        newer.protocol = Some(1);
        let summary = plugin_link_summary(&newer, "0.1.0", AudioRoute::Cable, None);
        assert!(summary
            .label
            .contains("Plugin v0.2.0 is newer than v0.1.0 (protocol compatible)"));
        assert_eq!(summary.tone, StatusTone::Ok);

        let mut wrong_protocol = link(PluginLinkState::Connected);
        wrong_protocol.plugin_version = Some("0.1.0".into());
        wrong_protocol.protocol = Some(2);
        let summary = plugin_link_summary(&wrong_protocol, "0.1.0", AudioRoute::Cable, None);
        assert_eq!(
            summary.label,
            "Plugin protocol 2 is incompatible \u{2014} update the app"
        );
        assert_eq!(summary.tone, StatusTone::Error);

        let mut incompatible = link(PluginLinkState::Incompatible);
        incompatible.protocol = Some(3);
        let summary = plugin_link_summary(&incompatible, "0.1.0", AudioRoute::ObsPlugin, None);
        assert!(summary.label.contains("Plugin protocol 3 is incompatible"));
        assert!(summary.label.contains("update the app"));
        assert!(!summary.label.to_lowercase().contains("downgrade"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut error = link(PluginLinkState::Error);
        error.detail = Some("pipe busy".into());
        let summary = plugin_link_summary(&error, "0.1.0", AudioRoute::Cable, None);
        assert_eq!(summary.label, "Plugin link error: pipe busy");
        assert_eq!(summary.tone, StatusTone::Error);

        let summary = plugin_link_summary(
            &link(PluginLinkState::Error),
            "0.1.0",
            AudioRoute::Cable,
            None,
        );
        assert_eq!(summary.label, "Plugin link error: unknown error");
    }

    #[test]
    fn stats_line_reports_counts() {
        let stats = PluginStats {
            buffered_packets: 3,
            capacity: 8,
            underruns: 1,
            overflows: 2,
            plugin_flags: 0,
            packets_sent: 1234,
            packets_dropped: 5,
            streaming: true,
            route: AudioRoute::ObsPlugin,
        };
        let line = plugin_stats_line(&stats);
        assert!(line.contains("Buffered 3 / 8 packets"));
        assert!(line.contains("underruns 1"));
        assert!(line.contains("overflows 2"));
        assert!(line.contains("sent 1234"));
        assert!(line.contains("dropped 5"));
    }

    #[test]
    fn restart_button_visibility_and_guard() {
        let mut install = PluginInstallView::default();
        assert!(!restart_obs_visible(&install));
        assert!(!restart_obs_enabled(&install, &ObsState::default()));

        install.state = RestartRequired;
        assert!(restart_obs_visible(&install));
        let mut obs = ObsState {
            connected: true,
            ..Default::default()
        };
        assert!(restart_obs_enabled(&install, &obs));
        assert!(restart_obs_help(&install, &obs).contains("Gracefully close OBS"));

        obs.streaming = true;
        assert!(!restart_obs_enabled(&install, &obs));
        assert!(restart_obs_help(&install, &obs).contains("streaming or recording"));

        obs.streaming = false;
        obs.recording = true;
        assert!(!restart_obs_enabled(&install, &obs));
        assert!(restart_obs_help(&install, &obs).contains("streaming or recording"));

        obs.recording = false;
        obs.connected = false;
        assert!(!restart_obs_enabled(&install, &obs));
        assert!(restart_obs_help(&install, &obs).contains("offline"));

        // Pending action alone also shows the button; enabled even with OBS offline because the
        // worker can apply/complete the pending change (with elevation if needed).
        let pending = PluginInstallView {
            state: Current,
            pending: Some(PendingPluginAction::Upgrade),
            ..Default::default()
        };
        assert!(restart_obs_visible(&pending));
        let idle_obs = ObsState {
            connected: true,
            ..Default::default()
        };
        assert!(restart_obs_enabled(&pending, &idle_obs));
        let offline_obs = ObsState::default();
        assert!(restart_obs_enabled(&pending, &offline_obs));
        let offline_help = restart_obs_help(&pending, &offline_obs);
        assert!(offline_help.contains("offline"));
        assert!(offline_help.contains("pending plugin change"));
        assert!(offline_help.contains("elevation"));

        // Blocked while OBS is streaming/recording, even with a pending action.
        let streaming_obs = ObsState {
            connected: true,
            streaming: true,
            ..Default::default()
        };
        assert!(!restart_obs_enabled(&pending, &streaming_obs));
        let recording_obs = ObsState {
            connected: true,
            recording: true,
            ..Default::default()
        };
        assert!(!restart_obs_enabled(&pending, &recording_obs));

        // Working hides the restart button even with a pending action.
        let working_pending = PluginInstallView {
            state: Working,
            pending: Some(PendingPluginAction::Upgrade),
            ..Default::default()
        };
        assert!(!restart_obs_visible(&working_pending));
        assert!(!restart_obs_enabled(&working_pending, &idle_obs));
        assert!(!restart_obs_enabled(&working_pending, &offline_obs));

        let deferred = PluginInstallView {
            state: UpdateDeferred,
            ..Default::default()
        };
        assert!(restart_obs_visible(&deferred));
        assert!(!restart_obs_enabled(&deferred, &streaming_obs));
        // No pending action: offline stays disabled with the connect-first tooltip.
        assert!(!restart_obs_enabled(&deferred, &offline_obs));
    }

    #[test]
    fn uninstall_is_enabled_only_with_present_target_or_pending_action() {
        let mut install = PluginInstallView::default();
        assert!(!uninstall_enabled(&install));
        assert!(uninstall_help(&install).contains("No installed plugin files found to remove"));

        install.state = Missing;
        assert!(!uninstall_enabled(&install));

        install.state = UnsupportedObs;
        assert!(!uninstall_enabled(&install));

        // No present target and no pending action stays disabled even for installed states.
        install.state = Current;
        assert!(!uninstall_enabled(&install));

        install.state = Missing;
        install.targets = vec![crate::api::PluginTargetView {
            path: "C:/ProgramData/obs-studio/plugins/obs-music-manager".into(),
            present: true,
            spoken_version: None,
        }];
        assert!(uninstall_enabled(&install));
        assert!(uninstall_help(&install).contains("Remove the Obs Music Manager"));

        // A present ProgramData target keeps Uninstall enabled even with no discovered OBS list.
        install.obs.clear();
        assert!(uninstall_enabled(&install));

        install.state = Current;
        assert!(uninstall_enabled(&install));

        install.state = Working;
        assert!(!uninstall_enabled(&install));
        assert!(uninstall_help(&install)
            .contains("Uninstall is unavailable while a plugin install or update is running"));

        install.targets.clear();
        install.state = Current;
        install.pending = Some(PendingPluginAction::Uninstall);
        assert!(uninstall_enabled(&install));

        install.pending = Some(PendingPluginAction::Upgrade);
        assert!(uninstall_enabled(&install));
    }

    fn install_with_obs(state: PluginInstallState) -> PluginInstallView {
        PluginInstallView {
            obs: vec![crate::api::ObsInstallView {
                running: true,
                ..Default::default()
            }],
            state,
            ..Default::default()
        }
    }

    #[test]
    fn install_button_is_disabled_for_unsupported_or_no_obs_states() {
        for state in ALL_INSTALL_STATES {
            let install = install_with_obs(state);
            let expected = !matches!(
                state,
                Working | Incompatible | NewerCompatible | UnsupportedObs
            );
            assert_eq!(install_button_enabled(&install), expected, "{state:?}");
        }

        let mut no_obs = install_with_obs(Missing);
        no_obs.obs.clear();
        assert!(!install_button_enabled(&no_obs));
        assert!(install_button_help(&no_obs).contains("OBS not found"));

        for (state, needle) in [
            (Incompatible, "update the app"),
            (NewerCompatible, "no update is needed"),
            (UnsupportedObs, "OBS 33 or newer"),
            (Working, "already running"),
        ] {
            let install = install_with_obs(state);
            assert!(
                install_button_help(&install).contains(needle),
                "{state:?}: {}",
                install_button_help(&install)
            );
        }
        let enabled = install_with_obs(Missing);
        let help = install_button_help(&enabled);
        assert!(help.contains("v0.1.0"));
        assert!(help.contains("Nothing is installed automatically"));

        // Invalid chosen folder disables Install even when OBS is present.
        let mut invalid = install_with_obs(Error);
        invalid.selected_obs_path = Some(r"D:\Games\OBS".into());
        invalid.detail = Some(
            "Invalid OBS folder: D:\\Games\\OBS \u{2014} No obs64.exe found in D:\\Games\\OBS"
                .into(),
        );
        assert!(invalid_selected_folder(&invalid));
        assert!(!install_button_enabled(&invalid));
        assert!(install_button_help(&invalid)
            .contains("Use automatic discovery or choose a valid OBS folder first"));
    }

    #[test]
    fn obs_note_reports_actionable_states_only() {
        let idle = ObsState {
            connected: true,
            ..Default::default()
        };
        let streaming = ObsState {
            connected: true,
            streaming: true,
            ..Default::default()
        };
        let recording = ObsState {
            connected: true,
            recording: true,
            ..Default::default()
        };
        let not_connected = ObsState::default();

        // Actionable Missing: idle closes/reopens OBS, streaming/recording stage + defer.
        let missing = install_with_obs(Missing);
        let (note, tone) = install_obs_note(&missing, &idle).expect("missing idle note");
        assert!(note.contains("open and idle"));
        assert!(note.contains("close and reopen OBS"));
        assert_eq!(tone, StatusTone::Info);

        let (note, tone) = install_obs_note(&missing, &streaming).expect("missing streaming note");
        assert!(note.contains("OBS is streaming"));
        assert!(note.contains("stages the plugin"));
        assert!(note.contains("defers"));
        assert!(note.contains("Restart OBS now"));
        assert_eq!(tone, StatusTone::Warn);

        let (note, tone) = install_obs_note(&missing, &recording).expect("missing recording note");
        assert!(note.contains("OBS is recording"));
        assert!(note.contains("defers"));
        assert_eq!(tone, StatusTone::Warn);

        let both = ObsState {
            connected: true,
            streaming: true,
            recording: true,
            ..Default::default()
        };
        let (note, _) = install_obs_note(&missing, &both).expect("missing both note");
        assert!(note.contains("streaming and recording"));

        // Not connected / offline + Missing: files WILL be installed to disk, start OBS later.
        let (note, tone) =
            install_obs_note(&missing, &not_connected).expect("running not connected");
        assert!(note.contains("running but not connected"));
        assert!(note.contains("will install the plugin files to disk"));
        assert!(note.contains("connect to OBS"));
        assert_eq!(tone, StatusTone::Info);

        let mut offline_install = missing.clone();
        offline_install.obs[0].running = false;
        let (note, tone) =
            install_obs_note(&offline_install, &not_connected).expect("offline note");
        assert!(note.contains("OBS is offline"));
        assert!(note.contains("will install the plugin files to disk"));
        assert!(note.contains("start OBS afterwards"));
        assert!(!note.contains("installed on disk"));
        assert_eq!(tone, StatusTone::Info);

        // Outdated offline wording updates instead of installing.
        let mut outdated_offline = install_with_obs(Outdated);
        outdated_offline.obs[0].running = false;
        let (note, _) =
            install_obs_note(&outdated_offline, &not_connected).expect("outdated offline");
        assert!(note.contains("update the plugin files on disk"));
        assert!(note.contains("start OBS afterwards"));

        // Restart-required states without pending guide the explicit Restart OBS now button.
        let restart = install_with_obs(RestartRequired);
        let (note, _) = install_obs_note(&restart, &idle).expect("restart idle note");
        assert!(note.contains("Restart OBS now"));
        assert!(note.contains("close and reopen OBS"));
        let deferred = install_with_obs(UpdateDeferred);
        let (note, tone) = install_obs_note(&deferred, &streaming).expect("deferred streaming");
        assert!(note.contains("OBS is streaming"));
        assert!(note.contains("deferred"));
        assert!(note.contains("Restart OBS now"));
        assert_eq!(tone, StatusTone::Warn);

        // NeedsElevation is action-aware: generic wording without a pending action names both
        // retry buttons; never auto-finishes on startup/OBS exit.
        let elevation = install_with_obs(NeedsElevation);
        let (note, tone) = install_obs_note(&elevation, &idle).expect("elevation idle");
        assert!(note.contains("retry the action you clicked"));
        assert!(note.contains("Install / Upgrade plugin for OBS"));
        assert!(note.contains("Uninstall plugin"));
        assert_eq!(tone, StatusTone::Warn);
        let error_with_obs = install_with_obs(Error);
        assert!(install_obs_note(&error_with_obs, &idle)
            .expect("error idle")
            .0
            .contains("close and reopen OBS"));

        let mut elevation_pending = install_with_obs(NeedsElevation);
        elevation_pending.pending = Some(PendingPluginAction::Upgrade);
        let (note, tone) =
            install_obs_note(&elevation_pending, &not_connected).expect("elevation pending");
        assert!(note.contains("retry with elevation"));
        assert!(note.contains("Restart OBS now"));
        assert!(!note.contains("next starts"));
        assert_eq!(tone, StatusTone::Warn);

        // Pending Uninstall + NeedsElevation must never tell the user to click Install/Upgrade.
        let mut elevation_uninstall = install_with_obs(NeedsElevation);
        elevation_uninstall.pending = Some(PendingPluginAction::Uninstall);
        elevation_uninstall.obs[0].running = false;
        let (note, tone) = install_obs_note(&elevation_uninstall, &not_connected)
            .expect("elevation pending uninstall");
        assert!(note.contains("remove the plugin"));
        assert!(note.contains("click Uninstall plugin"));
        assert!(note.contains("Restart OBS now"));
        assert!(!note.contains("Install / Upgrade"));
        assert_eq!(tone, StatusTone::Warn);

        // Invalid chosen folder: ask for a valid folder / Use automatic discovery, never promise
        // an OBS close/reopen.
        let mut invalid = install_with_obs(Error);
        invalid.selected_obs_path = Some(r"D:\Games\OBS".into());
        invalid.detail = Some(
            "Invalid OBS folder: D:\\Games\\OBS \u{2014} No obs64.exe found in D:\\Games\\OBS"
                .into(),
        );
        let (note, tone) = install_obs_note(&invalid, &idle).expect("invalid folder note");
        assert!(note.contains("Use automatic discovery"));
        assert!(note.contains("valid OBS folder"));
        assert!(!note.contains("close and reopen OBS"));
        assert_eq!(tone, StatusTone::Warn);

        // Disabled/complete states never promise close/reopen or deferral. NoHandshake is
        // suppressed because the detail/link already name Set up OBS source.
        for state in [
            Current,
            Working,
            NoHandshake,
            Incompatible,
            NewerCompatible,
            UnsupportedObs,
        ] {
            let install = install_with_obs(state);
            assert!(
                install_obs_note(&install, &idle).is_none(),
                "{state:?} idle"
            );
            assert!(
                install_obs_note(&install, &streaming).is_none(),
                "{state:?} streaming"
            );
            assert!(
                install_obs_note(&install, &not_connected).is_none(),
                "{state:?} offline"
            );
        }

        // Missing OBS (empty list): choose-folder hint instead of install/restart guidance.
        let mut no_obs = missing.clone();
        no_obs.obs.clear();
        let (note, tone) = install_obs_note(&no_obs, &idle).expect("no obs hint");
        assert!(note.contains("Choose an OBS folder"));
        assert_eq!(tone, StatusTone::Info);

        // Pending actions give Restart OBS now guidance; the pending row names the action, so
        // the note never repeats it or says "Install / Upgrade".
        let pending_upgrade = PluginInstallView {
            state: RestartRequired,
            pending: Some(PendingPluginAction::Upgrade),
            ..missing.clone()
        };
        let (note, _) = install_obs_note(&pending_upgrade, &idle).expect("pending upgrade idle");
        assert!(note.contains("Restart OBS now"));
        assert!(note.contains("close and reopen OBS"));
        assert!(!note.contains("Install / Upgrade"));
        assert!(!note.contains("pending upgrade"));

        let pending_uninstall = PluginInstallView {
            state: Current,
            pending: Some(PendingPluginAction::Uninstall),
            ..missing.clone()
        };
        let (note, _) =
            install_obs_note(&pending_uninstall, &idle).expect("pending uninstall idle");
        assert!(note.contains("Restart OBS now"));
        assert!(note.contains("close and reopen OBS"));
        assert!(!note.contains("Install / Upgrade"));
        assert!(!note.contains("pending uninstall"));

        let (note, tone) =
            install_obs_note(&pending_uninstall, &streaming).expect("pending uninstall streaming");
        assert!(note.contains("OBS is streaming"));
        assert!(note.contains("deferred"));
        assert!(note.contains("Restart OBS now"));
        assert!(!note.contains("Install / Upgrade"));
        assert_eq!(tone, StatusTone::Warn);

        let mut pending_uninstall_offline = pending_uninstall.clone();
        pending_uninstall_offline.obs[0].running = false;
        let (note, _) = install_obs_note(&pending_uninstall_offline, &not_connected)
            .expect("pending uninstall offline");
        assert!(note.contains("offline"));
        assert!(note.contains("Restart OBS now"));
        assert!(!note.contains("Install / Upgrade"));

        // Working never shows install/restart guidance, even if a pending action is present.
        let working_pending = PluginInstallView {
            state: Working,
            pending: Some(PendingPluginAction::Uninstall),
            ..missing.clone()
        };
        assert!(install_obs_note(&working_pending, &idle).is_none());
        assert!(install_obs_note(&working_pending, &streaming).is_none());
    }

    #[test]
    fn pending_and_route_helpers_are_stable() {
        assert_eq!(
            pending_action_label(PendingPluginAction::Install),
            "install"
        );
        assert_eq!(
            pending_action_label(PendingPluginAction::Upgrade),
            "upgrade"
        );
        assert_eq!(
            pending_action_label(PendingPluginAction::Uninstall),
            "uninstall"
        );
        assert_eq!(route_slug(AudioRoute::Cable), "cable");
        assert_eq!(route_slug(AudioRoute::ObsPlugin), "plugin");
        assert_eq!(other_route(AudioRoute::Cable), AudioRoute::ObsPlugin);
        assert_eq!(other_route(AudioRoute::ObsPlugin), AudioRoute::Cable);
        assert!(ROUTE_CABLE_LABEL.contains("default"));
        assert!(ROUTE_PLUGIN_LABEL.contains("direct"));
        assert_eq!(PROTOCOL_VERSION, 1);
    }
}
