//! Settings → OBS: connection fields, audio route, plugin link/install status, source setup
//! and scene refresh.

use rune::{col, el, icon, row, text, Color, Cursor, El, FileDialogOptions, Key, KeyEvent, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner, TextInput};

use super::super::theme::{Heights, Pal, Radius, Space, Widths};
use super::super::widgets::{self, *};
use super::super::{toast, toast_error, toast_info, AppState, Confirm};
use super::common::{field_block, heading_style, message_card};
use crate::api::{
    obs_source_name, AudioRoute, Command, ObsKind, ObsState, PendingPluginAction,
    PluginInstallState, PluginInstallView, PluginLinkState, PluginLinkView,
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

/// Trimmed backend link detail, if any.
fn link_detail(link: &PluginLinkView) -> Option<String> {
    link.detail
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_string)
}

/// Link-card label while the pipe is listening (no handshake yet), made state-aware from the
/// install state so the link card and install card never contradict each other.
fn listening_link_label(install_state: PluginInstallState) -> (&'static str, StatusTone) {
    match install_state {
        PluginInstallState::Missing => ("Plugin not installed", StatusTone::Warn),
        PluginInstallState::NoHandshake => (
            "Installed \u{2014} restart OBS to load it",
            StatusTone::Info,
        ),
        PluginInstallState::UnsupportedObs => {
            ("OBS 33+ required for the plugin", StatusTone::Error)
        }
        PluginInstallState::Error => ("Plugin setup error", StatusTone::Error),
        _ => ("Waiting for OBS plugin", StatusTone::Info),
    }
}

/// Map the plugin link handshake to an honest status line (protocol/version compatibility and
/// error detail). The link card only renders on the OBS plugin route. `pending` keeps the
/// older-plugin line neutral/staged when an upgrade is already queued instead of repeating
/// restart instructions.
fn plugin_link_summary(
    link: &PluginLinkView,
    bundled_version: &str,
    install_state: PluginInstallState,
    pending: Option<PendingPluginAction>,
) -> StatusSummary {
    match link.state {
        PluginLinkState::Listening => {
            let (label, tone) = listening_link_label(install_state);
            StatusSummary {
                label: label.to_string(),
                tone,
                detail: None,
            }
        }
        PluginLinkState::Connected => match link.protocol {
            Some(PROTOCOL_VERSION) => {
                let spoken = link
                    .plugin_version
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .unwrap_or("unknown");
                // Match the engine/installer version policy exactly (SemVer, no UI-local parser).
                let (label, tone) = match compare_spoken_version(PROTOCOL_VERSION, spoken) {
                    Compatibility::Current => {
                        (format!("Plugin connected (v{spoken})"), StatusTone::Ok)
                    }
                    Compatibility::Outdated => {
                        let stage = if pending == Some(PendingPluginAction::Upgrade) {
                            "upgrade staged"
                        } else {
                            "upgrade available"
                        };
                        (
                            format!(
                                "Plugin v{spoken} is older than v{bundled_version} \u{2014} {stage}"
                            ),
                            StatusTone::Warn,
                        )
                    }
                    Compatibility::NewerCompatible => (
                        format!("Plugin v{spoken} is newer than v{bundled_version} (compatible)"),
                        StatusTone::Ok,
                    ),
                    Compatibility::Incompatible(_) => (
                        "Plugin reports an unrecognised version \u{2014} reinstall or update the plugin"
                            .to_string(),
                        StatusTone::Error,
                    ),
                };
                StatusSummary {
                    label,
                    tone,
                    detail: link_detail(link),
                }
            }
            Some(_) | None => StatusSummary {
                label: "OBS plugin incompatible \u{2014} update the app or reinstall the plugin"
                    .to_string(),
                tone: StatusTone::Error,
                detail: link_detail(link),
            },
        },
        PluginLinkState::Incompatible => StatusSummary {
            label: "OBS plugin incompatible \u{2014} update the app or reinstall the plugin"
                .to_string(),
            tone: StatusTone::Error,
            detail: link_detail(link),
        },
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

/// Label and tone for each OBS plugin install/update state (plain language, no protocol
/// numbers or repeated instructions).
fn plugin_install_summary(state: PluginInstallState) -> (&'static str, StatusTone) {
    match state {
        PluginInstallState::Idle => ("Not checked yet", StatusTone::Info),
        PluginInstallState::Working => ("Working\u{2026}", StatusTone::Info),
        PluginInstallState::Missing => ("Plugin not installed", StatusTone::Warn),
        PluginInstallState::NoHandshake => (
            "Installed \u{2014} restart OBS to load it",
            StatusTone::Info,
        ),
        PluginInstallState::Current => ("Plugin installed and current", StatusTone::Ok),
        PluginInstallState::Outdated => ("Update available", StatusTone::Warn),
        PluginInstallState::NewerCompatible => ("Newer plugin \u{2014} compatible", StatusTone::Ok),
        PluginInstallState::Incompatible => (
            "OBS plugin incompatible \u{2014} update the app or reinstall the plugin",
            StatusTone::Error,
        ),
        PluginInstallState::RestartRequired => ("Restart OBS to finish updating", StatusTone::Warn),
        PluginInstallState::UpdateDeferred => (
            "Update waiting for OBS to stop streaming/recording",
            StatusTone::Warn,
        ),
        PluginInstallState::NeedsElevation => {
            ("Administrator permission required", StatusTone::Warn)
        }
        PluginInstallState::UnsupportedObs => ("OBS 33 or newer is required", StatusTone::Error),
        PluginInstallState::Error => ("Plugin setup error", StatusTone::Error),
    }
}

/// Label of the manual install/update button for the current state.
fn install_button_label(state: PluginInstallState) -> &'static str {
    match state {
        PluginInstallState::Outdated
        | PluginInstallState::RestartRequired
        | PluginInstallState::UpdateDeferred
        | PluginInstallState::Incompatible => "Update plugin",
        PluginInstallState::Current => "Reinstall plugin",
        _ => "Install plugin",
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

/// The manual install/update button is disabled while working, when the selected OBS folder
/// is invalid, when no OBS installation is known, and for states where the worker would refuse
/// or no-op (incompatible/newer plugin or unsupported OBS). While a plugin action is already
/// staged it stays disabled (Restart OBS now is the action), except for retrying an
/// install/upgrade that needs administrator permission.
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
    if matches!(
        install.state,
        PluginInstallState::Incompatible
            | PluginInstallState::NewerCompatible
            | PluginInstallState::UnsupportedObs
    ) {
        return false;
    }
    if let Some(action) = install.pending {
        return install.state == PluginInstallState::NeedsElevation
            && action != PendingPluginAction::Uninstall;
    }
    true
}

/// Tooltip for the install/update button: explains the action when enabled and the exact
/// reason when disabled.
fn install_button_help(install: &PluginInstallView) -> String {
    if install.state == PluginInstallState::Working {
        return "A plugin install or update is already running\u{2026}".to_string();
    }
    if invalid_selected_folder(install) {
        return "Use automatic discovery or choose a valid OBS folder first".to_string();
    }
    if install.obs.is_empty() {
        return "OBS not found \u{2014} choose your OBS folder first, or install OBS 33 or newer"
            .to_string();
    }
    if let Some(action) = install.pending {
        if install.state == PluginInstallState::NeedsElevation
            && action != PendingPluginAction::Uninstall
        {
            return "Retry the staged plugin change with administrator permission (Windows UAC)"
                .to_string();
        }
        return "A plugin change is already staged \u{2014} press Restart OBS now to finish it"
            .to_string();
    }
    match install.state {
        PluginInstallState::Incompatible => {
            "The installed plugin is incompatible; update the app instead of reinstalling the plugin"
                .to_string()
        }
        PluginInstallState::NewerCompatible => {
            "The installed plugin is newer and compatible \u{2014} no update is needed".to_string()
        }
        PluginInstallState::UnsupportedObs => {
            "OBS 33 or newer is required to install the plugin".to_string()
        }
        _ => format!(
            "Install the bundled plugin v{} into the OBS plugin folder (ProgramData for regular OBS, or <OBS folder>\\plugins for portable OBS). Windows may ask for administrator permission (UAC). Connected OBS is restarted only when idle; while streaming or recording the update is deferred. Nothing is installed automatically and other plugins are never touched.",
            install.bundled_plugin_version
        ),
    }
}

/// The one useful next-step line for the install card. Depends on the install state, whether
/// the install button is actionable, and any pending action, so it never restates the state
/// line, never promises a close/reopen the disabled button cannot do, and never duplicates the
/// invalid-folder callout. Returns `None` when the state row/details already say everything.
fn install_obs_note(install: &PluginInstallView, obs: &ObsState) -> Option<(String, StatusTone)> {
    if install.state == PluginInstallState::Working {
        return None;
    }
    // Invalid folder: the red inline callout (with its remediation actions) is the single
    // error copy, so no separate note.
    if invalid_selected_folder(install) {
        return None;
    }
    if install.state == PluginInstallState::UnsupportedObs {
        return Some((
            "OBS 33+ is required for the plugin \u{2014} VB-Cable works with OBS 28+ (switch Audio route above)."
                .to_string(),
            StatusTone::Info,
        ));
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
    let label = install_button_label(install.state);

    // Elevation is blocked until an explicit click (never auto-applied on startup/OBS exit).
    // One line only: the state row already says administrator permission is required.
    if install.state == PluginInstallState::NeedsElevation {
        let note = match install.pending {
            Some(PendingPluginAction::Uninstall) => {
                "Click Uninstall plugin and accept the UAC prompt, or press Restart OBS now."
                    .to_string()
            }
            Some(PendingPluginAction::Install) | Some(PendingPluginAction::Upgrade) => {
                format!("Click {label} or Restart OBS now and accept the UAC prompt.")
            }
            None => {
                format!("Click {label} and accept the UAC prompt, or choose a portable OBS folder.")
            }
        };
        return Some((note, StatusTone::Warn));
    }

    // A pending action always has explicit Restart OBS now guidance; the state row names the
    // state, so the note only explains what happens to OBS.
    if install.pending.is_some() {
        let (note, tone) = if obs.connected && mode.is_some() {
            let mode = mode.unwrap_or("busy");
            (
                format!("OBS is {mode} \u{2014} press Restart OBS now when it is safe."),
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
                "OBS is offline \u{2014} press Restart OBS now to apply the pending change (with elevation if needed), or it finishes the next time OBS starts."
                    .to_string(),
                StatusTone::Info,
            )
        };
        return Some((note, tone));
    }

    // Disabled/completed states carry their guidance in the state row/detail; never promise a
    // close/reopen the disabled install button cannot perform.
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
            "Choose an OBS folder (or install OBS 33 or newer) to enable Install plugin."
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
                    "OBS is {mode} \u{2014} the plugin update waits until it is safe; press Restart OBS now when it is."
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
                "The plugin update is staged \u{2014} start OBS afterwards (or press Restart OBS now) to finish it."
                    .to_string(),
                StatusTone::Info,
            )
        };
        return Some((note, tone));
    }

    // Actionable install/retry states: Missing, Outdated, NeedsElevation (no pending), Error
    // with OBS present, Idle.
    let (note, tone) = if obs.connected && mode.is_some() {
        let mode = mode.unwrap_or("busy");
        (
            format!(
                "OBS is {mode} \u{2014} {label} stages the plugin and waits until OBS is idle; press Restart OBS now when it is safe."
            ),
            StatusTone::Warn,
        )
    } else if obs.connected {
        (
            format!("OBS is open and idle \u{2014} {label} will close and reopen OBS to load the plugin."),
            StatusTone::Info,
        )
    } else if obs_running {
        (
            format!(
                "OBS is running but not connected \u{2014} {label} writes the plugin files; connect to OBS and restart it to load the plugin."
            ),
            StatusTone::Info,
        )
    } else {
        (
            format!(
                "OBS is offline \u{2014} {label} writes the plugin files; OBS loads the plugin the next time it starts."
            ),
            StatusTone::Info,
        )
    };
    Some((note, tone))
}

/// Title subtitle for the install card; single source so a literal backslash can never creep
/// back into `"Bundled v0.1.0"`.
fn plugin_install_title(bundled_version: &str) -> String {
    format!("Bundled v{bundled_version}")
}

/// UI-owned short detail for states whose backend prose is no longer shown (one fact beyond
/// the state line at most).
fn custom_install_detail(install: &PluginInstallView) -> Option<&'static str> {
    match install.state {
        PluginInstallState::NoHandshake => {
            Some("Set up OBS source to add it once OBS has restarted.")
        }
        _ => None,
    }
}

/// True when the backend `detail` row should be shown. States whose backend prose repeats the
/// state line, carries protocol jargon or duplicates the inline note suppress it.
fn install_detail_visible(install: &PluginInstallView) -> bool {
    let has_detail = install
        .detail
        .as_deref()
        .map(str::trim)
        .is_some_and(|d| !d.is_empty());
    if invalid_selected_folder(install) {
        return has_detail;
    }
    has_detail
        && matches!(
            install.state,
            PluginInstallState::Idle
                | PluginInstallState::Working
                | PluginInstallState::Current
                | PluginInstallState::Error
        )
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

/// Section order on the OBS tab.
/// - Connected: Status → Route → Link → Install → Connection (collapsed summary).
/// - Disconnected + OBS plugin route (fresh default): Status → Route → Link → Install →
///   Connection fields, so the Install CTA is in the first viewport.
/// - Disconnected + VB-Cable: Status → Route → Connection fields → Install (cable users need
///   the fields to reconnect first).
fn obs_tab_order(connected: bool, route: AudioRoute) -> Vec<ObsTabSection> {
    if connected || route == AudioRoute::ObsPlugin {
        vec![
            ObsTabSection::Status,
            ObsTabSection::Route,
            ObsTabSection::Link,
            ObsTabSection::Install,
            ObsTabSection::Fields,
        ]
    } else {
        vec![
            ObsTabSection::Status,
            ObsTabSection::Route,
            ObsTabSection::Fields,
            ObsTabSection::Install,
        ]
    }
}

/// Compact settings card used on the OBS tab so the route, source actions, link and install
/// controls stay in the first viewport. Uses the same palette tokens as the standard card.
fn compact_card(p: &Pal) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .padding(Space::LG)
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

const ROUTE_PLUGIN_LABEL: &str = "OBS plugin (direct)";
const ROUTE_PLUGIN_BADGE: Option<&str> = Some("Default");
const ROUTE_CABLE_LABEL: &str = "VB-Cable";
const ROUTE_PLUGIN_DESC: &str = "Direct to OBS \u{2014} needs the bundled plugin.";
const ROUTE_CABLE_DESC: &str = "Through VB-Cable and an OBS capture \u{2014} works with OBS 28+.";
const ROUTE_PLUGIN_HINT: &str = "OBS plugin (direct) needs the bundled OBS plugin.";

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
            choose_folder_button()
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

/// Inner row of a status callout for an install detail message (errors stand out).
fn detail_row(k: &Kit, p: &Pal, body: &str, tone: StatusTone) -> El {
    let ink = tone.text_color(p);
    let glyph = match tone {
        StatusTone::Error => &widgets::ERROR,
        _ => &widgets::WARNING,
    };
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .items_start()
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

/// Status callout wrapper for an install detail message.
fn detail_callout(k: &Kit, p: &Pal, body: &str, tone: StatusTone) -> El {
    let (fill, border) = match tone {
        StatusTone::Error => (p.red.alpha(0.10), p.red.alpha(0.6)),
        StatusTone::Warn => (p.amber.alpha(0.10), p.amber.alpha(0.55)),
        _ => (p.card, p.border_soft),
    };
    col()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .padding(Space::MD)
        .radius(Radius::MD)
        .fill(fill)
        .border(1.0, border)
        .child(detail_row(k, p, body, tone))
}

/// Shared body of the "Choose OBS folder…" picker button.
fn choose_folder_button() -> Button {
    Button::new("Choose OBS folder\u{2026}")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .icon(&widgets::FOLDER)
        .help("Pick a portable or custom OBS folder that contains obs64.exe. The app validates the folder and remembers it as the plugin target.")
        .on_press(choose_obs_folder)
}

/// One interactive radio row for the audio route (pointer press, Enter/Space activation via
/// `widgets::key_activate`, and arrow keys move between the two routes). The default route
/// shows a small "Default" badge instead of stacking parentheses in its label; the accessible
/// label still names the default.
fn audio_route_row(
    k: &Kit,
    p: &Pal,
    route: AudioRoute,
    label: &'static str,
    desc: &'static str,
    badge: Option<&'static str>,
    active: bool,
) -> El {
    let a11y_label = match badge {
        Some(b) => format!("{label}, {}", b.to_ascii_lowercase()),
        None => label.to_string(),
    };
    let row_el = row()
        .key(format!("obs-route-{}", route_slug(route)))
        .role("radio")
        .label(a11y_label)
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
                .child(
                    row()
                        .gap(Space::SM)
                        .center_y()
                        .child(text(label).font(k.ty.ui_medium).color(p.text))
                        .child(match badge {
                            Some(b) => pill(b, p.accent_soft, p.accent_text(), k.ty.small),
                            None => el(),
                        }),
                )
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

/// Connection fields (Host, Port, Password, Source name, optional Save): shown directly when
/// OBS is offline (with Save in the fields row) and behind the Connection header row when
/// connected (Save lives in the header so it is always visible without scrolling).
fn obs_fields_body(k: &Kit, p: &Pal, s: &AppState, include_save: bool) -> El {
    let host_input = TextInput::new(&s.obs_host)
        .label("OBS WebSocket host")
        .placeholder("127.0.0.1")
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.obs_host)
        .on_submit(apply_obs)
        .build(k)
        .key("obs-host");
    let port_input = TextInput::new(&s.obs_port)
        .label("OBS WebSocket port")
        .placeholder("4455")
        .width(Some(Widths::FIELD_PORT))
        .on_edit(|s: &mut AppState| &mut s.obs_port)
        .on_submit(apply_obs)
        .build(k)
        .key("obs-port");
    let password_input = TextInput::new(&s.obs_password)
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
        .label("OBS WebSocket password");
    let source_input = TextInput::new(&s.obs_source)
        .label("OBS source name")
        .placeholder("Scene Music")
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.obs_source)
        .on_submit(apply_obs)
        .build(k)
        .key("obs-source");
    let source_row = row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_end()
        .child(field_block(
            k,
            p,
            "Source name",
            Some("Default: Scene Music"),
            source_input,
        ));
    let source_row = if include_save {
        source_row.child(
            Button::new("Save OBS settings")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::CHECK)
                .help("Save the OBS connection fields above")
                .on_press(apply_obs)
                .build(k)
                .key("obs-save"),
        )
    } else {
        source_row
    };
    col()
        .key("obs-fields-body")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .child(
            row()
                .key("obs-host-port-row")
                .w_full()
                .min_w(0.0)
                .gap(Space::LG)
                .items_start()
                .child(field_block(k, p, "Host", None, host_input))
                .child(
                    col()
                        .gap(Space::XXS)
                        .w(Widths::FIELD_PORT)
                        .shrink_by(0.0)
                        .child(text("Port").font(k.ty.small_medium).color(p.muted))
                        .child(port_input),
                ),
        )
        .child(field_block(
            k,
            p,
            "Password",
            Some("Stored only in config/settings.json"),
            password_input,
        ))
        .child(source_row)
}

/// Connection header row when OBS is connected:
/// `Connection 127.0.0.1:4455  [Save OBS settings]  Edit/Done`. Save stays in the header so it
/// is visible without scrolling while the fields are expanded.
fn connection_toggle_row(s: &AppState, k: &Kit, p: &Pal, open: bool) -> El {
    let host = s.obs_host.text.trim();
    let host = if host.is_empty() { "127.0.0.1" } else { host };
    let port = s.obs_port.text.trim();
    let port = if port.is_empty() { "4455" } else { port };
    let summary = format!("{host}:{port}");
    let toggle = row()
        .key("obs-connection-toggle")
        .role("button")
        .label(format!("Connection {summary}"))
        .help("Show or hide the OBS connection fields")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .min_w(0.0)
        .h(Heights::BUTTON_SM)
        .px(Space::XS)
        .gap(Space::MD)
        .center_y()
        .radius(Radius::MD)
        .hover(p.hover())
        .press(p.press())
        .on_press(|s: &mut AppState| s.obs_connection_open = !s.obs_connection_open)
        .child(text("Connection").font(k.ty.ui_medium).color(p.text))
        .child(
            text(summary)
                .font(k.ty.small)
                .color(p.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(if open { "Done" } else { "Edit" })
                .font(k.ty.small_medium)
                .color(p.accent_text()),
        );
    let toggle = widgets::key_activate(toggle, |s: &mut AppState, _tx: &mut Tx| {
        s.obs_connection_open = !s.obs_connection_open;
    });
    row()
        .key("obs-connection-header")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(toggle)
        .child(
            Button::new("Save OBS settings")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::CHECK)
                .help("Save the OBS connection fields")
                .on_press(apply_obs)
                .build(k)
                .key("obs-save"),
        )
}

pub(super) fn tab_obs(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let st = s.settings();
    let obs = &snap.obs;
    let connected = obs.connected;
    let route = st.audio_route;
    let link = &snap.plugin_link;
    let install = &snap.plugin_install;
    let setup_help = format!(
        "Save these OBS settings, then create or reuse the source for the selected audio route and add it to every scene (monitoring off). VB-Cable: Audio Input Capture \u{201c}{}\u{201d} on CABLE Output. OBS plugin (direct): the \u{201c}{}\u{201d} plugin source. Only the active route receives audio; the other route\u{2019}s source is left in place.",
        obs_source_name(&s.obs_source.text, AudioRoute::Cable),
        obs_source_name(&s.obs_source.text, AudioRoute::ObsPlugin),
    );
    let remove_help_body = "Saves these OBS settings first and asks to confirm removing the selected route\u{2019}s OBS source from every scene (top-level scene items only; inputs and the other route\u{2019}s source stay untouched).";
    let remove_help = if connected {
        remove_help_body.to_string()
    } else {
        format!("OBS is offline \u{2014} reconnect first. {remove_help_body}")
    };
    // Setup OBS source is the high-contrast primary only when it can succeed on the active
    // route: Cable works with any connected OBS 28+, plugin needs a connected handshake and a
    // current/compatible plugin; otherwise it stays a quiet outline button.
    let plugin_ready_for_setup = link.state == PluginLinkState::Connected
        && matches!(
            install.state,
            PluginInstallState::Current | PluginInstallState::NewerCompatible
        );
    let setup_primary = connected && (route == AudioRoute::Cable || plugin_ready_for_setup);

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

    let mut status = compact_card(p)
        .key("obs-status-card")
        .child(
            row()
                .key("obs-status-row")
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(dot(if connected { p.accent } else { p.red }, 10.0))
                .child(
                    text(status_line)
                        .key("obs-status")
                        .font(k.ty.ui_medium)
                        .color(if connected { p.text } else { p.red_text() })
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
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
                ),
        )
        .child(
            row()
                .key("obs-source-actions")
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .flex_wrap()
                .child(text("OBS source").font(k.ty.small_medium).color(p.muted))
                .child(
                    Button::new("Set up OBS source")
                        .variant(if setup_primary {
                            ButtonVariant::Contrast
                        } else {
                            ButtonVariant::Outline
                        })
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
                )
                .child(
                    Button::new("Remove source from all scenes")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .icon(&widgets::TRASH)
                        .disabled(!connected)
                        .help(remove_help)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if !s.snap().obs.connected {
                                return;
                            }
                            if save_obs(s, tx) {
                                // Capture the base name from the optimistic settings overlay
                                // (after save_obs) so the dialog never names a stale snapshot
                                // source.
                                let (route, base) = {
                                    let st = s.settings();
                                    (st.audio_route, st.obs_source_name.clone())
                                };
                                s.confirm = Some(Confirm::RemoveObsSource { route, base });
                            }
                        })
                        .build(k)
                        .key("obs-remove-source"),
                ),
        );
    if let Some(msg) = &obs.setup_message {
        status = status.child(message_card(k, p, msg, obs.setup_ok).key("obs-setup-message"));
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

    // Connection fields: expanded when offline (Save stays in the fields row), collapsed
    // behind a Connection header row when connected (Save always lives in the header row,
    // visible without scrolling even while the fields are expanded).
    let fields = if connected {
        let card_el = compact_card(p)
            .key("obs-connection-card")
            .child(connection_toggle_row(s, k, p, s.obs_connection_open));
        if s.obs_connection_open {
            card_el.child(obs_fields_body(k, p, s, false))
        } else {
            card_el
        }
    } else {
        compact_card(p)
            .key("obs-connection-card")
            .child(obs_fields_body(k, p, s, true))
    };

    // Audio route: OBS plugin (direct) is the default on fresh installs; VB-Cable is optional.
    // The optimistic overlay flips the rows at once while the core persists and swaps the sink.
    let mut route_card = compact_card(p)
        .key("obs-audio-route-card")
        .child(text("Audio route").font(k.ty.ui_medium).color(p.text))
        .child(
            col()
                .key("obs-audio-route-options")
                .w_full()
                .min_w(0.0)
                .gap(Space::XS)
                .child(audio_route_row(
                    k,
                    p,
                    AudioRoute::ObsPlugin,
                    ROUTE_PLUGIN_LABEL,
                    ROUTE_PLUGIN_DESC,
                    ROUTE_PLUGIN_BADGE,
                    route == AudioRoute::ObsPlugin,
                ))
                .child(audio_route_row(
                    k,
                    p,
                    AudioRoute::Cable,
                    ROUTE_CABLE_LABEL,
                    ROUTE_CABLE_DESC,
                    None,
                    route == AudioRoute::Cable,
                )),
        );
    if route == AudioRoute::Cable {
        route_card = route_card.child(
            text(ROUTE_PLUGIN_HINT)
                .key("obs-route-plugin-hint")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    }

    // Plugin link diagnostic card is plugin-route-only; the install/update card stays visible on
    // both routes so Install/Update/Uninstall/Restart OBS now remain reachable without switching
    // the audio route.
    let link_card = if route == AudioRoute::ObsPlugin {
        let link_summary = plugin_link_summary(
            link,
            &install.bundled_plugin_version,
            install.state,
            install.pending,
        );
        let mut lc = compact_card(p).key("obs-plugin-link-card").child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(text("Plugin link").font(k.ty.small_medium).color(p.muted))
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
            lc = lc.child(
                text(detail.clone())
                    .key("obs-plugin-link-detail")
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap(),
            );
        }
        Some(lc)
    } else {
        None
    };

    // OBS plugin install/update block: title, state, one detail/note, manual actions and the
    // secondary targets/detected-OBS/folder rows.
    let install_card = {
        let (install_label, install_tone) = plugin_install_summary(install.state);
        let working = install.state == PluginInstallState::Working;
        let mut ic = compact_card(p)
            .key("obs-plugin-install-card")
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(Space::SM)
                    .center_y()
                    .child(text("OBS plugin").font(k.ty.ui_medium).color(p.text))
                    .child(
                        text(plugin_install_title(&install.bundled_plugin_version))
                            .font(k.ty.small)
                            .color(p.faint)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            )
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
                    ),
            );

        if invalid_selected_folder(install) {
            // Single error copy: the red callout names the invalid folder and carries the
            // inline remediation actions (visible in the first viewport).
            let detail = install.detail.as_deref().map(str::trim).unwrap_or_default();
            ic = ic.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(Space::SM)
                    .padding(Space::MD)
                    .radius(Radius::MD)
                    .fill(p.red.alpha(0.10))
                    .border(1.0, p.red.alpha(0.6))
                    .child(detail_row(k, p, detail, StatusTone::Error))
                    .child(folder_actions_row(k, true)),
            );
        } else if let Some(detail) = custom_install_detail(install) {
            ic = ic.child(
                text(detail)
                    .key("obs-plugin-detail")
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap(),
            );
        } else if install_detail_visible(install) {
            let detail = install.detail.as_deref().map(str::trim).unwrap_or_default();
            ic = ic.child(match install_detail_tone(install.state) {
                Some(tone) => detail_callout(k, p, detail, tone),
                None => text(detail.to_string())
                    .key("obs-plugin-detail")
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap(),
            });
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
                let info = if target.present {
                    match target
                        .spoken_version
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                    {
                        Some(spoken) => format!("Installed \u{00b7} v{spoken}"),
                        None => "Installed".to_string(),
                    }
                } else {
                    "Not installed".to_string()
                };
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
            .gap(Space::XS)
            .child(
                text("OBS installations")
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
        // The invalid-folder case already names the rejected path in the callout above.
        if let Some(selected) = selected_obs.filter(|_| !invalid_selected_folder(install)) {
            obs_block = obs_block.child(
                text(format!("Selected OBS folder: {selected}"))
                    .key("obs-plugin-selected-obs")
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap(),
            );
        }
        if !invalid_selected_folder(install) {
            obs_block = obs_block.child(folder_actions_row(k, selected_obs.is_some()));
        }
        extras = extras.child(obs_block);

        // Manual actions: the state-specific install/update/reinstall button is the ONLY
        // install/update trigger; Restart OBS now is the primary while a plugin change is
        // staged.
        let can_install = install_button_enabled(install);
        let install_label = install_button_label(install.state);
        let install_help = install_button_help(install);
        let install_primary = can_install
            && install.pending.is_none()
            && matches!(
                install.state,
                PluginInstallState::Missing
                    | PluginInstallState::Outdated
                    | PluginInstallState::Error
                    | PluginInstallState::Idle
                    | PluginInstallState::NoHandshake
                    | PluginInstallState::NeedsElevation
            );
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
                Button::new(install_label)
                    .variant(if install_primary {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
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
                    .variant(if can_restart {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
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
        ic = ic.child(actions);

        if let Some((obs_note, note_tone)) = install_obs_note(install, obs) {
            let note_lead = if note_tone == StatusTone::Warn {
                el().child(icon(&widgets::WARNING, 14.0).color(p.amber))
            } else {
                dot(p.faint, 7.0)
            };
            ic = ic.child(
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

        // The pending row only adds information while a pending action goes with an active
        // Working state; Restart OBS now + the note cover the other pending cases.
        if working {
            if let Some(pending) = install.pending {
                ic = ic.child(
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
        }

        ic = ic.child(extras);
        ic
    };

    let mut out = col().key("settings-obs").w_full().gap(Space::LG).child(
        row()
            .w_full()
            .center_y()
            .child(text("OBS Studio").font(heading_style(k)).color(p.text)),
    );
    let mut status = Some(status);
    let mut route_card = Some(route_card);
    let mut link_card = link_card;
    let mut install_card = Some(install_card);
    let mut fields = Some(fields);
    for section in obs_tab_order(connected, route) {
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
    out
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
        // Plain-language labels: no protocol numbers or implementation jargon.
        assert!(summary_for(RestartRequired).0.contains("Restart OBS"));
        assert!(summary_for(NeedsElevation)
            .0
            .contains("Administrator permission"));
        assert!(summary_for(UpdateDeferred)
            .0
            .contains("streaming/recording"));
        assert!(summary_for(UnsupportedObs).0.contains("33"));
        assert_eq!(summary_for(Outdated).0, "Update available");
        assert!(summary_for(NoHandshake).0.contains("restart OBS"));
        assert!(summary_for(Incompatible).0.contains("incompatible"));
        for state in ALL_INSTALL_STATES {
            let (label, _) = summary_for(state);
            assert!(
                !label.contains("protocol"),
                "{state:?} label mentions protocol: {label}"
            );
        }
    }

    #[test]
    fn install_button_labels_are_state_specific() {
        assert_eq!(install_button_label(Missing), "Install plugin");
        assert_eq!(install_button_label(Error), "Install plugin");
        assert_eq!(install_button_label(NeedsElevation), "Install plugin");
        assert_eq!(install_button_label(NoHandshake), "Install plugin");
        assert_eq!(install_button_label(Idle), "Install plugin");
        assert_eq!(install_button_label(Outdated), "Update plugin");
        assert_eq!(install_button_label(RestartRequired), "Update plugin");
        assert_eq!(install_button_label(UpdateDeferred), "Update plugin");
        assert_eq!(install_button_label(Incompatible), "Update plugin");
        assert_eq!(install_button_label(Current), "Reinstall plugin");
        assert_eq!(install_button_label(NewerCompatible), "Install plugin");
        assert_eq!(install_button_label(UnsupportedObs), "Install plugin");
        assert_eq!(install_button_label(Working), "Install plugin");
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
        let summary = plugin_link_summary(&pre, "0.1.0", Current, None);
        assert!(summary.label.contains("older than v0.1.0"));
        assert!(summary.label.contains("upgrade available"));
        assert_eq!(summary.tone, StatusTone::Warn);

        let mut leading_v = link(PluginLinkState::Connected);
        leading_v.plugin_version = Some("v0.1.0".into());
        leading_v.protocol = Some(1);
        let summary = plugin_link_summary(&leading_v, "0.1.0", Current, None);
        assert!(summary
            .label
            .contains("Plugin reports an unrecognised version"));
        assert!(summary.label.contains("reinstall or update the plugin"));
        assert!(!summary.label.contains("update the app"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut build = link(PluginLinkState::Connected);
        build.plugin_version = Some("0.1.0+abc".into());
        build.protocol = Some(1);
        let summary = plugin_link_summary(&build, "0.1.0", Current, None);
        assert_eq!(summary.label, "Plugin connected (v0.1.0+abc)");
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
        assert_eq!(title, "Bundled v0.1.0");
        assert!(!title.contains('\\'));
        assert!(!title.contains("GPL"));
        assert!(!title.contains("protocol"));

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
        assert!(!install_detail_visible(&outdated));
        let no_detail = PluginInstallView {
            state: Current,
            detail: None,
            ..Default::default()
        };
        assert!(!install_detail_visible(&no_detail));

        // Backend prose that repeats the state line or carries protocol jargon is suppressed.
        for state in [
            Missing,
            NoHandshake,
            Outdated,
            NewerCompatible,
            Incompatible,
            RestartRequired,
            UpdateDeferred,
            NeedsElevation,
            UnsupportedObs,
        ] {
            let view = PluginInstallView {
                state,
                detail: Some("backend detail".into()),
                ..Default::default()
            };
            assert!(
                !install_detail_visible(&view),
                "{state:?} backend detail should be hidden"
            );
        }
        // Progress, a real error and a current note still show.
        for state in [Idle, Working, Current, Error] {
            let view = PluginInstallView {
                state,
                detail: Some("backend detail".into()),
                ..Default::default()
            };
            assert!(
                install_detail_visible(&view),
                "{state:?} backend detail should show"
            );
        }
        // NoHandshake owns a short custom next step instead of the backend prose.
        let no_handshake = PluginInstallView {
            state: NoHandshake,
            detail: Some("Plugin files are installed — click Set up OBS source".into()),
            ..Default::default()
        };
        assert_eq!(
            custom_install_detail(&no_handshake),
            Some("Set up OBS source to add it once OBS has restarted.")
        );
        assert_eq!(custom_install_detail(&no_detail), None);
    }

    #[test]
    fn obs_tab_order_puts_the_primary_cta_first_per_route() {
        assert_eq!(
            obs_tab_order(true, AudioRoute::ObsPlugin),
            vec![
                ObsTabSection::Status,
                ObsTabSection::Route,
                ObsTabSection::Link,
                ObsTabSection::Install,
                ObsTabSection::Fields,
            ]
        );
        assert_eq!(
            obs_tab_order(true, AudioRoute::Cable),
            vec![
                ObsTabSection::Status,
                ObsTabSection::Route,
                ObsTabSection::Link,
                ObsTabSection::Install,
                ObsTabSection::Fields,
            ]
        );
        // Fresh disconnected plugin-route first run: Install CTA before connection fields.
        assert_eq!(
            obs_tab_order(false, AudioRoute::ObsPlugin),
            vec![
                ObsTabSection::Status,
                ObsTabSection::Route,
                ObsTabSection::Link,
                ObsTabSection::Install,
                ObsTabSection::Fields,
            ]
        );
        // Disconnected VB-Cable: connection fields before the install card.
        assert_eq!(
            obs_tab_order(false, AudioRoute::Cable),
            vec![
                ObsTabSection::Status,
                ObsTabSection::Route,
                ObsTabSection::Fields,
                ObsTabSection::Install,
            ]
        );
    }

    #[test]
    fn link_summary_is_state_aware_and_concise() {
        let ready = Current;
        let summary = plugin_link_summary(&link(PluginLinkState::Listening), "0.1.0", ready, None);
        assert_eq!(summary.label, "Waiting for OBS plugin");
        assert_eq!(summary.tone, StatusTone::Info);
        assert!(summary.detail.is_none());

        // Listening follows the install state: no "waiting" when the plugin is missing.
        let missing =
            plugin_link_summary(&link(PluginLinkState::Listening), "0.1.0", Missing, None);
        assert_eq!(missing.label, "Plugin not installed");
        assert_eq!(missing.tone, StatusTone::Warn);
        assert!(missing.detail.is_none());

        let no_handshake = plugin_link_summary(
            &link(PluginLinkState::Listening),
            "0.1.0",
            NoHandshake,
            None,
        );
        assert_eq!(
            no_handshake.label,
            "Installed \u{2014} restart OBS to load it"
        );
        assert!(no_handshake.detail.is_none());

        let unsupported = plugin_link_summary(
            &link(PluginLinkState::Listening),
            "0.1.0",
            UnsupportedObs,
            None,
        );
        assert_eq!(unsupported.label, "OBS 33+ required for the plugin");
        assert_eq!(unsupported.tone, StatusTone::Error);

        let mut connected = link(PluginLinkState::Connected);
        connected.plugin_version = Some("0.1.0".into());
        connected.protocol = Some(1);
        let plugin = plugin_link_summary(&connected, "0.1.0", ready, None);
        assert_eq!(plugin.label, "Plugin connected (v0.1.0)");
        assert_eq!(plugin.tone, StatusTone::Ok);
        assert!(!plugin.label.contains("VB-Cable"));
        assert!(!plugin.label.contains("audio route"));
    }

    #[test]
    fn link_summary_compares_spoken_version_and_protocol() {
        let mut older = link(PluginLinkState::Connected);
        older.plugin_version = Some("0.0.9".into());
        older.protocol = Some(1);
        let summary = plugin_link_summary(&older, "0.1.0", Current, None);
        assert!(summary.label.contains("Plugin v0.0.9 is older than v0.1.0"));
        assert!(summary.label.contains("upgrade available"));
        assert!(!summary.label.contains("restart OBS"));
        assert_eq!(summary.tone, StatusTone::Warn);

        let staged = plugin_link_summary(
            &older,
            "0.1.0",
            RestartRequired,
            Some(PendingPluginAction::Upgrade),
        );
        assert!(staged.label.contains("upgrade staged"));
        assert!(!staged.label.contains("restart OBS"));
        assert_eq!(staged.tone, StatusTone::Warn);

        let mut newer = link(PluginLinkState::Connected);
        newer.plugin_version = Some("0.2.0".into());
        newer.protocol = Some(1);
        let summary = plugin_link_summary(&newer, "0.1.0", Current, None);
        assert!(summary
            .label
            .contains("Plugin v0.2.0 is newer than v0.1.0 (compatible)"));
        assert_eq!(summary.tone, StatusTone::Ok);

        let mut wrong_protocol = link(PluginLinkState::Connected);
        wrong_protocol.plugin_version = Some("0.1.0".into());
        wrong_protocol.protocol = Some(2);
        let summary = plugin_link_summary(&wrong_protocol, "0.1.0", Incompatible, None);
        assert_eq!(
            summary.label,
            "OBS plugin incompatible \u{2014} update the app or reinstall the plugin"
        );
        assert!(!summary.label.contains("protocol 2"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut incompatible = link(PluginLinkState::Incompatible);
        incompatible.protocol = Some(3);
        let summary = plugin_link_summary(&incompatible, "0.1.0", Incompatible, None);
        assert_eq!(
            summary.label,
            "OBS plugin incompatible \u{2014} update the app or reinstall the plugin"
        );
        assert!(!summary.label.to_lowercase().contains("downgrade"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut error = link(PluginLinkState::Error);
        error.detail = Some("pipe busy".into());
        let summary = plugin_link_summary(&error, "0.1.0", Current, None);
        assert_eq!(summary.label, "Plugin link error: pipe busy");
        assert_eq!(summary.tone, StatusTone::Error);

        let summary = plugin_link_summary(&link(PluginLinkState::Error), "0.1.0", Current, None);
        assert_eq!(summary.label, "Plugin link error: unknown error");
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

        // A staged action disables the install/update button: Restart OBS now is the action.
        for (state, action) in [
            (RestartRequired, PendingPluginAction::Upgrade),
            (UpdateDeferred, PendingPluginAction::Upgrade),
            (Outdated, PendingPluginAction::Upgrade),
            (Missing, PendingPluginAction::Install),
            (Current, PendingPluginAction::Uninstall),
            (Error, PendingPluginAction::Install),
            (NeedsElevation, PendingPluginAction::Uninstall),
        ] {
            let mut pending = install_with_obs(state);
            pending.pending = Some(action);
            assert!(
                !install_button_enabled(&pending),
                "{state:?} + {action:?} should be disabled"
            );
        }
        // Only a pending install/upgrade that needs elevation keeps the retry enabled.
        for action in [PendingPluginAction::Install, PendingPluginAction::Upgrade] {
            let mut pending = install_with_obs(NeedsElevation);
            pending.pending = Some(action);
            assert!(install_button_enabled(&pending), "{action:?}");
            assert!(install_button_help(&pending).contains("UAC"));
        }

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
    fn obs_note_reports_one_actionable_line() {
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

        // Actionable Missing: idle closes/reopens OBS, streaming/recording stage and defer.
        let missing = install_with_obs(Missing);
        let (note, tone) = install_obs_note(&missing, &idle).expect("missing idle note");
        assert!(note.contains("open and idle"));
        assert!(note.contains("Install plugin"));
        assert!(note.contains("close and reopen OBS"));
        assert_eq!(tone, StatusTone::Info);

        let (note, tone) = install_obs_note(&missing, &streaming).expect("missing streaming note");
        assert!(note.contains("OBS is streaming"));
        assert!(note.contains("stages the plugin"));
        assert!(note.contains("waits until OBS is idle"));
        assert!(note.contains("Restart OBS now"));
        assert_eq!(tone, StatusTone::Warn);

        let (note, tone) = install_obs_note(&missing, &recording).expect("missing recording note");
        assert!(note.contains("OBS is recording"));
        assert!(note.contains("waits until OBS is idle"));
        assert_eq!(tone, StatusTone::Warn);

        let both = ObsState {
            connected: true,
            streaming: true,
            recording: true,
            ..Default::default()
        };
        let (note, _) = install_obs_note(&missing, &both).expect("missing both note");
        assert!(note.contains("streaming and recording"));

        // Not connected / offline + Missing: files WILL be written to disk.
        let (note, tone) =
            install_obs_note(&missing, &not_connected).expect("running not connected");
        assert!(note.contains("running but not connected"));
        assert!(note.contains("Install plugin writes the plugin files"));
        assert!(note.contains("connect to OBS"));
        assert_eq!(tone, StatusTone::Info);

        let mut offline_install = missing.clone();
        offline_install.obs[0].running = false;
        let (note, tone) =
            install_obs_note(&offline_install, &not_connected).expect("offline note");
        assert!(note.contains("OBS is offline"));
        assert!(note.contains("Install plugin writes the plugin files"));
        assert!(note.contains("next time it starts"));
        assert_eq!(tone, StatusTone::Info);

        // Outdated offline wording uses the Update plugin label.
        let mut outdated_offline = install_with_obs(Outdated);
        outdated_offline.obs[0].running = false;
        let (note, _) =
            install_obs_note(&outdated_offline, &not_connected).expect("outdated offline");
        assert!(note.contains("Update plugin writes the plugin files"));
        assert!(note.contains("next time it starts"));

        // Restart-required states without pending guide the explicit Restart OBS now button.
        let restart = install_with_obs(RestartRequired);
        let (note, _) = install_obs_note(&restart, &idle).expect("restart idle note");
        assert!(note.contains("Restart OBS now"));
        assert!(note.contains("close and reopen OBS"));
        let deferred = install_with_obs(UpdateDeferred);
        let (note, tone) = install_obs_note(&deferred, &streaming).expect("deferred streaming");
        assert!(note.contains("OBS is streaming"));
        assert!(note.contains("waits until it is safe"));
        assert!(note.contains("Restart OBS now"));
        assert_eq!(tone, StatusTone::Warn);

        // NeedsElevation: one action-aware line naming the right button, never three copies.
        let elevation = install_with_obs(NeedsElevation);
        let (note, tone) = install_obs_note(&elevation, &idle).expect("elevation idle");
        assert_eq!(
            note,
            "Click Install plugin and accept the UAC prompt, or choose a portable OBS folder."
        );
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
        assert_eq!(
            note,
            "Click Install plugin or Restart OBS now and accept the UAC prompt."
        );
        assert!(!note.contains("next starts"));
        assert_eq!(tone, StatusTone::Warn);

        // Pending Uninstall + NeedsElevation must never tell the user to click Install.
        let mut elevation_uninstall = install_with_obs(NeedsElevation);
        elevation_uninstall.pending = Some(PendingPluginAction::Uninstall);
        elevation_uninstall.obs[0].running = false;
        let (note, tone) = install_obs_note(&elevation_uninstall, &not_connected)
            .expect("elevation pending uninstall");
        assert!(note.contains("Click Uninstall plugin"));
        assert!(note.contains("Restart OBS now"));
        assert!(!note.contains("Install plugin"));
        assert_eq!(tone, StatusTone::Warn);

        // Invalid chosen folder: the callout is the single error copy, so no note (and no
        // promise of an OBS close/reopen).
        let mut invalid = install_with_obs(Error);
        invalid.selected_obs_path = Some(r"D:\Games\OBS".into());
        invalid.detail = Some(
            "Invalid OBS folder: D:\\Games\\OBS \u{2014} No obs64.exe found in D:\\Games\\OBS"
                .into(),
        );
        assert!(install_obs_note(&invalid, &idle).is_none());

        // Unsupported OBS gets one concise VB-Cable fallback line.
        let unsupported = install_with_obs(UnsupportedObs);
        let (note, tone) = install_obs_note(&unsupported, &idle).expect("unsupported fallback");
        assert!(note.contains("OBS 33+ is required for the plugin"));
        assert!(note.contains("VB-Cable works with OBS 28+"));
        assert_eq!(tone, StatusTone::Info);

        // Disabled/complete states never promise close/reopen or deferral.
        for state in [Current, Working, NoHandshake, Incompatible, NewerCompatible] {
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
        let mut no_obs = install_with_obs(Missing);
        no_obs.obs.clear();
        let (note, tone) = install_obs_note(&no_obs, &idle).expect("no obs hint");
        assert!(note.contains("Choose an OBS folder"));
        assert_eq!(tone, StatusTone::Info);

        // Pending actions give Restart OBS now guidance; the note never repeats the action.
        let pending_upgrade = PluginInstallView {
            state: RestartRequired,
            pending: Some(PendingPluginAction::Upgrade),
            ..missing.clone()
        };
        let (note, _) = install_obs_note(&pending_upgrade, &idle).expect("pending upgrade idle");
        assert_eq!(
            note,
            "OBS is open and idle \u{2014} press Restart OBS now to close and reopen OBS."
        );
        assert!(!note.contains("Install plugin"));

        let pending_uninstall = PluginInstallView {
            state: Current,
            pending: Some(PendingPluginAction::Uninstall),
            ..missing.clone()
        };
        let (note, _) =
            install_obs_note(&pending_uninstall, &idle).expect("pending uninstall idle");
        assert_eq!(
            note,
            "OBS is open and idle \u{2014} press Restart OBS now to close and reopen OBS."
        );

        let (note, tone) =
            install_obs_note(&pending_uninstall, &streaming).expect("pending uninstall streaming");
        assert_eq!(
            note,
            "OBS is streaming \u{2014} press Restart OBS now when it is safe."
        );
        assert_eq!(tone, StatusTone::Warn);

        let mut pending_uninstall_offline = pending_uninstall.clone();
        pending_uninstall_offline.obs[0].running = false;
        let (note, _) = install_obs_note(&pending_uninstall_offline, &not_connected)
            .expect("pending uninstall offline");
        assert!(note.contains("offline"));
        assert!(note.contains("Restart OBS now"));
        assert!(!note.contains("Install plugin"));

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
        assert!(!ROUTE_CABLE_LABEL.contains("default"));
        assert_eq!(ROUTE_PLUGIN_LABEL, "OBS plugin (direct)");
        assert!(!ROUTE_PLUGIN_LABEL.contains("(default)"));
        assert_eq!(ROUTE_PLUGIN_BADGE, Some("Default"));
        assert!(ROUTE_PLUGIN_DESC.contains("needs the bundled plugin"));
        assert!(ROUTE_CABLE_DESC.contains("VB-Cable"));
        assert!(ROUTE_CABLE_DESC.contains("OBS 28+"));
        assert!(ROUTE_PLUGIN_HINT.contains("needs the bundled OBS plugin"));
        assert_eq!(
            crate::api::obs_source_name("", AudioRoute::ObsPlugin),
            "Scene Music (Direct)"
        );
        assert_eq!(PROTOCOL_VERSION, 1);
    }
}
