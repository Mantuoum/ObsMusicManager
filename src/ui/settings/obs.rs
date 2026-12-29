//! Settings → OBS: the guided OBS setup card (progress header, numbered checklist with the
//! active step expanded as the step-by-step wizard panel, large audio-route tiles), the Done
//! summary with its three action tiles (Connect to OBS, OBS plugin, OBS source) and the Manage
//! & details cards (connection fields, audio route, plugin details/installer with periodic
//! OBS plugin-kind detection health, automatic source management switch, and scene
//! exclusions). Manage & details stays reachable below the wizard while setup is incomplete,
//! skipping only the card whose step is already expanded inline.

use rune::{
    col, el, icon, row, text, Color, Cursor, El, FileDialogOptions, Key, KeyEvent, TextStyle, Tx,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner, TextInput};

use super::super::theme::{Heights, Pal, Radius, Space, Widths};
use super::super::widgets::{self, *};
use super::super::{toast, toast_error, toast_info, AppState, Confirm, WizardStep};
use super::common::{
    cta_button, field_block, heading_style, message_card, nav_button, step_title_style,
};
use super::source_management;
use crate::api::{
    obs_source_name, AudioRoute, Command, ObsKind, ObsState, PendingPluginAction,
    PluginInstallState, PluginInstallView, PluginLinkState, PluginLinkView, Snapshot,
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

/// Plugin files are present on disk: current, newer compatible, or installed but not yet
/// connected to a source. Outdated (needs an update), Missing and error states are excluded.
fn plugin_files_ready(state: PluginInstallState) -> bool {
    matches!(
        state,
        PluginInstallState::Current
            | PluginInstallState::NewerCompatible
            | PluginInstallState::NoHandshake
    )
}

/// True when OBS reports that it has loaded the Obs Music Manager plugin input kind.
fn obs_has_plugin_kind(obs: &ObsState) -> bool {
    obs.connected && obs.plugin_kind_available == Some(true)
}

/// True when the plugin handshake is connected and speaks the current protocol and a current
/// or newer compatible version (mirrors `plugin_link_summary`'s Ok cases).
fn link_connected_healthy(link: &PluginLinkView) -> bool {
    if link.state != PluginLinkState::Connected || link.protocol != Some(PROTOCOL_VERSION) {
        return false;
    }
    let Some(spoken) = link
        .plugin_version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    else {
        return false;
    };
    matches!(
        compare_spoken_version(PROTOCOL_VERSION, spoken),
        Compatibility::Current | Compatibility::NewerCompatible
    )
}

/// True when a healthy current handshake settles the plugin even if installer discovery lags
/// (missing, no handshake or outdated) and no staged action is pending. Incompatible, error or
/// working install states keep their own status.
fn plugin_health_override(link: &PluginLinkView, install: &PluginInstallView) -> bool {
    link_connected_healthy(link)
        && install.pending.is_none()
        && matches!(
            install.state,
            PluginInstallState::Current
                | PluginInstallState::NewerCompatible
                | PluginInstallState::Missing
                | PluginInstallState::NoHandshake
                | PluginInstallState::Outdated
        )
}

/// Link-card label while the pipe is listening (no handshake yet), made state-aware from the
/// install state and OBS's periodic plugin-kind detection so the link card, details card and
/// checklist never contradict each other.
fn listening_link_label(
    obs: &ObsState,
    install_state: PluginInstallState,
) -> (&'static str, StatusTone) {
    if plugin_files_ready(install_state) {
        if !obs.connected {
            return (
                "Installed \u{2014} connect to OBS to check",
                StatusTone::Info,
            );
        }
        if obs_has_plugin_kind(obs) {
            return (
                "Loaded in OBS \u{2014} waiting for a source",
                StatusTone::Ok,
            );
        }
        return (
            "Installed \u{2014} restart OBS to load it",
            StatusTone::Info,
        );
    }
    match install_state {
        PluginInstallState::Missing => ("Plugin not installed", StatusTone::Warn),
        PluginInstallState::UnsupportedObs => {
            ("OBS 33+ required for the plugin", StatusTone::Error)
        }
        PluginInstallState::Error => ("Plugin setup error", StatusTone::Error),
        PluginInstallState::Incompatible => (INCOMPATIBLE_LABEL, StatusTone::Error),
        other => plugin_install_summary(other),
    }
}

/// Map the plugin link handshake to an honest status line (protocol/version compatibility and
/// error detail), using OBS's plugin-kind detection while no handshake exists yet. `pending`
/// keeps the older-plugin line neutral/staged when an upgrade is already queued instead of
/// repeating restart instructions.
fn plugin_link_summary(
    obs: &ObsState,
    link: &PluginLinkView,
    bundled_version: &str,
    install_state: PluginInstallState,
    pending: Option<PendingPluginAction>,
) -> StatusSummary {
    match link.state {
        PluginLinkState::Listening => {
            let (label, tone) = listening_link_label(obs, install_state);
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
                label: INCOMPATIBLE_LABEL.to_string(),
                tone: StatusTone::Error,
                detail: link_detail(link),
            },
        },
        PluginLinkState::Incompatible => StatusSummary {
            label: INCOMPATIBLE_LABEL.to_string(),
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

/// Context-aware overall plugin status combining install files, OBS plugin-kind detection and
/// the source handshake. This is the single primary status line for the wizard step, details
/// card, Done tile and checklist row.
fn plugin_health_summary(
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> StatusSummary {
    plugin_link_summary(
        obs,
        link,
        &install.bundled_plugin_version,
        install.state,
        install.pending,
    )
}

/// True when the OBS plugin step is complete on the plugin route: either a healthy current
/// handshake with no pending action (regardless of lagging installer discovery), or OBS
/// reports the plugin kind loaded and the installed files are ready (so setup can advance
/// before a playback source creates the pipe handshake). An outdated/incompatible/error
/// handshake never counts as done.
fn plugin_step_done(obs: &ObsState, link: &PluginLinkView, install: &PluginInstallView) -> bool {
    if plugin_health_override(link, install) {
        return true;
    }
    let bad_link = matches!(
        link.state,
        PluginLinkState::Incompatible | PluginLinkState::Error
    ) || (link.state == PluginLinkState::Connected && !link_connected_healthy(link));
    obs_has_plugin_kind(obs) && plugin_files_ready(install.state) && !bad_link
}

/// Label and tone for each OBS plugin install/update state (plain language, no protocol
/// numbers or repeated instructions). State-only fallback; UI status lines use
/// `plugin_health_summary` so OBS detection and the handshake are taken into account.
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
        PluginInstallState::Current | PluginInstallState::NoHandshake => "Reinstall plugin",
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
            "The installed plugin is incompatible; update the app, or uninstall and reinstall the bundled plugin (existing files are kept until then)"
                .to_string()
        }
        PluginInstallState::NewerCompatible => {
            "The installed plugin is newer and compatible \u{2014} no update is needed".to_string()
        }
        PluginInstallState::UnsupportedObs => {
            "OBS 33 or newer is required to install the plugin".to_string()
        }
        PluginInstallState::Current | PluginInstallState::NoHandshake => format!(
            "Reinstall the bundled plugin v{} into the OBS plugin folder (ProgramData for regular OBS, or <OBS folder>\\plugins for portable OBS). Windows may ask for administrator permission (UAC). Connected OBS is restarted only when idle; while streaming or recording the update is deferred. Nothing is installed automatically and other plugins are never touched.",
            install.bundled_plugin_version
        ),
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
/// the state line at most), aware of OBS's plugin-kind detection so it never asks for a restart
/// once OBS reports the plugin loaded or when it cannot check because OBS is offline.
fn custom_install_detail(
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> Option<&'static str> {
    match install.state {
        PluginInstallState::NoHandshake => {
            if link_connected_healthy(link) {
                None
            } else if obs_has_plugin_kind(obs) {
                Some("Set up OBS source to connect to the plugin.")
            } else if !obs.connected {
                None
            } else {
                Some("Restart OBS to load the plugin, then set up OBS source.")
            }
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

// ---------------------------------------------------------------------------------------
// Guided OBS setup — numbered checklist + step-by-step wizard, audio-route tiles, the Done
// action tiles and the quiet Manage & details cards.
// ---------------------------------------------------------------------------------------

/// Visible wizard steps for `route`, in order, ending with the `Done` milestone. The plugin
/// install step only exists on the OBS plugin (direct) route.
fn step_list(route: AudioRoute) -> Vec<WizardStep> {
    let mut steps = vec![WizardStep::Connect, WizardStep::Route];
    if route == AudioRoute::ObsPlugin {
        steps.push(WizardStep::Plugin);
    }
    steps.push(WizardStep::Source);
    steps.push(WizardStep::Done);
    steps
}

/// Numbered steps (the real setup work; excludes the `Done` milestone).
fn numbered_steps(route: AudioRoute) -> usize {
    step_list(route)
        .iter()
        .filter(|step| **step != WizardStep::Done)
        .count()
}

/// 1-based position of `step` in the numbered steps, `None` for `Done`.
fn step_number(route: AudioRoute, step: WizardStep) -> Option<usize> {
    if step == WizardStep::Done {
        return None;
    }
    step_list(route)
        .iter()
        .filter(|s| **s != WizardStep::Done)
        .position(|s| *s == step)
        .map(|i| i + 1)
}

/// Step before `step` in the visible list, if any (extends only from real steps, never `Done`).
fn prev_step(route: AudioRoute, step: WizardStep) -> Option<WizardStep> {
    let steps = step_list(route);
    let i = steps.iter().position(|s| *s == step)?;
    i.checked_sub(1).and_then(|j| steps.get(j).copied())
}

/// Step after `step` in the visible list, if any (extends only from real steps, never `Done`).
fn next_step(route: AudioRoute, step: WizardStep) -> Option<WizardStep> {
    let steps = step_list(route);
    let i = steps.iter().position(|s| *s == step)?;
    steps.get(i + 1).copied()
}

/// Checklist title of a step: the numbered checklist rows, the panel kicker and the
/// accessible names of the steps.
fn step_title(step: WizardStep) -> &'static str {
    match step {
        WizardStep::Connect => "Connect to OBS",
        WizardStep::Route => "Audio route",
        WizardStep::Plugin => "Install the OBS plugin",
        WizardStep::Source => "Set up OBS source",
        WizardStep::Done => "Done",
    }
}

/// Short label of a step (stepper names, Continue tooltips, Continue-to hints).
fn step_label(step: WizardStep) -> &'static str {
    match step {
        WizardStep::Connect => "Connect",
        WizardStep::Route => "Audio route",
        WizardStep::Plugin => "Install plugin",
        WizardStep::Source => "Set up source",
        WizardStep::Done => "Done",
    }
}

/// Key/URL slug of a wizard step (`obs-wizard-step-<slug>`).
fn step_slug(step: WizardStep) -> &'static str {
    match step {
        WizardStep::Connect => "connect",
        WizardStep::Route => "route",
        WizardStep::Plugin => "plugin",
        WizardStep::Source => "source",
        WizardStep::Done => "done",
    }
}

/// What the snapshot says about how far OBS setup has got. Pure; drives both the automatic
/// step (first unfinished one, or `Done`) and the checklist's done marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SetupProgress {
    route: AudioRoute,
    connected: bool,
    plugin_done: bool,
    source_done: bool,
}

impl SetupProgress {
    /// Snapshot-driven progress: the source step also counts live presence (the active
    /// route's source exists and is enabled in every non-excluded scene whose bound
    /// playlist has songs), so returning/reconnected users with a working source see the
    /// completed summary without having to press "Set up OBS source" again.
    fn for_snapshot(snap: &Snapshot, route: AudioRoute, excluded: &[String]) -> Self {
        let obs = &snap.obs;
        let source_done = wizard_source_ready(
            obs,
            obs.setup_message.as_deref(),
            obs.setup_ok,
            excluded,
            |scene| source_management::scene_has_songs(&snap.playlists, scene),
        );
        Self::with_source(
            obs,
            route,
            &snap.plugin_install,
            &snap.plugin_link,
            source_done,
        )
    }

    /// Progress from a transient "Set up OBS source" result only (used by tests and
    /// callers without playlists/scene presence).
    #[cfg(test)]
    fn new(
        obs: &ObsState,
        route: AudioRoute,
        install: &PluginInstallView,
        link: &PluginLinkView,
    ) -> Self {
        Self::with_source(
            obs,
            route,
            install,
            link,
            setup_source_succeeded(obs.setup_message.as_deref(), obs.setup_ok),
        )
    }

    fn with_source(
        obs: &ObsState,
        route: AudioRoute,
        install: &PluginInstallView,
        link: &PluginLinkView,
        source_done: bool,
    ) -> Self {
        // The plugin step is complete once OBS either talks to a healthy current (or newer
        // compatible) plugin with no pending action, even if installer discovery lags, or
        // reports the plugin kind loaded with ready files (before a playback source creates
        // the handshake). VB-Cable needs no plugin at all.
        let plugin_done = route == AudioRoute::Cable || plugin_step_done(obs, link, install);
        SetupProgress {
            route,
            connected: obs.connected,
            plugin_done,
            source_done,
        }
    }

    fn plugin_needed(&self) -> bool {
        self.route == AudioRoute::ObsPlugin
    }

    /// Every real step is finished (plugin step only counts on the plugin route).
    fn complete(&self) -> bool {
        self.connected && self.plugin_done && self.source_done
    }

    /// The route step is settled once the user confirmed it, already proved it by finishing
    /// the plugin step, or deliberately picked the non-default VB-Cable route.
    fn route_done(&self, route_confirmed: bool) -> bool {
        self.route == AudioRoute::Cable || self.plugin_done || route_confirmed
    }

    fn step_done(&self, step: WizardStep, route_confirmed: bool) -> bool {
        match step {
            WizardStep::Connect => self.connected,
            WizardStep::Route => self.route_done(route_confirmed),
            WizardStep::Plugin => self.plugin_done,
            WizardStep::Source => self.source_done,
            WizardStep::Done => self.complete(),
        }
    }

    /// Number of numbered steps that are already done (for the setup card summary line).
    fn done_count(&self, route_confirmed: bool) -> usize {
        step_list(self.route)
            .iter()
            .filter(|step| **step != WizardStep::Done)
            .filter(|step| self.step_done(**step, route_confirmed))
            .count()
    }

    /// First unfinished step, or `Done` when setup is complete: offline → Connect; connected
    /// with the default route not yet confirmed → Route; plugin missing/outdated → Plugin;
    /// source not set up yet → Source.
    fn auto_step(&self, route_confirmed: bool) -> WizardStep {
        if self.complete() {
            return WizardStep::Done;
        }
        if !self.connected {
            return WizardStep::Connect;
        }
        if !self.route_done(route_confirmed) {
            return WizardStep::Route;
        }
        if self.plugin_needed() && !self.plugin_done {
            return WizardStep::Plugin;
        }
        WizardStep::Source
    }

    /// Step shown for an explicit user choice: `None` follows the automatic step; an explicit
    /// `Done` falls back to it while setup is incomplete; `Plugin` is ignored on VB-Cable.
    fn resolve(&self, explicit: Option<WizardStep>, route_confirmed: bool) -> WizardStep {
        match explicit {
            Some(WizardStep::Done) if self.complete() => WizardStep::Done,
            Some(WizardStep::Done) | None => self.auto_step(route_confirmed),
            Some(WizardStep::Plugin) if !self.plugin_needed() => self.auto_step(route_confirmed),
            Some(step) => step,
        }
    }
}

/// True when `obs.setup_message` reports a failed setup/removal result (a message with
/// `setup_ok == false`).
fn setup_failed(obs: &ObsState) -> bool {
    !obs.setup_ok
        && obs
            .setup_message
            .as_deref()
            .is_some_and(|m| !m.trim().is_empty())
}

/// True when `setup_message` is a successful "Set up OBS source" result. OBS worker setup
/// messages start with "Created ", "Updated ", "Plugin source '" or the quoted source name
/// followed by " already exists"; source-removal results share the same field but start with
/// "Removed", "No source named", a curly-quoted source name or "Could not".
fn setup_source_succeeded(message: Option<&str>, ok: bool) -> bool {
    if !ok {
        return false;
    }
    let Some(message) = message.map(str::trim) else {
        return false;
    };
    message.starts_with("Created ")
        || message.starts_with("Updated ")
        || message.starts_with("Plugin source '")
        || (message.starts_with('\'') && message.contains(" already exists"))
}

/// Live source readiness from `ObsState.source_presence`: the active route's source
/// exists with the route's kind, and every non-excluded OBS scene whose bound playlist
/// has at least one item has the source present and enabled (a disabled item is not
/// usable audio, and auto-management never re-enables it). With zero such scenes an
/// existing source is enough.
fn live_source_ready(
    obs: &ObsState,
    excluded: &[String],
    has_songs: impl Fn(&str) -> bool,
) -> bool {
    if !obs.source_presence.source_found {
        return false;
    }
    obs.scenes
        .iter()
        .filter(|scene| !excluded.iter().any(|name| name == *scene))
        .filter(|scene| has_songs(scene))
        .all(|scene| obs.source_presence.enabled_in(scene))
}

/// True when the source step is complete: a successful "Set up OBS source" result in
/// this session, or the live presence check (so reconnect/returning users with a
/// working source complete setup too).
fn wizard_source_ready(
    obs: &ObsState,
    setup_message: Option<&str>,
    setup_ok: bool,
    excluded: &[String],
    has_songs: impl Fn(&str) -> bool,
) -> bool {
    setup_source_succeeded(setup_message, setup_ok) || live_source_ready(obs, excluded, has_songs)
}

/// Non-empty automatic source sync error reported by the engine (`obs.auto_source_error`).
fn auto_source_error(obs: &ObsState) -> Option<&str> {
    obs.auto_source_error
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
}

/// True when the optional VB-Cable route card should warn that the OBS plugin tile
/// needs the bundled plugin: only while the plugin is not installed/current (a current
/// or newer compatible plugin contradicts the hint).
fn route_plugin_hint_visible(route: AudioRoute, install: &PluginInstallView) -> bool {
    route == AudioRoute::Cable
        && matches!(
            install.state,
            PluginInstallState::Working
                | PluginInstallState::Missing
                | PluginInstallState::NoHandshake
                | PluginInstallState::Outdated
                | PluginInstallState::Incompatible
                | PluginInstallState::RestartRequired
                | PluginInstallState::UpdateDeferred
                | PluginInstallState::NeedsElevation
                | PluginInstallState::UnsupportedObs
                | PluginInstallState::Error
        )
}

/// Opens `step` from a checklist row or the Done pill: `Done` returns to the summary (only
/// offered when setup is complete); jumping past the route step confirms the current route
/// choice.
fn goto_step(s: &mut AppState, step: WizardStep) {
    match step {
        WizardStep::Done => {
            s.obs_route_confirmed = true;
            s.obs_wizard_step = None;
        }
        WizardStep::Route => s.obs_wizard_step = Some(WizardStep::Route),
        WizardStep::Connect => s.obs_wizard_step = Some(WizardStep::Connect),
        WizardStep::Plugin | WizardStep::Source => {
            s.obs_route_confirmed = true;
            s.obs_wizard_step = Some(step);
        }
    }
}

/// Step shown after pressing Continue on `step`: the next real step in the list, or `None`
/// after the last step (follow the automatic step, which is the Done summary once complete).
fn continue_target(route: AudioRoute, step: WizardStep) -> Option<WizardStep> {
    next_step(route, step).filter(|next| *next != WizardStep::Done)
}

/// Continue (or Finish) on the current step: confirm the route choice on the route step, then
/// show the next step; Finish on the last step follows the automatic step (the Done summary
/// once setup is complete). While editing a finished setup this walks the remaining steps.
fn wizard_continue(s: &mut AppState, step: WizardStep) {
    if step == WizardStep::Route {
        s.obs_route_confirmed = true;
    }
    s.obs_wizard_step = continue_target(s.settings().audio_route, step);
}

/// Back to the previous visible step (pinned so the auto step cannot bounce forward again).
fn wizard_back(s: &mut AppState, step: WizardStep) {
    if let Some(prev) = prev_step(s.settings().audio_route, step) {
        s.obs_wizard_step = Some(prev);
    }
}

/// "Edit setup" on the summary: reopen the wizard at the Audio route step.
fn reopen_wizard(s: &mut AppState) {
    s.obs_route_confirmed = true;
    s.obs_wizard_step = Some(WizardStep::Route);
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
const ROUTE_PLUGIN_DESC: &str = "Direct to OBS \u{00b7} needs the bundled plugin";
const ROUTE_CABLE_DESC: &str = "Works with OBS 28+ \u{00b7} needs VB-Audio Virtual Cable";
const ROUTE_PLUGIN_HINT: &str = "OBS plugin (direct) needs the bundled OBS plugin.";
const INCOMPATIBLE_LABEL: &str =
    "OBS plugin incompatible \u{2014} update the app or reinstall the plugin";
const PORT_ERROR: &str = "Port must be a number from 1 to 65535";

/// Validation message from the wizard's Connect-step drafts, or `None` when host/port/source
/// are usable (port in 1..=65535).
fn connect_form_error(port_text: &str) -> Option<&'static str> {
    match port_text.trim().parse::<u16>() {
        Ok(0) | Err(_) => Some(PORT_ERROR),
        Ok(_) => None,
    }
}

fn save_obs(s: &mut AppState, tx: &mut Tx) -> bool {
    if let Some(error) = connect_form_error(&s.obs_port.text) {
        s.obs_connect_error = Some(error.to_string());
        toast_error(s, tx, error);
        return false;
    }
    // `connect_form_error` accepted the draft, so the trimmed port parses and is non-zero.
    let Ok(port) = s.obs_port.text.trim().parse::<u16>() else {
        return false;
    };
    s.obs_connect_error = None;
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

/// Wizard Connect step primary action: save the fields, then ask the OBS worker to reconnect.
fn connect_obs(s: &mut AppState, tx: &mut Tx) {
    if save_obs(s, tx) {
        s.send(Command::ReconnectObs);
        toast_info(s, tx, "Connecting to OBS\u{2026}");
    }
}

/// Save the fields and reconnect (the Reconnect action on connected states).
fn reconnect_obs(s: &mut AppState, tx: &mut Tx) {
    if save_obs(s, tx) {
        s.send(Command::ReconnectObs);
        toast_info(s, tx, "Reconnecting to OBS\u{2026}");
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
        .control_size(ControlSize::Regular)
        .icon(&widgets::FOLDER)
        .help("Pick a portable or custom OBS folder that contains obs64.exe. The app validates the folder and remembers it as the plugin target.")
        .on_press(choose_obs_folder)
}

/// Label, badge and one-line tagline of an audio route.
struct RouteCopy {
    label: &'static str,
    badge: Option<&'static str>,
    desc: &'static str,
}

fn route_copy(route: AudioRoute) -> RouteCopy {
    match route {
        AudioRoute::ObsPlugin => RouteCopy {
            label: ROUTE_PLUGIN_LABEL,
            badge: ROUTE_PLUGIN_BADGE,
            desc: ROUTE_PLUGIN_DESC,
        },
        AudioRoute::Cable => RouteCopy {
            label: ROUTE_CABLE_LABEL,
            badge: None,
            desc: ROUTE_CABLE_DESC,
        },
    }
}

/// Accessible name of a route tile: names the default badge in words.
fn route_a11y_label(route: AudioRoute) -> String {
    let copy = route_copy(route);
    match copy.badge {
        Some(b) => format!("{}, {}", copy.label, b.to_ascii_lowercase()),
        None => copy.label.to_string(),
    }
}

/// Small square icon badge used on route tiles and Done action tiles.
fn icon_badge(
    glyph: &'static rune::Icon,
    size: f32,
    glyph_size: f32,
    fill: Color,
    ink: Color,
) -> El {
    el().size(size, size)
        .shrink_by(0.0)
        .radius(Radius::MD)
        .fill(fill)
        .center()
        .child(icon(glyph, glyph_size).color(ink))
}

/// Pill-shaped status chip with a tone dot and a short label (setup card badge and Done
/// action tiles).
fn status_pill(k: &Kit, p: &Pal, tone: StatusTone, label: &str, key: &str) -> El {
    let fill = match tone {
        StatusTone::Ok => p.accent.alpha(0.16),
        StatusTone::Info => p.card_hover,
        StatusTone::Warn => p.amber.alpha(0.16),
        StatusTone::Error => p.red.alpha(0.16),
    };
    row()
        .key(key)
        .label(label.to_string())
        .h(Heights::STATUS_PILL)
        .px(Space::MD)
        .gap(Space::SM)
        .center_y()
        .shrink()
        .radius(Radius::PILL)
        .fill(fill)
        .child(dot(tone.dot_color(p), 7.0))
        .child(
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(tone.text_color(p))
                .nowrap(),
        )
}

/// Selected-route check disc: accent disc with a check, or an empty outlined ring.
fn check_badge(p: &Pal, active: bool) -> El {
    if active {
        el().size(Heights::CHECK_BADGE, Heights::CHECK_BADGE)
            .shrink_by(0.0)
            .radius(Radius::PILL)
            .fill(p.accent)
            .center()
            .child(icon(&widgets::CHECK, 14.0).color(p.on_accent()))
    } else {
        el().size(Heights::CHECK_BADGE, Heights::CHECK_BADGE)
            .shrink_by(0.0)
            .radius(Radius::PILL)
            .border(1.5, p.border)
            .center()
            .child(el())
    }
}

/// Quiet full-width secondary action row inside a Done action tile (ghost text + icon, 32 px
/// hit area, hover/press overlay, danger ink for destructive actions, Enter/Space activation).
#[allow(clippy::too_many_arguments)]
fn quiet_action(
    key: &str,
    label: &str,
    glyph: &'static rune::Icon,
    enabled: bool,
    danger: bool,
    help: String,
    k: &Kit,
    p: &Pal,
    on_press: impl Fn(&mut AppState, &mut Tx) + Clone + 'static,
) -> El {
    let ink = if !enabled {
        p.faint
    } else if danger {
        p.red_text()
    } else {
        p.text
    };
    let row_el = row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .help(help)
        .focusable(enabled)
        .disabled(!enabled)
        .w_full()
        .min_w(0.0)
        .h(Heights::SETUP_ROW)
        .px(Space::XS)
        .gap(Space::SM)
        .center_y()
        .radius(Radius::MD)
        .fill(Color::TRANSPARENT)
        .child(icon(glyph, 14.0).color(if enabled && danger { p.red } else { ink }))
        .child(
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(ink)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if enabled {
        let press = on_press.clone();
        widgets::key_activate(
            row_el
                .cursor(Cursor::Pointer)
                .hover(p.hover())
                .press(p.press())
                .on_press(on_press),
            move |s, tx| press(s, tx),
        )
    } else {
        row_el
    }
}

/// Title style of route tiles and Done action tiles.
fn tile_title_style(k: &Kit) -> TextStyle {
    TextStyle {
        size: 15.0,
        weight: 600.0,
        line_height: 20.0,
        ..k.ty.ui_medium
    }
}

/// Title style of the "OBS setup" card header.
fn setup_title_style(k: &Kit) -> TextStyle {
    TextStyle {
        size: 15.0,
        weight: 600.0,
        line_height: 20.0,
        ..k.ty.ui_medium
    }
}

/// Selectable audio-route tile: icon badge, title with an optional "Default" pill, selected
/// check disc and a one-line tagline. Pointer press selects the route, Enter/Space activates
/// it, and arrow keys move between the two routes with focus.
fn route_tile(k: &Kit, p: &Pal, route: AudioRoute, active: bool) -> El {
    let copy = route_copy(route);
    let glyph: &'static rune::Icon = match route {
        AudioRoute::ObsPlugin => &widgets::PLUG,
        AudioRoute::Cable => &widgets::CABLE,
    };
    let tile = col()
        .key(format!("obs-route-{}", route_slug(route)))
        .role("radio")
        .label(route_a11y_label(route))
        .checked(active)
        .help(if active {
            format!("{} is selected. {}", copy.label, copy.desc)
        } else {
            format!("Use {}. {}", copy.label, copy.desc)
        })
        .focusable(true)
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::SM)
        .padding(Space::LG)
        .radius(Radius::XL)
        .fill(if active { p.selected_fill() } else { p.card })
        .border(
            if active { 2.0 } else { 1.0 },
            if active { p.accent } else { p.border_soft },
        )
        .hover(p.hover())
        .press(p.press())
        .on_press(move |s: &mut AppState| {
            s.set_audio_route(route);
        })
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(icon_badge(
                    glyph,
                    Heights::ROUTE_BADGE,
                    20.0,
                    if active { p.accent } else { p.card_hover },
                    if active { p.on_accent() } else { p.muted },
                ))
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(Space::SM)
                        .center_y()
                        .child(
                            text(copy.label)
                                .font(tile_title_style(k))
                                .color(p.text)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(match copy.badge {
                            Some(b) => pill(b, p.accent_soft, p.accent_text(), k.ty.small_medium),
                            None => el(),
                        }),
                )
                .child(check_badge(p, active)),
        )
        .child(text(copy.desc).font(k.ty.small).color(p.muted).wrap());
    let tile = widgets::key_activate(tile, move |s: &mut AppState, _tx: &mut Tx| {
        s.set_audio_route(route);
    });
    tile.chain_on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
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

/// Connection fields (Host, Port, Password, Source name). `compact` is the wizard Connect
/// step layout: two rows (Host + Port, Password + Source name) without hint labels and
/// without a Save button (the step's "Save & Connect" CTA saves). Otherwise these are the
/// expanded management fields with hints and an inline Save button when `include_save`.
/// `submit` runs when Enter is pressed inside any field.
fn obs_fields_body(
    k: &Kit,
    p: &Pal,
    s: &AppState,
    include_save: bool,
    compact: bool,
    submit: fn(&mut AppState, &mut Tx),
) -> El {
    let host_input = TextInput::new(&s.obs_host)
        .label("OBS WebSocket host")
        .placeholder("127.0.0.1")
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.obs_host)
        .on_submit(submit)
        .build(k)
        .key("obs-host");
    let port_input = TextInput::new(&s.obs_port)
        .label("OBS WebSocket port")
        .placeholder("4455")
        .width(Some(Widths::FIELD_PORT))
        .on_edit(|s: &mut AppState| &mut s.obs_port)
        .on_submit(submit)
        .build(k)
        .key("obs-port");
    let password_input = TextInput::new(&s.obs_password)
        .label("OBS WebSocket password")
        .placeholder("OBS WebSocket password")
        .secure()
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.obs_password)
        .on_submit(submit)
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
        .on_submit(submit)
        .build(k)
        .key("obs-source");
    let host_port_row = row()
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
        );
    if compact {
        // Wizard Connect step: Host + Port, then Password + Source name.
        return col()
            .key("obs-wizard-fields")
            .w_full()
            .min_w(0.0)
            .gap(Space::SM)
            .child(host_port_row)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(Space::LG)
                    .items_start()
                    .child(field_block(k, p, "Password", None, password_input))
                    .child(field_block(k, p, "Source name", None, source_input)),
            );
    }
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
                .control_size(ControlSize::Regular)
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
        .child(host_port_row)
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
/// `Connection 127.0.0.1:4455  [Save OBS settings]  Edit/Done`. Save only shows while the
/// fields are expanded (`open`) — a collapsed row has nothing to save, and the wizard
/// Connect step saves its own fields with "Save & Connect".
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
        .h(Heights::SETTINGS_BUTTON)
        .px(Space::MD)
        .gap(Space::MD)
        .center_y()
        .radius(Radius::LG)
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
    let mut header = row()
        .key("obs-connection-header")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(toggle);
    if open {
        header = header.child(
            Button::new("Save OBS settings")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .icon(&widgets::CHECK)
                .help("Save the OBS connection fields")
                .on_press(apply_obs)
                .build(k)
                .key("obs-save"),
        );
    }
    header
}

/// Outcome of a compact checklist row for its number/check indicator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepMark {
    Done,
    Upcoming,
}

impl StepMark {
    fn of(done: bool) -> Self {
        if done {
            StepMark::Done
        } else {
            StepMark::Upcoming
        }
    }

    fn done(self) -> bool {
        self == StepMark::Done
    }
}

/// One-line live connection status ("Connected to OBS (WebSocket 5.5.0)" etc.).
fn obs_connection_line(obs: &ObsState) -> String {
    if !obs.connected {
        "Not connected".to_string()
    } else if obs.version.is_empty() {
        "Connected to OBS".to_string()
    } else {
        // `obs.version` is the obs-websocket protocol version, not the OBS Studio version.
        format!("Connected to OBS (WebSocket {})", obs.version)
    }
}

/// True when OBS reported a connection error line.
fn obs_has_error(obs: &ObsState) -> bool {
    obs.error
        .as_deref()
        .map(str::trim)
        .is_some_and(|e| !e.is_empty())
}

/// Route display name.
fn route_title(route: AudioRoute) -> &'static str {
    match route {
        AudioRoute::ObsPlugin => ROUTE_PLUGIN_LABEL,
        AudioRoute::Cable => ROUTE_CABLE_LABEL,
    }
}

/// Title + one-line explanation of each wizard step's panel.
fn step_heading(
    step: WizardStep,
    route: AudioRoute,
    connected: bool,
    _plugin_source: &str,
    _cable_source: &str,
) -> (String, String) {
    match step {
        WizardStep::Connect => {
            if connected {
                (
                    "OBS is connected".to_string(),
                    "Continue, or edit the connection below.".to_string(),
                )
            } else {
                (
                    "Connect to OBS".to_string(),
                    "Start OBS, then connect to its built-in WebSocket server.".to_string(),
                )
            }
        }
        WizardStep::Route => (
            "Choose how audio reaches OBS".to_string(),
            "Pick one \u{2014} you can switch any time.".to_string(),
        ),
        WizardStep::Plugin => (
            "Install the OBS plugin".to_string(),
            "OBS needs this plugin to receive music directly. Nothing is installed until you click."
                .to_string(),
        ),
        WizardStep::Source => {
            let desc = match route {
                AudioRoute::ObsPlugin => {
                    "Adds the plugin source to every scene, with monitoring off."
                }
                AudioRoute::Cable => {
                    "Adds an Audio Input Capture for CABLE Output to every scene, with monitoring off."
                }
            };
            ("Set up the music source".to_string(), desc.to_string())
        }
        WizardStep::Done => ("You\u{2019}re set up".to_string(), String::new()),
    }
}

/// Why Continue is still disabled on `step`, or `None` when the step is complete.
fn continue_block_reason(
    step: WizardStep,
    progress: &SetupProgress,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> Option<String> {
    if progress.step_done(step, false) && step != WizardStep::Route && step != WizardStep::Source {
        return None;
    }
    match step {
        WizardStep::Connect => Some("Connect to OBS to continue".to_string()),
        WizardStep::Route => None,
        WizardStep::Plugin => {
            if progress.plugin_done {
                None
            } else if install.state == PluginInstallState::Working {
                Some("Waiting for the plugin install to finish".to_string())
            } else if restart_obs_visible(install) {
                Some("Restart OBS to finish the plugin setup".to_string())
            } else if install.state == PluginInstallState::UnsupportedObs {
                Some("Switch to VB-Cable \u{2014} it works with OBS 28+".to_string())
            } else if install.state == PluginInstallState::Incompatible
                || link.state == PluginLinkState::Incompatible
            {
                Some("Update the app, or uninstall and reinstall the plugin".to_string())
            } else if link.state == PluginLinkState::Error {
                Some("Fix the plugin link error to continue".to_string())
            } else if plugin_files_ready(install.state) {
                if link.state == PluginLinkState::Connected {
                    Some("Update the plugin to continue".to_string())
                } else if !obs.connected {
                    Some("Connect to OBS to check the plugin".to_string())
                } else {
                    Some("Restart OBS to load the plugin".to_string())
                }
            } else if install.state == PluginInstallState::Outdated
                || link.state == PluginLinkState::Connected
            {
                Some("Update the plugin to continue".to_string())
            } else {
                Some("Install the plugin to continue".to_string())
            }
        }
        WizardStep::Source => {
            if progress.source_done {
                None
            } else if !progress.connected {
                Some("Connect to OBS first".to_string())
            } else if progress.plugin_needed() && !progress.plugin_done {
                Some("Finish the plugin step first".to_string())
            } else {
                Some("Set up the source to finish".to_string())
            }
        }
        WizardStep::Done => None,
    }
}

/// Compact settings card used on the OBS tab so the setup flow and the quiet Manage & details
/// controls stay compact. Uses the same palette tokens as the standard card.
fn compact_card(p: &Pal) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .padding(Space::LG)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
}

fn divider_el(p: &Pal) -> El {
    el().w_full().h(Heights::DIVIDER).fill(p.border_soft)
}

/// One-line live status of a checklist row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StepRowStatus {
    label: String,
    tone: StatusTone,
    done: bool,
}

/// Status text colour for a checklist step (Ok accent, Info muted, Warn/Error inks).
fn step_text_color(tone: StatusTone, p: &Pal) -> Color {
    match tone {
        StatusTone::Ok => p.accent_text(),
        StatusTone::Info => p.muted,
        StatusTone::Warn => p.amber_text(),
        StatusTone::Error => p.red_text(),
    }
}

/// Status-line key of a checklist step.
fn step_status_key(step: WizardStep) -> &'static str {
    match step {
        WizardStep::Connect => "obs-step-connect-status",
        WizardStep::Route => "obs-step-route-status",
        WizardStep::Plugin => "obs-step-plugin-status",
        WizardStep::Source => "obs-step-source-status",
        WizardStep::Done => "obs-step-done-status",
    }
}

/// Merged plugin link + install + OBS detection status for the checklist plugin row: done when
/// OBS reports the loaded plugin with ready files, or talks to a current plugin.
fn plugin_row_status(
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> StepRowStatus {
    let summary = plugin_health_summary(obs, link, install);
    let done = plugin_step_done(obs, link, install);
    let tone = if summary.tone == StatusTone::Ok && !done {
        StatusTone::Info
    } else {
        summary.tone
    };
    StepRowStatus {
        label: summary.label,
        tone,
        done,
    }
}

/// Status-line label of the Audio route checklist row: a settled route just names
/// itself; an upcoming/undecided plugin route adds the short "· default" hint so the
/// compact row is never blank-looking next to the other steps' statuses.
fn route_status_label(route: AudioRoute, done: bool) -> String {
    match route {
        AudioRoute::ObsPlugin if !done => format!("{} \u{00b7} default", ROUTE_PLUGIN_LABEL),
        _ => route_title(route).to_string(),
    }
}

/// Row status for one checklist step (the compact row and the Done action tiles share it).
fn checklist_status(
    step: WizardStep,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
    progress: &SetupProgress,
    route_confirmed: bool,
) -> StepRowStatus {
    match step {
        WizardStep::Connect => {
            let label = obs_connection_line(obs);
            if obs.connected {
                StepRowStatus {
                    label,
                    tone: StatusTone::Ok,
                    done: true,
                }
            } else {
                StepRowStatus {
                    label,
                    tone: if obs_has_error(obs) {
                        StatusTone::Error
                    } else {
                        StatusTone::Info
                    },
                    done: false,
                }
            }
        }
        WizardStep::Route => {
            let done = progress.route_done(route_confirmed);
            StepRowStatus {
                label: route_status_label(progress.route, done),
                tone: if done {
                    StatusTone::Ok
                } else {
                    StatusTone::Info
                },
                done,
            }
        }
        WizardStep::Plugin => plugin_row_status(obs, link, install),
        WizardStep::Source => {
            if progress.source_done {
                StepRowStatus {
                    label: "Added to scenes".to_string(),
                    tone: StatusTone::Ok,
                    done: true,
                }
            } else if setup_failed(obs) {
                StepRowStatus {
                    label: "Setup failed".to_string(),
                    tone: StatusTone::Error,
                    done: false,
                }
            } else if auto_source_error(obs).is_some() {
                StepRowStatus {
                    label: "Automatic source sync failed".to_string(),
                    tone: StatusTone::Error,
                    done: false,
                }
            } else if !obs.connected {
                StepRowStatus {
                    label: "Waiting for OBS".to_string(),
                    tone: StatusTone::Info,
                    done: false,
                }
            } else if progress.plugin_needed() && !progress.plugin_done {
                StepRowStatus {
                    label: "Waiting for OBS plugin".to_string(),
                    tone: StatusTone::Warn,
                    done: false,
                }
            } else {
                StepRowStatus {
                    label: "Ready to add".to_string(),
                    tone: StatusTone::Info,
                    done: false,
                }
            }
        }
        WizardStep::Done => StepRowStatus {
            label: "All set".to_string(),
            tone: StatusTone::Ok,
            done: progress.complete(),
        },
    }
}

/// Severity tone of a step's live state: drives the expanded panel tint and the card badge.
fn step_tone(
    step: WizardStep,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
    progress: &SetupProgress,
) -> StatusTone {
    match step {
        WizardStep::Connect => {
            if obs.connected {
                StatusTone::Ok
            } else if obs_has_error(obs) {
                StatusTone::Error
            } else {
                StatusTone::Info
            }
        }
        WizardStep::Route => StatusTone::Info,
        WizardStep::Plugin => plugin_row_status(obs, link, install).tone,
        WizardStep::Source => source_readiness(obs, link, install, progress).1,
        WizardStep::Done => StatusTone::Ok,
    }
}

/// Header status badge of the setup card ("In progress", "Needs attention", "Action needed").
fn setup_badge(
    k: &Kit,
    p: &Pal,
    label: &str,
    tone: StatusTone,
    glyph: Option<&'static rune::Icon>,
) -> El {
    let (fill, border, ink) = match tone {
        StatusTone::Ok if p.light => (p.accent_soft, p.accent, p.accent_text()),
        StatusTone::Ok => (p.accent, p.accent, p.on_accent()),
        StatusTone::Error => (p.red.alpha(0.16), p.red.alpha(0.6), p.red_text()),
        StatusTone::Warn => (p.amber.alpha(0.16), p.amber.alpha(0.55), p.amber_text()),
        StatusTone::Info => (p.accent_soft, p.accent.alpha(0.45), p.accent_text()),
    };
    let mut badge = row()
        .key("obs-setup-badge")
        .label(label.to_string())
        .h(Heights::STATUS_PILL)
        .px(Space::MD)
        .gap(Space::XS)
        .center_y()
        .shrink()
        .radius(Radius::PILL)
        .fill(fill)
        .border(1.0, border);
    if let Some(glyph) = glyph {
        badge = badge.child(icon(glyph, 13.0).color(ink));
    }
    badge.child(
        text(label.to_string())
            .font(k.ty.small_medium)
            .color(ink)
            .nowrap(),
    )
}

/// Summary line of the setup card header: how many numbered steps are done. The expanded
/// panel's number badge names the current step and the badge carries any warning/error state,
/// so the header never repeats the step title.
fn setup_summary(progress: &SetupProgress, route_confirmed: bool) -> String {
    let done = progress.done_count(route_confirmed);
    let total = numbered_steps(progress.route);
    format!("{done} of {total} done")
}

/// Progress bar of the setup card: one segment per numbered step, lit as steps complete and
/// tinted by the current step's tone while it is open.
fn setup_progress_bar(
    p: &Pal,
    progress: &SetupProgress,
    current: WizardStep,
    route_confirmed: bool,
    current_tone: StatusTone,
) -> El {
    let mut bar = row()
        .key("obs-setup-bar")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM);
    for step in step_list(progress.route) {
        if step == WizardStep::Done {
            continue;
        }
        let color = if step == current {
            match current_tone {
                StatusTone::Error => p.red,
                StatusTone::Warn => p.amber,
                _ => p.accent.alpha(0.55),
            }
        } else if progress.step_done(step, route_confirmed) {
            p.accent
        } else {
            p.border
        };
        bar = bar.child(
            el().key(format!("obs-setup-bar-{}", step_slug(step)))
                .grow(1.0)
                .h(Heights::PROGRESS_BAR)
                .radius(Radius::PILL)
                .fill(color),
        );
    }
    bar
}

/// Compact checklist row for a step that is not currently expanded: number/check indicator,
/// title and one-line live status. Focusable button that jumps to the step; Up/Left and
/// Down/Right move between the visible steps with focus.
#[allow(clippy::too_many_arguments)]
fn compact_step_row(
    k: &Kit,
    p: &Pal,
    route: AudioRoute,
    step: WizardStep,
    number: usize,
    total: usize,
    status: &StepRowStatus,
) -> El {
    let mark = StepMark::of(status.done);
    let done = mark.done();
    let marker = el()
        .size(Heights::CHECK_BADGE, Heights::CHECK_BADGE)
        .shrink_by(0.0)
        .radius(Radius::PILL)
        .fill(if done {
            p.accent_soft
        } else {
            Color::TRANSPARENT
        })
        .border(if done { 0.0 } else { 1.5 }, p.border)
        .center()
        .child(if done {
            icon(&widgets::CHECK, 13.0).color(p.accent_text())
        } else {
            text(number.to_string())
                .font(TextStyle {
                    size: 11.0,
                    weight: 600.0,
                    line_height: 14.0,
                    ..k.ty.small_medium
                })
                .color(p.faint)
        });
    let state_word = if done { "done" } else { "not done" };
    let row_el = row()
        .key(format!("obs-wizard-step-{}", step_slug(step)))
        .role("button")
        .label(format!(
            "Step {number} of {total}, {}, {state_word}",
            step_title(step)
        ))
        .help(format!("Show step {number}: {}", step_title(step)))
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .min_w(0.0)
        .h(Heights::SETUP_ROW)
        .px(Space::SM)
        .gap(Space::MD)
        .center_y()
        .radius(Radius::LG)
        .fill(Color::TRANSPARENT)
        .hover(p.hover())
        .press(p.press())
        .on_press(move |s: &mut AppState| goto_step(s, step))
        .child(marker)
        .child(
            text(step_title(step))
                .font(k.ty.ui_medium)
                .color(if done { p.text } else { p.muted })
                .nowrap(),
        )
        .child(
            text(status.label.clone())
                .key(step_status_key(step))
                .font(k.ty.small)
                .color(step_text_color(status.tone, p))
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(status.label.clone()),
        );
    let row_el = widgets::key_activate(row_el, move |s: &mut AppState, _tx: &mut Tx| {
        goto_step(s, step);
    });
    row_el.chain_on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
        let target = match ev.key {
            Key::Up | Key::Left => prev_step(route, step),
            Key::Down | Key::Right => next_step(route, step).filter(|t| *t != WizardStep::Done),
            _ => return false,
        };
        let Some(target) = target else {
            return false;
        };
        goto_step(s, target);
        tx.focus(format!("obs-wizard-step-{}", step_slug(target)), true);
        true
    })
}

/// Panel header of the current step: round number/check badge, a big friendly headline and a
/// concise one-line explanation.
fn wizard_panel_header(
    k: &Kit,
    p: &Pal,
    number: usize,
    _total: usize,
    title: &str,
    desc: &str,
    done: bool,
) -> El {
    let badge = el()
        .size(Heights::WIZARD_BADGE, Heights::WIZARD_BADGE)
        .shrink_by(0.0)
        .radius(Radius::PILL)
        .fill(if done { p.accent } else { p.accent_soft })
        .border(1.0, if done { p.accent } else { p.accent.alpha(0.45) })
        .center()
        .child(if done {
            icon(&CHECK, 20.0).color(p.on_accent())
        } else {
            text(number.to_string())
                .font(TextStyle {
                    size: 18.0,
                    weight: 600.0,
                    line_height: 22.0,
                    ..k.ty.ui_medium
                })
                .color(p.accent_text())
        });
    row()
        .key("obs-wizard-header")
        .w_full()
        .min_w(0.0)
        .gap(Space::LG)
        .center_y()
        .child(badge)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(Space::XXS)
                .child(
                    text(title.to_string())
                        .key("obs-wizard-title")
                        .font(step_title_style(k))
                        .color(p.text)
                        .wrap(),
                )
                .child(
                    text(desc.to_string())
                        .key("obs-wizard-desc")
                        .font(k.ty.ui)
                        .color(p.muted)
                        .wrap(),
                ),
        )
}

/// Pending OBS action handlers shared by the wizard steps and the Done action tiles.
fn install_plugin_action(s: &mut AppState, tx: &mut Tx) {
    s.send(Command::InstallOrUpdatePlugin);
    toast_info(
        s,
        tx,
        "Installing / updating the OBS plugin\u{2026} OBS may restart.",
    );
}

fn restart_obs_action(s: &mut AppState, tx: &mut Tx) {
    s.send(Command::RestartObsForPlugin);
    toast_info(s, tx, "Restarting OBS to finish the plugin update\u{2026}");
}

fn refresh_scenes_action(s: &mut AppState, tx: &mut Tx) {
    if !s.snap().obs.connected {
        return;
    }
    s.send(Command::RefreshObsScenes);
    toast_info(s, tx, "Requested the scene list from OBS");
}

/// Save the OBS fields, then run the route-aware source setup (idempotent).
fn setup_source_action(s: &mut AppState, tx: &mut Tx) {
    if !s.snap().obs.connected {
        return;
    }
    if save_obs(s, tx) {
        s.send(Command::SetupObsSource);
        toast_info(s, tx, "Setting up the OBS source\u{2026}");
    }
}

/// Save the OBS fields, then ask for confirmation before removing the active route's source
/// from every scene. Captures the route + base name from the optimistic settings overlay so
/// the dialog never names a stale snapshot source.
fn remove_source_action(s: &mut AppState, tx: &mut Tx) {
    if !s.snap().obs.connected {
        return;
    }
    if save_obs(s, tx) {
        let (route, base) = {
            let st = s.settings();
            (st.audio_route, st.obs_source_name.clone())
        };
        s.confirm = Some(Confirm::RemoveObsSource { route, base });
    }
}

fn refresh_scenes_button(k: &Kit, connected: bool) -> El {
    Button::new("Refresh scenes")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .help(if connected {
            "Ask OBS for the current scene list"
        } else {
            "OBS is offline \u{2014} reconnect first"
        })
        .disabled(!connected)
        .on_press(refresh_scenes_action)
        .build(k)
        .key("obs-refresh-scenes")
}

fn remove_source_button(k: &Kit, enabled: bool, help: String) -> El {
    Button::new("Remove source from all scenes")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .icon(&widgets::TRASH)
        .disabled(!enabled)
        .help(help)
        .on_press(remove_source_action)
        .build(k)
        .key("obs-remove-source")
}

fn uninstall_plugin_button(k: &Kit, install: &PluginInstallView) -> El {
    Button::new("Uninstall plugin")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .icon(&widgets::TRASH)
        .disabled(!uninstall_enabled(install))
        .help(uninstall_help(install))
        .on_press(|s: &mut AppState| {
            s.confirm = Some(Confirm::UninstallPlugin);
        })
        .build(k)
        .key("obs-plugin-uninstall")
}

/// Connection management block: `Connection 127.0.0.1:4455 [Save OBS settings] Edit/Done` with
/// the editable fields expanded while `obs_connection_open`.
fn connection_block(s: &AppState, k: &Kit, p: &Pal) -> El {
    let mut block = col()
        .key("obs-connection-card")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .child(connection_toggle_row(s, k, p, s.obs_connection_open));
    if s.obs_connection_open {
        block = block.child(obs_fields_body(k, p, s, false, false, apply_obs));
    }
    block
}

/// One editable line under the wizard actions (the "what clicking does" note, pending action
/// marker, guidance for disabled states).
fn note_row(
    k: &Kit,
    p: &Pal,
    key: &'static str,
    glyph: Option<&'static rune::Icon>,
    warn: bool,
    body: String,
) -> El {
    let mut row_el = row().w_full().min_w(0.0).gap(Space::SM).items_start();
    if let Some(g) = glyph {
        row_el = row_el.child(el().mt(Space::XXS).child(icon(g, 14.0).color(if warn {
            p.amber
        } else {
            p.accent
        })));
    } else {
        row_el = row_el.child(el().mt(Space::SM).child(dot(p.faint, 6.0)));
    }
    row_el.child(
        text(body)
            .key(key)
            .font(k.ty.small)
            .color(if warn { p.amber_text() } else { p.muted })
            .wrap()
            .grow(1.0)
            .min_w(0.0),
    )
}

fn error_line(k: &Kit, p: &Pal, key: &'static str, body: String) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .items_start()
        .child(
            el().mt(Space::XXS)
                .child(icon(&widgets::ERROR, 14.0).color(p.red)),
        )
        .child(
            text(body)
                .key(key)
                .font(k.ty.small)
                .color(p.red_text())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Inline validation error under the wizard's connection fields (invalid port).
fn connect_validation_error(k: &Kit, p: &Pal, message: &str) -> El {
    row()
        .key("obs-connect-error-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(icon(&widgets::WARNING, 14.0).color(p.red))
        .child(
            text(message)
                .key("obs-connect-error")
                .font(k.ty.small_medium)
                .color(p.red_text())
                .wrap(),
        )
}

/// Live status/result of a wizard step: the step's own content, optional big action row,
/// notes under the actions and an optional quiet details area below the navigation footer.
struct StepBody {
    content: Vec<El>,
    actions: Option<El>,
    notes: Vec<El>,
    details: Option<El>,
}

/// Step 1 — Connect: compact connection fields + big "Save & Connect" when offline, live
/// status + connection management when already connected.
fn connect_step(s: &AppState, k: &Kit, p: &Pal, obs: &ObsState) -> StepBody {
    let connected = obs.connected;
    let mut content: Vec<El> = Vec::new();
    if connected {
        content.push(
            row()
                .key("obs-status-row")
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .flex_wrap()
                .child(dot(p.accent, 10.0))
                .child(
                    text(obs_connection_line(obs))
                        .key("obs-status")
                        .font(k.ty.ui_medium)
                        .color(p.text)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new("Reconnect")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .icon(&widgets::REFRESH)
                        .help("Save these OBS settings and reconnect now")
                        .on_press(reconnect_obs)
                        .build(k)
                        .key("obs-reconnect"),
                )
                .child(refresh_scenes_button(k, true)),
        );
        if let Some(err) = &obs.error {
            content.push(error_line(k, p, "obs-error", format!("Last error: {err}")));
        }
        content.push(connection_block(s, k, p));
        return StepBody {
            content,
            actions: None,
            notes: Vec::new(),
            details: None,
        };
    }
    if let Some(err) = &obs.error {
        content.push(error_line(k, p, "obs-error", format!("Last error: {err}")));
    }
    content.push(obs_fields_body(k, p, s, false, true, connect_obs));
    if let Some(message) = &s.obs_connect_error {
        content.push(connect_validation_error(k, p, message));
    }
    let actions = row()
        .key("obs-wizard-actions")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .flex_wrap()
        .child(
            cta_button(
                "Save & Connect",
                &widgets::LINK,
                true,
                true,
                "Save the OBS connection details and connect now",
                connect_obs,
            )
            .build(k)
            .key("obs-connect-save"),
        );
    let notes = vec![note_row(
        k,
        p,
        "obs-connect-tip",
        None,
        false,
        "In OBS: Tools \u{2192} WebSocket Server Settings \u{2192} Enable WebSocket server."
            .to_string(),
    )];
    StepBody {
        content,
        actions: Some(actions),
        notes,
        details: None,
    }
}

/// Step 2 — Audio route: the two large audio-route tiles (icon badge, Default pill, check
/// disc, one-line tagline). The checklist rows below say what comes next.
fn route_step(k: &Kit, p: &Pal, route: AudioRoute) -> StepBody {
    let tiles = row()
        .key("obs-audio-route-options")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .child(route_tile(
            k,
            p,
            AudioRoute::ObsPlugin,
            route == AudioRoute::ObsPlugin,
        ))
        .child(route_tile(
            k,
            p,
            AudioRoute::Cable,
            route == AudioRoute::Cable,
        ));
    StepBody {
        content: vec![tiles],
        actions: None,
        notes: Vec::new(),
        details: None,
    }
}

/// Compact installed-files health chip for the plugin status block.
fn plugin_files_chip(link: &PluginLinkView, install: &PluginInstallView) -> (String, StatusTone) {
    // A healthy handshake proves the files are installed even when discovery lags.
    if link_connected_healthy(link)
        && matches!(
            install.state,
            PluginInstallState::Missing
                | PluginInstallState::NoHandshake
                | PluginInstallState::Outdated
        )
    {
        return ("Files: installed".to_string(), StatusTone::Ok);
    }
    let (label, tone) = match install.state {
        PluginInstallState::Idle => ("Files: not checked", StatusTone::Info),
        PluginInstallState::Working => ("Files: updating\u{2026}", StatusTone::Info),
        PluginInstallState::Missing => ("Files: not installed", StatusTone::Warn),
        PluginInstallState::NoHandshake => ("Files: installed", StatusTone::Ok),
        PluginInstallState::Current => ("Files: installed \u{00b7} up to date", StatusTone::Ok),
        PluginInstallState::NewerCompatible => {
            ("Files: installed \u{00b7} newer compatible", StatusTone::Ok)
        }
        PluginInstallState::Outdated => ("Files: update available", StatusTone::Warn),
        PluginInstallState::Incompatible => ("Files: incompatible", StatusTone::Error),
        PluginInstallState::RestartRequired => ("Files: update staged", StatusTone::Warn),
        PluginInstallState::UpdateDeferred => ("Files: update waiting for OBS", StatusTone::Warn),
        PluginInstallState::NeedsElevation => ("Files: permission needed", StatusTone::Warn),
        PluginInstallState::UnsupportedObs => ("Files: not checked", StatusTone::Info),
        PluginInstallState::Error => ("Files: setup error", StatusTone::Error),
    };
    (label.to_string(), tone)
}

/// Compact OBS plugin-kind detection chip (periodic `GetInputKindList` health).
fn plugin_obs_chip(obs: &ObsState, link: &PluginLinkView) -> (String, StatusTone) {
    if link.state == PluginLinkState::Connected || obs_has_plugin_kind(obs) {
        return ("OBS: plugin loaded".to_string(), StatusTone::Ok);
    }
    if !obs.connected {
        return ("OBS: connect to check".to_string(), StatusTone::Info);
    }
    match obs.plugin_kind_available {
        Some(true) => ("OBS: plugin loaded".to_string(), StatusTone::Ok),
        Some(false) => ("OBS: plugin not loaded".to_string(), StatusTone::Warn),
        None => ("OBS: checking\u{2026}".to_string(), StatusTone::Info),
    }
}

/// Compact source communication chip (pipe handshake state).
fn plugin_comm_chip(link: &PluginLinkView) -> (String, StatusTone) {
    match link.state {
        PluginLinkState::Connected => {
            if link_connected_healthy(link) {
                ("Source: connected".to_string(), StatusTone::Ok)
            } else if link.protocol == Some(PROTOCOL_VERSION) {
                let spoken = link
                    .plugin_version
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .unwrap_or("");
                if matches!(
                    compare_spoken_version(PROTOCOL_VERSION, spoken),
                    Compatibility::Outdated
                ) {
                    (
                        "Source: connected \u{00b7} older plugin".to_string(),
                        StatusTone::Warn,
                    )
                } else {
                    (
                        "Source: unrecognised version".to_string(),
                        StatusTone::Error,
                    )
                }
            } else {
                ("Source: incompatible".to_string(), StatusTone::Error)
            }
        }
        PluginLinkState::Listening => {
            ("Source: waiting for a source".to_string(), StatusTone::Info)
        }
        PluginLinkState::Incompatible => {
            ("Source: handshake rejected".to_string(), StatusTone::Error)
        }
        PluginLinkState::Error => ("Source: connection error".to_string(), StatusTone::Error),
    }
}

/// Small pill health chip with a tone dot and short label (files, OBS detection, source link).
fn plugin_health_chip(k: &Kit, p: &Pal, key: &'static str, label: String, tone: StatusTone) -> El {
    let (fill, border) = match tone {
        StatusTone::Ok => (p.accent.alpha(0.12), p.accent.alpha(0.35)),
        StatusTone::Info => (p.card_hover, p.border_soft),
        StatusTone::Warn => (p.amber.alpha(0.14), p.amber.alpha(0.4)),
        StatusTone::Error => (p.red.alpha(0.14), p.red.alpha(0.45)),
    };
    row()
        .label(label.clone())
        .h(Heights::STATUS_PILL)
        .px(Space::SM)
        .gap(Space::XS)
        .center_y()
        .shrink()
        .radius(Radius::PILL)
        .fill(fill)
        .border(1.0, border)
        .child(dot(tone.dot_color(p), Space::SM))
        .child(
            text(label)
                .key(key)
                .font(k.ty.small)
                .color(tone.text_color(p))
                .nowrap(),
        )
}

/// Compact secondary health chips: installed files, OBS plugin-kind detection and source link.
fn plugin_health_chips_row(
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> El {
    let (files_label, files_tone) = plugin_files_chip(link, install);
    let (obs_label, obs_tone) = plugin_obs_chip(obs, link);
    let (comm_label, comm_tone) = plugin_comm_chip(link);
    row()
        .key("obs-plugin-health")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .flex_wrap()
        .child(plugin_health_chip(
            k,
            p,
            "obs-plugin-files-status",
            files_label,
            files_tone,
        ))
        .child(plugin_health_chip(
            k,
            p,
            "obs-plugin-kind-status",
            obs_label,
            obs_tone,
        ))
        .child(plugin_health_chip(
            k,
            p,
            "obs-plugin-comm-status",
            comm_label,
            comm_tone,
        ))
}

/// Primary status row shared by the plugin wizard step and the Plugin details card: working
/// spinner or tone dot, the context-aware primary status sentence, and optional bundled-version
/// meta on the right.
fn plugin_status_primary_row(
    k: &Kit,
    p: &Pal,
    summary: &StatusSummary,
    working: bool,
    bundled: Option<&str>,
) -> El {
    let mut row_el = row()
        .key("obs-plugin-state-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(if working {
            Spinner::new().size(14.0).color(p.accent).build(k)
        } else {
            dot(summary.tone.dot_color(p), 10.0)
        })
        .child(
            text(summary.label.clone())
                .key("obs-plugin-state")
                .font(TextStyle {
                    size: 15.0,
                    weight: 500.0,
                    line_height: 20.0,
                    ..k.ty.ui_medium
                })
                .color(summary.tone.text_color(p))
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(bundled) = bundled {
        row_el = row_el.child(
            text(bundled.to_string())
                .key("obs-plugin-bundled")
                .font(k.ty.small)
                .color(p.faint)
                .nowrap(),
        );
    }
    row_el
}

/// Error/next-step callouts of the plugin installer (invalid-folder remediation, custom next
/// step, tone-coloured backend detail).
fn install_callouts(
    obs: &ObsState,
    link: &PluginLinkView,
    k: &Kit,
    p: &Pal,
    install: &PluginInstallView,
) -> Vec<El> {
    if invalid_selected_folder(install) {
        // Single error copy: the red callout names the invalid folder and carries the inline
        // remediation actions.
        let detail = install.detail.as_deref().map(str::trim).unwrap_or_default();
        return vec![col()
            .key("obs-plugin-invalid-folder")
            .w_full()
            .min_w(0.0)
            .gap(Space::SM)
            .padding(Space::MD)
            .radius(Radius::MD)
            .fill(p.red.alpha(0.10))
            .border(1.0, p.red.alpha(0.6))
            .child(detail_row(k, p, detail, StatusTone::Error))
            .child(folder_actions_row(k, true))];
    }
    if let Some(detail) = custom_install_detail(obs, link, install) {
        return vec![text(detail)
            .key("obs-plugin-detail")
            .font(k.ty.small)
            .color(p.muted)
            .wrap()];
    }
    if install_detail_visible(install) {
        let detail = install.detail.as_deref().map(str::trim).unwrap_or_default();
        return vec![match install_detail_tone(install.state) {
            Some(tone) => detail_callout(k, p, detail, tone),
            None => text(detail.to_string())
                .key("obs-plugin-detail")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        }];
    }
    Vec::new()
}

/// Manual plugin action row: Install/Update/Reinstall (the only install trigger) and Restart
/// OBS now while a staged change needs it. `big` renders the wizard's `Heights::WIZARD_CTA`
/// call-to-actions; otherwise standard Settings buttons.
fn install_actions_row(
    k: &Kit,
    _p: &Pal,
    install: &PluginInstallView,
    obs: &ObsState,
    big: bool,
    include_uninstall: bool,
) -> El {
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
                | PluginInstallState::NeedsElevation
        );
    let mut actions = row()
        .key("obs-plugin-actions")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .flex_wrap();
    if big {
        actions = actions.child(
            cta_button(
                install_label,
                &widgets::IMPORT,
                install_primary,
                can_install,
                install_help,
                install_plugin_action,
            )
            .build(k)
            .key("obs-plugin-install"),
        );
    } else {
        actions = actions.child(
            Button::new(install_label)
                .variant(if install_primary {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .control_size(ControlSize::Regular)
                .icon(&widgets::IMPORT)
                .disabled(!can_install)
                .help(install_help)
                .on_press(install_plugin_action)
                .build(k)
                .key("obs-plugin-install"),
        );
    }
    if restart_obs_visible(install) {
        let can_restart = restart_obs_enabled(install, obs);
        let restart_help = restart_obs_help(install, obs);
        if big {
            actions = actions.child(
                cta_button(
                    "Restart OBS now",
                    &widgets::REFRESH,
                    can_restart,
                    can_restart,
                    restart_help,
                    restart_obs_action,
                )
                .build(k)
                .key("obs-plugin-restart-obs"),
            );
        } else {
            actions = actions.child(
                Button::new("Restart OBS now")
                    .variant(if can_restart {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
                    .control_size(ControlSize::Regular)
                    .icon(&widgets::REFRESH)
                    .disabled(!can_restart)
                    .help(restart_help)
                    .on_press(restart_obs_action)
                    .build(k)
                    .key("obs-plugin-restart-obs"),
            );
        }
    }
    if include_uninstall {
        actions = actions.child(uninstall_plugin_button(k, install));
    }
    actions
}

/// One-line guidance under the plugin actions (what clicking does or why it is blocked).
/// Suppressed when a healthy handshake already proves a current plugin while discovery lags.
fn install_note_row(
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> Option<El> {
    if link_connected_healthy(link)
        && install.pending.is_none()
        && matches!(
            install.state,
            PluginInstallState::Missing | PluginInstallState::NoHandshake
        )
    {
        return None;
    }
    let (note, tone) = install_obs_note(install, obs)?;
    Some(note_row(
        k,
        p,
        "obs-plugin-obs-note",
        if tone == StatusTone::Warn {
            Some(&widgets::WARNING)
        } else {
            None
        },
        tone == StatusTone::Warn,
        note,
    ))
}

/// Pending-action marker while the installer is working with a queued change.
fn install_pending_row(k: &Kit, p: &Pal, install: &PluginInstallView) -> Option<El> {
    if install.state != PluginInstallState::Working {
        return None;
    }
    let pending = install.pending?;
    Some(note_row(
        k,
        p,
        "obs-plugin-pending",
        Some(&widgets::WARNING),
        true,
        format!("Pending: {}", pending_action_label(pending)),
    ))
}

/// Quiet install details: target folders, detected OBS installations, selected folder and the
/// folder picker / reset controls.
fn install_details(k: &Kit, p: &Pal, install: &PluginInstallView, titled: bool) -> El {
    let mut details = col()
        .key("obs-plugin-details")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM);
    if titled {
        details = details.child(
            text("Install details")
                .font(k.ty.small_medium)
                .color(p.faint),
        );
    }
    if !install.targets.is_empty() {
        let mut targets = col()
            .key("obs-plugin-targets")
            .w_full()
            .min_w(0.0)
            .gap(Space::XS)
            .child(
                text("Target folders")
                    .key("obs-plugin-targets-label")
                    .font(k.ty.small_medium)
                    .color(p.muted),
            );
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
        details = details.child(targets);
    }
    let mut obs_block = col()
        .key("obs-plugin-obs-list")
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .child(
            text("OBS installations")
                .key("obs-plugin-obs-list-title")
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
    details.child(obs_block)
}

/// Step 3 (plugin route) — Install plugin: live context-aware status + health chips, callouts,
/// big manual action, guidance, and quiet install details (targets, folder picker) plus the
/// quiet Uninstall action below the navigation footer.
fn plugin_step(
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> StepBody {
    let summary = plugin_health_summary(obs, link, install);
    let working = install.state == PluginInstallState::Working;
    let mut content: Vec<El> = Vec::new();
    content.push(plugin_status_primary_row(
        k,
        p,
        &summary,
        working,
        Some(&plugin_install_title(&install.bundled_plugin_version)),
    ));
    content.push(plugin_health_chips_row(k, p, obs, link, install));
    if let Some(detail) = &summary.detail {
        content.push(
            text(detail.clone())
                .key("obs-plugin-link-detail")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    }
    content.extend(install_callouts(obs, link, k, p, install));
    let actions = install_actions_row(k, p, install, obs, true, false);
    let mut notes = Vec::new();
    if let Some(note) = install_note_row(k, p, obs, link, install) {
        notes.push(note);
    }
    if let Some(pending) = install_pending_row(k, p, install) {
        notes.push(pending);
    }
    let details = col()
        .key("obs-plugin-manage")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .child(install_details(k, p, install, true))
        .child(
            row()
                .key("obs-plugin-manage-row")
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .flex_wrap()
                .child(
                    text("Uninstall removes the plugin files from OBS.")
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(uninstall_plugin_button(k, install)),
        );
    StepBody {
        content,
        actions: Some(actions),
        notes,
        details: Some(details),
    }
}

/// Live readiness line of the source step: what is missing before "Set up OBS source" works,
/// or that the source is ready / already set up.
fn source_readiness(
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
    progress: &SetupProgress,
) -> (String, StatusTone) {
    if !obs.connected {
        return (
            "OBS is offline \u{2014} connect first.".to_string(),
            StatusTone::Info,
        );
    }
    if progress.plugin_needed() && !progress.plugin_done {
        if link.state == PluginLinkState::Connected
            || matches!(
                link.state,
                PluginLinkState::Incompatible | PluginLinkState::Error
            )
        {
            return (
                "Finish the plugin step first.".to_string(),
                StatusTone::Warn,
            );
        }
        if plugin_files_ready(install.state) {
            return (
                "Restart OBS so it loads the plugin, then set up the source.".to_string(),
                StatusTone::Warn,
            );
        }
        return (
            "Install the OBS plugin first.".to_string(),
            StatusTone::Warn,
        );
    }
    if setup_failed(obs) {
        return (
            "The last source change failed \u{2014} check the message below, then try again."
                .to_string(),
            StatusTone::Error,
        );
    }
    if auto_source_error(obs).is_some() {
        return (
            "The last automatic source change failed \u{2014} check the error below, then try again."
                .to_string(),
            StatusTone::Error,
        );
    }
    if progress.source_done {
        ("Source set up in every scene.".to_string(), StatusTone::Ok)
    } else {
        ("Ready to add.".to_string(), StatusTone::Ok)
    }
}

/// Step 4 — Set up source: readiness, result callout, big "Set up OBS source" CTA and the
/// quiet "Remove source from all scenes" management action below the footer.
#[allow(clippy::too_many_arguments)]
fn source_step(
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
    progress: &SetupProgress,
    source_name: &str,
    setup_help: &str,
    remove_help: &str,
) -> StepBody {
    let connected = obs.connected;
    let route = progress.route;
    let (ready_text, ready_tone) = source_readiness(obs, link, install, progress);
    let mut content = vec![row()
        .key("obs-source-ready-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .child(el().mt(Space::XS).child(dot(ready_tone.dot_color(p), 10.0)))
        .child(
            text(ready_text)
                .key("obs-source-ready")
                .font(k.ty.ui_medium)
                .color(ready_tone.text_color(p))
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )];
    if let Some(err) = auto_source_error(obs) {
        content.push(source_management::auto_source_error_row(
            k,
            p,
            "obs-wizard-auto-source-error",
            err,
        ));
    }
    if let Some(msg) = &obs.setup_message {
        content.push(message_card(k, p, msg, obs.setup_ok).key("obs-setup-message"));
    }
    // Set up OBS source is the step's big primary action only when it can succeed on the
    // active route: VB-Cable works with any connected OBS 28+; the plugin route needs a
    // connected, current plugin. Otherwise it stays a muted outline button and its tooltip
    // names what is missing (the readiness line above says the same).
    let ready = connected && (route == AudioRoute::Cable || progress.plugin_done);
    let setup_help_text = if ready {
        setup_help.to_string()
    } else if !connected {
        "OBS is offline \u{2014} reconnect on the Connect step first".to_string()
    } else {
        "The OBS plugin is not ready yet \u{2014} finish the Install plugin step first".to_string()
    };
    let actions = row()
        .key("obs-wizard-actions")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .flex_wrap()
        .child(
            cta_button(
                "Set up OBS source",
                &widgets::EXPAND,
                ready,
                ready,
                setup_help_text,
                setup_source_action,
            )
            .build(k)
            .key("obs-setup-source"),
        );
    let notes = vec![note_row(
        k,
        p,
        "obs-source-note",
        None,
        false,
        "Only the active route receives audio \u{2014} the other route\u{2019}s source is left in place."
            .to_string(),
    )];
    let details = Some(
        row()
            .key("obs-source-manage")
            .w_full()
            .min_w(0.0)
            .gap(Space::MD)
            .center_y()
            .flex_wrap()
            .child(
                text(format!("Source: \u{201c}{source_name}\u{201d}"))
                    .key("obs-source-name")
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(remove_source_button(k, connected, remove_help.to_string())),
    );
    StepBody {
        content,
        actions: Some(actions),
        notes,
        details,
    }
}

/// Navigation footer of the wizard panel: Back on the left, the one-line reason Continue is
/// still disabled (when it is) and Continue / Finish on the right.
#[allow(clippy::too_many_arguments)]
fn wizard_footer(
    k: &Kit,
    p: &Pal,
    route: AudioRoute,
    step: WizardStep,
    progress: &SetupProgress,
    route_confirmed: bool,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> El {
    // The Audio route step is always continuable: a route is always selected, and pressing
    // Continue is what confirms the choice and moves on.
    let done = step == WizardStep::Route || progress.step_done(step, route_confirmed);
    let prev = prev_step(route, step);
    let next = next_step(route, step);
    let is_last = next == Some(WizardStep::Done) || next.is_none();
    let next_label = if is_last { "Finish" } else { "Continue" };
    let next_glyph = if is_last {
        &widgets::CHECK
    } else {
        &widgets::CHEVRON_RIGHT
    };
    let hint = if done {
        None
    } else {
        continue_block_reason(step, progress, obs, link, install)
    };
    let back_help = if prev.is_some() {
        "Go back to the previous step"
    } else {
        "This is the first step"
    };
    let next_help = match (done, hint.as_deref()) {
        (true, _) if is_last => "Finish the guided setup and show the summary".to_string(),
        (true, _) => format!(
            "Continue to {}",
            step_label(next.unwrap_or(WizardStep::Done))
        ),
        (false, Some(reason)) => reason.to_string(),
        (false, None) => "Finish this step to continue".to_string(),
    };
    let back = nav_button(
        "Back",
        &widgets::BACK,
        false,
        prev.is_some(),
        back_help,
        move |s: &mut AppState, _tx: &mut Tx| wizard_back(s, step),
    )
    .build(k)
    .key("obs-wizard-back");
    let next_btn = nav_button(
        next_label,
        next_glyph,
        done,
        done,
        next_help,
        move |s: &mut AppState, _tx: &mut Tx| wizard_continue(s, step),
    )
    .build(k)
    .key("obs-wizard-next");
    let mut foot = row()
        .key("obs-wizard-footer")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(back)
        .child(el().grow(1.0));
    if let Some(hint) = hint {
        foot = foot.child(
            text(hint)
                .key("obs-wizard-helper")
                .font(k.ty.small)
                .color(p.faint)
                .wrap(),
        );
    }
    foot.child(next_btn)
}

/// The guided setup card: compact progress header (title, summary line, status badge, step
/// progress bar) over a vertical numbered checklist. Every step is a row with its live status;
/// the current step is expanded inline as the wizard panel (big badge, headline, instruction,
/// step content, 44 px primary actions and the Back/Continue footer). Completed and upcoming
/// steps stay compact and jump to their step on click / Enter / arrow keys.
#[allow(clippy::too_many_arguments)]
fn setup_card(
    s: &AppState,
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
    progress: &SetupProgress,
    current: WizardStep,
    plugin_source: &str,
    cable_source: &str,
    setup_help: &str,
    remove_help: &str,
) -> El {
    let route = progress.route;
    let route_confirmed = s.obs_route_confirmed;
    let total = numbered_steps(route);
    let complete = progress.complete();
    let current_tone = step_tone(current, obs, link, install, progress);
    let summary = setup_summary(progress, route_confirmed);
    // Header badge: the clickable Done pill while editing a finished setup; otherwise only a
    // warning/error callout ("Needs attention", "Action needed"). A smooth in-progress run
    // needs no badge — the progress line and bar already say how far setup has got.
    let badge: Option<El> = if complete {
        let pill_row = row()
            .key("obs-wizard-step-done")
            .role("button")
            .label("Done, setup complete \u{2014} show the summary")
            .help("Back to the setup summary")
            .focusable(true)
            .cursor(Cursor::Pointer)
            .h(Heights::SETUP_ROW)
            .px(Space::MD)
            .gap(Space::XS)
            .center_y()
            .shrink()
            .radius(Radius::PILL)
            .fill(p.accent)
            .hover(p.hover())
            .press(p.press())
            .on_press(|s: &mut AppState| goto_step(s, WizardStep::Done))
            .child(icon(&widgets::CHECK, 14.0).color(p.on_accent()))
            .child(
                text("Done")
                    .font(k.ty.small_medium)
                    .color(p.on_accent())
                    .nowrap(),
            );
        Some(widgets::key_activate(
            pill_row,
            |s: &mut AppState, _tx: &mut Tx| {
                goto_step(s, WizardStep::Done);
            },
        ))
    } else {
        match current_tone {
            StatusTone::Error => Some(setup_badge(
                k,
                p,
                "Action needed",
                StatusTone::Error,
                Some(&widgets::WARNING as &'static rune::Icon),
            )),
            StatusTone::Warn => Some(setup_badge(
                k,
                p,
                "Needs attention",
                StatusTone::Warn,
                Some(&widgets::WARNING as &'static rune::Icon),
            )),
            _ => None,
        }
    };
    let mut header_row = row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(
            text("OBS setup")
                .font(setup_title_style(k))
                .color(p.text)
                .nowrap(),
        )
        .child(
            text(summary.clone())
                .key("obs-setup-progress")
                .font(k.ty.small)
                .color(p.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(summary),
        );
    if let Some(badge) = badge {
        header_row = header_row.child(badge);
    }
    let header = col()
        .key("obs-setup-header")
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .px(Space::XL)
        .py(Space::SM)
        .child(header_row)
        .child(setup_progress_bar(
            p,
            progress,
            current,
            route_confirmed,
            current_tone,
        ));
    let mut checklist = col()
        .key("obs-setup-checklist")
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .px(Space::MD)
        .pt(Space::XS)
        .pb(Space::SM);
    for step in step_list(route) {
        if step == WizardStep::Done {
            continue;
        }
        let number = step_number(route, step).unwrap_or(1);
        if step == current {
            let (title, desc) =
                step_heading(current, route, obs.connected, plugin_source, cable_source);
            let done = progress.step_done(current, route_confirmed);
            let body = match current {
                WizardStep::Connect => connect_step(s, k, p, obs),
                WizardStep::Route => route_step(k, p, route),
                WizardStep::Plugin => plugin_step(k, p, obs, link, install),
                WizardStep::Source => source_step(
                    k,
                    p,
                    obs,
                    link,
                    install,
                    progress,
                    source_name_for(route, plugin_source, cable_source),
                    setup_help,
                    remove_help,
                ),
                WizardStep::Done => StepBody {
                    content: Vec::new(),
                    actions: None,
                    notes: Vec::new(),
                    details: None,
                },
            };
            let (fill, border) = match current_tone {
                StatusTone::Error => (p.red.alpha(0.09), p.red.alpha(0.6)),
                StatusTone::Warn => (p.amber.alpha(0.08), p.amber.alpha(0.55)),
                _ => (p.card, p.accent.alpha(0.55)),
            };
            let mut panel = col()
                .key("obs-wizard-panel")
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .padding(Space::LG)
                .radius(Radius::XL)
                .fill(fill)
                .border(1.5, border)
                .child(wizard_panel_header(
                    k, p, number, total, &title, &desc, done,
                ));
            panel = panel.children(body.content);
            if let Some(actions) = body.actions {
                panel = panel.child(actions);
            }
            panel = panel.children(body.notes);
            panel = panel.child(divider_el(p)).child(wizard_footer(
                k,
                p,
                route,
                current,
                progress,
                route_confirmed,
                obs,
                link,
                install,
            ));
            if let Some(details) = body.details {
                panel = panel.child(divider_el(p)).child(details);
            }
            checklist = checklist.child(
                col()
                    .key(format!("obs-wizard-step-{}", step_slug(current)))
                    .w_full()
                    .min_w(0.0)
                    .label(format!("Step {number} of {total}, {}", step_title(current)))
                    .child(panel),
            );
        } else {
            let status = checklist_status(step, obs, link, install, progress, route_confirmed);
            checklist =
                checklist.child(compact_step_row(k, p, route, step, number, total, &status));
        }
    }
    col()
        .key("obs-wizard")
        .w_full()
        .min_w(0.0)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(header)
        .child(divider_el(p))
        .child(checklist)
}

/// Source name shown on the active route.
fn source_name_for<'a>(
    route: AudioRoute,
    plugin_source: &'a str,
    cable_source: &'a str,
) -> &'a str {
    match route {
        AudioRoute::ObsPlugin => plugin_source,
        AudioRoute::Cable => cable_source,
    }
}

/// "You're set up" card shown once setup is complete: completion badge, a one-line summary of
/// what the active route does, the last setup result and the "Edit setup" button that
/// reopens the wizard steps.
fn done_summary_card(k: &Kit, p: &Pal, obs: &ObsState, route: AudioRoute) -> El {
    let badge = el()
        .size(Heights::WIZARD_DONE_BADGE, Heights::WIZARD_DONE_BADGE)
        .shrink_by(0.0)
        .radius(Radius::PILL)
        .fill(p.accent)
        .center()
        .child(icon(&CHECK, 24.0).color(p.on_accent()));
    let summary_line = match route {
        AudioRoute::ObsPlugin => format!(
            "{} \u{00b7} plays straight into OBS and follows the active scene",
            route_title(route)
        ),
        AudioRoute::Cable => format!(
            "{} \u{00b7} plays into OBS through an Audio Input Capture",
            route_title(route)
        ),
    };
    let mut text_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::XXS)
        .child(
            text("You\u{2019}re set up")
                .key("obs-done-title")
                .font(heading_style(k))
                .color(p.text),
        )
        .child(
            text(summary_line)
                .key("obs-done-summary")
                .font(k.ty.ui)
                .color(p.muted)
                .wrap(),
        );
    if let Some(msg) = obs
        .setup_message
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        text_col = text_col.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .items_start()
                .padding(Space::MD)
                .radius(Radius::MD)
                .fill(p.accent.alpha(0.10))
                .border(1.0, p.accent.alpha(0.40))
                .child(
                    el().mt(Space::XXS)
                        .child(icon(&CHECK, 14.0).color(p.accent)),
                )
                .child(
                    text(msg.to_string())
                        .key("obs-setup-message")
                        .font(k.ty.small)
                        .color(p.text)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    let edit_btn = Button::new("Edit setup")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .icon(&widgets::GEAR)
        .help("Reopen the guided setup steps to review or change something")
        .on_press(reopen_wizard)
        .build(k)
        .key("obs-edit-setup");
    col()
        .key("obs-done-card")
        .w_full()
        .min_w(0.0)
        .padding(Space::XL)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.accent.alpha(0.45))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::LG)
                .items_start()
                .child(badge)
                .child(text_col)
                .child(edit_btn),
        )
}

/// Which action the Done plugin tile offers: the state-specific Install/Update/Reinstall button
/// or Restart OBS now while a staged/required restart is offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PluginActionKind {
    Install,
    Restart,
}

/// Short status-pill label + tone for the Done plugin action tile. The full state sentence
/// lives in the quiet Plugin details card.
fn plugin_tile_summary(state: PluginInstallState) -> (&'static str, StatusTone) {
    match state {
        PluginInstallState::Idle => ("Not checked", StatusTone::Info),
        PluginInstallState::Working => ("Working\u{2026}", StatusTone::Info),
        PluginInstallState::Missing => ("Not installed", StatusTone::Warn),
        PluginInstallState::NoHandshake => ("Restart OBS", StatusTone::Warn),
        PluginInstallState::Current => ("Installed", StatusTone::Ok),
        PluginInstallState::Outdated => ("Update available", StatusTone::Warn),
        PluginInstallState::NewerCompatible => ("Installed", StatusTone::Ok),
        PluginInstallState::Incompatible => ("Incompatible", StatusTone::Error),
        PluginInstallState::RestartRequired => ("Restart OBS", StatusTone::Warn),
        PluginInstallState::UpdateDeferred => ("Waiting for OBS", StatusTone::Warn),
        PluginInstallState::NeedsElevation => ("Permission needed", StatusTone::Warn),
        PluginInstallState::UnsupportedObs => ("OBS 33+ required", StatusTone::Error),
        PluginInstallState::Error => ("Setup error", StatusTone::Error),
    }
}

/// Merged status pill of the Done plugin tile, context-aware from install, OBS plugin-kind
/// detection and the live handshake. On the plugin route "Connected" means a healthy current
/// handshake with no pending action (even if installer discovery lags), "Loaded" means OBS has
/// the plugin loaded while waiting for a source, and "Connect to check" means OBS is offline so
/// loading cannot be verified.
fn plugin_tile_status(
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
    route: AudioRoute,
) -> (&'static str, StatusTone) {
    if route == AudioRoute::Cable {
        if plugin_files_ready(install.state) && install.pending.is_none() {
            if link_connected_healthy(link) || obs_has_plugin_kind(obs) {
                return ("Installed", StatusTone::Ok);
            }
            if obs.connected {
                return ("Restart OBS", StatusTone::Warn);
            }
            return ("Installed", StatusTone::Info);
        }
        return plugin_tile_summary(install.state);
    }
    match link.state {
        PluginLinkState::Incompatible => return ("Incompatible", StatusTone::Error),
        PluginLinkState::Error => return ("Link error", StatusTone::Error),
        PluginLinkState::Connected => {
            let summary = plugin_health_summary(obs, link, install);
            if plugin_health_override(link, install) {
                return ("Connected", StatusTone::Ok);
            }
            if summary.tone == StatusTone::Warn {
                return ("Update available", StatusTone::Warn);
            }
            if summary.tone == StatusTone::Error {
                return ("Incompatible", StatusTone::Error);
            }
        }
        PluginLinkState::Listening => {
            if install.state == PluginInstallState::Incompatible {
                return ("Incompatible", StatusTone::Error);
            }
            if plugin_files_ready(install.state) && install.pending.is_none() {
                if obs_has_plugin_kind(obs) {
                    return ("Loaded", StatusTone::Ok);
                }
                if !obs.connected {
                    return ("Connect to check", StatusTone::Info);
                }
                return ("Restart OBS", StatusTone::Warn);
            }
        }
    }
    plugin_tile_summary(install.state)
}

/// Runs the plugin tile action (one existing engine command per kind).
fn run_plugin_action(kind: PluginActionKind, s: &mut AppState, tx: &mut Tx) {
    match kind {
        PluginActionKind::Install => install_plugin_action(s, tx),
        PluginActionKind::Restart => restart_obs_action(s, tx),
    }
}

/// The Done plugin tile action: "Restart OBS now" while a restart is offered for a staged or
/// required plugin change, otherwise the state-specific install/update/reinstall button with
/// its usual enabled and tooltip rules.
fn plugin_tile_action(
    install: &PluginInstallView,
    obs: &ObsState,
) -> (PluginActionKind, &'static str, bool, String) {
    if restart_obs_visible(install) {
        return (
            PluginActionKind::Restart,
            "Restart OBS now",
            restart_obs_enabled(install, obs),
            restart_obs_help(install, obs),
        );
    }
    (
        PluginActionKind::Install,
        install_button_label(install.state),
        install_button_enabled(install),
        install_button_help(install),
    )
}

/// True when the tile action is the one the user is expected to take now (solid fill), quiet
/// outline otherwise.
fn plugin_tile_action_primary(
    install: &PluginInstallView,
    obs: &ObsState,
    kind: PluginActionKind,
) -> bool {
    match kind {
        PluginActionKind::Restart => restart_obs_enabled(install, obs),
        PluginActionKind::Install => {
            install_button_enabled(install)
                && install.pending.is_none()
                && matches!(
                    install.state,
                    PluginInstallState::Missing
                        | PluginInstallState::Outdated
                        | PluginInstallState::Error
                        | PluginInstallState::Idle
                        | PluginInstallState::NeedsElevation
                )
        }
    }
}

/// Shared shell for the three Done action tiles (panel fill, outlined, equal grow).
fn tile_shell(key: &str, p: &Pal) -> El {
    col()
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::SM)
        .padding(Space::LG)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
}

/// Tile header: square icon badge + title.
fn tile_header(k: &Kit, p: &Pal, glyph: &'static rune::Icon, title: &str) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(icon_badge(
            glyph,
            Heights::TILE_BADGE,
            18.0,
            p.accent.alpha(0.15),
            p.accent,
        ))
        .child(
            text(title.to_string())
                .font(tile_title_style(k))
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .nowrap(),
        )
}

/// Tile action button: `ControlSize::Large` (`Heights::SETTINGS_BUTTON_LG`, 40 px), full width.
fn tile_btn(label: impl Into<String>, variant: ButtonVariant) -> Button {
    Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Large)
}

/// Done action tile 1 — Connect to OBS: live connection pill, WebSocket detail, address, the
/// big Connect/Reconnect action and the quiet Refresh scenes row.
fn connect_action_tile(s: &AppState, k: &Kit, p: &Pal, obs: &ObsState) -> El {
    let connected = obs.connected;
    let host = s.obs_host.text.trim();
    let host = if host.is_empty() { "127.0.0.1" } else { host };
    let port = s.obs_port.text.trim();
    let port = if port.is_empty() { "4455" } else { port };
    let address = format!("{host}:{port}");
    let connect_btn = tile_btn(
        if connected {
            "Reconnect"
        } else {
            "Connect to OBS"
        },
        if connected {
            ButtonVariant::Outline
        } else {
            ButtonVariant::Submit
        },
    )
    .icon(if connected {
        &widgets::REFRESH
    } else {
        &widgets::MONITOR
    })
    .help("Save these OBS settings and reconnect now")
    .on_press(reconnect_obs)
    .build(k)
    .w_full()
    .key("obs-reconnect");
    tile_shell("obs-tile-connect", p)
        .child(tile_header(k, p, &widgets::MONITOR, "Connect to OBS"))
        .child(row().w_full().min_w(0.0).child(status_pill(
            k,
            p,
            if connected {
                StatusTone::Ok
            } else {
                StatusTone::Warn
            },
            if connected { "Connected" } else { "Offline" },
            "obs-tile-connect-status",
        )))
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(Space::XXS)
                .child(
                    text(if !connected {
                        "Not connected".to_string()
                    } else if obs.version.is_empty() {
                        "Connected to OBS".to_string()
                    } else {
                        // The pill already says Connected; the detail names the protocol version.
                        format!("WebSocket {}", obs.version)
                    })
                    .key("obs-status")
                    .font(k.ty.small)
                    .color(if connected { p.text } else { p.muted })
                    .wrap(),
                )
                .child(
                    text(address)
                        .key("obs-tile-connect-address")
                        .font(k.ty.small)
                        .color(p.faint)
                        .nowrap(),
                ),
        )
        .child(el().grow(1.0))
        .child(connect_btn)
        .child(quiet_action(
            "obs-refresh-scenes",
            "Refresh scenes",
            &widgets::REFRESH,
            connected,
            false,
            if connected {
                "Ask OBS for the current scene list".to_string()
            } else {
                "OBS is offline \u{2014} reconnect first".to_string()
            },
            k,
            p,
            refresh_scenes_action,
        ))
}

/// Done action tile 2 — OBS plugin: merged status pill, a link line only when the handshake
/// adds something the pill does not already say (older/incompatible version or a link error),
/// and the one state-specific action (Install / Update / Reinstall / Restart OBS now).
/// Details, targets, folder picker and Uninstall live in the quiet Plugin details card.
fn plugin_action_tile(
    k: &Kit,
    p: &Pal,
    link: &PluginLinkView,
    install: &PluginInstallView,
    obs: &ObsState,
    route: AudioRoute,
) -> El {
    let (short, tone) = plugin_tile_status(obs, link, install, route);
    let (kind, action_label, enabled, help) = plugin_tile_action(install, obs);
    let primary = plugin_tile_action_primary(install, obs, kind);
    let action_btn = tile_btn(
        action_label,
        if primary {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        },
    )
    .icon(match kind {
        PluginActionKind::Install => &widgets::IMPORT,
        PluginActionKind::Restart => &widgets::REFRESH,
    })
    .disabled(!enabled)
    .help(help)
    .on_press(move |s: &mut AppState, tx: &mut Tx| run_plugin_action(kind, s, tx))
    .build(k)
    .w_full()
    .key(match kind {
        PluginActionKind::Install => "obs-plugin-install",
        PluginActionKind::Restart => "obs-plugin-restart-obs",
    });
    let mut tile = tile_shell("obs-tile-plugin", p)
        .child(tile_header(k, p, &widgets::PACKAGE, "OBS plugin"))
        .child(row().w_full().min_w(0.0).child(status_pill(
            k,
            p,
            tone,
            short,
            "obs-tile-plugin-status",
        )));
    if route == AudioRoute::ObsPlugin {
        let health = plugin_health_summary(obs, link, install);
        // The pill is "Connected" when the handshake and installed version are both current;
        // only show the health line when it carries extra detail (older version, incompatibility,
        // link error, or OBS loaded while waiting for a source) so the tile never states the
        // same success twice.
        let pill_covers_link = short == "Connected" && health.detail.is_none();
        let link_adds_info = !pill_covers_link
            && (matches!(
                link.state,
                PluginLinkState::Connected | PluginLinkState::Incompatible | PluginLinkState::Error
            ) || (link.state == PluginLinkState::Listening
                && health.tone == StatusTone::Ok
                && health.label != short)
                || health.detail.is_some());
        if link_adds_info {
            let mut link_block = col()
                .key("obs-plugin-link-card")
                .w_full()
                .min_w(0.0)
                .gap(Space::XXS)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(Space::SM)
                        .center_y()
                        .child(dot(health.tone.dot_color(p), 7.0))
                        .child(
                            text(health.label.clone())
                                .key("obs-plugin-link-state")
                                .font(k.ty.small)
                                .color(health.tone.text_color(p))
                                .wrap()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                );
            if let Some(detail) = &health.detail {
                link_block = link_block.child(
                    text(detail.clone())
                        .key("obs-plugin-link-detail")
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap(),
                );
            }
            tile = tile.child(link_block);
        }
    } else {
        tile = tile.child(
            text("OBS plugin (direct) route only")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    }
    tile.child(el().grow(1.0)).child(action_btn)
}

/// Done action tile 3 — OBS source: live status pill, the route's source name, the big Set up
/// OBS source action and the quiet danger-ink Remove source from all scenes row.
fn source_action_tile(
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    progress: &SetupProgress,
    source_name: &str,
    setup_help: &str,
    remove_help: &str,
) -> El {
    let connected = obs.connected;
    let route = progress.route;
    let (status, tone) = if !connected {
        ("Waiting for OBS", StatusTone::Info)
    } else if setup_failed(obs) {
        ("Setup failed", StatusTone::Error)
    } else if progress.source_done {
        ("Added to scenes", StatusTone::Ok)
    } else if route == AudioRoute::ObsPlugin && !progress.plugin_done {
        ("Waiting for plugin", StatusTone::Warn)
    } else {
        ("Ready to add", StatusTone::Info)
    };
    let setup_btn = tile_btn("Set up OBS source", ButtonVariant::Outline)
        .icon(&widgets::EXPAND)
        .disabled(!connected)
        .help(if connected {
            setup_help.to_string()
        } else {
            "OBS is offline \u{2014} reconnect first".to_string()
        })
        .on_press(setup_source_action)
        .build(k)
        .w_full()
        .key("obs-setup-source");
    tile_shell("obs-tile-source", p)
        .child(tile_header(k, p, &widgets::LAYERS, "OBS source"))
        .child(row().w_full().min_w(0.0).child(status_pill(
            k,
            p,
            tone,
            status,
            "obs-tile-source-status",
        )))
        .child(
            text(source_name.to_string())
                .key("obs-source-name")
                .font(k.ty.mono)
                .color(p.text)
                .wrap(),
        )
        .child(el().grow(1.0))
        .child(setup_btn)
        .child(quiet_action(
            "obs-remove-source",
            "Remove source from all scenes",
            &widgets::TRASH,
            connected,
            true,
            remove_help.to_string(),
            k,
            p,
            remove_source_action,
        ))
}

/// Done management dashboard: the three action tiles side by side (Connect to OBS, OBS plugin,
/// OBS source). Each is a glanceable status + its one action, so the quiet Manage & details
/// cards below never duplicate a call to action.
#[allow(clippy::too_many_arguments)]
fn action_tiles_row(
    s: &AppState,
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
    progress: &SetupProgress,
    source_name: &str,
    setup_help: &str,
    remove_help: &str,
) -> El {
    row()
        .key("obs-action-tiles")
        .w_full()
        .min_w(0.0)
        .gap(Space::LG)
        .child(connect_action_tile(s, k, p, obs))
        .child(plugin_action_tile(k, p, link, install, obs, progress.route))
        .child(source_action_tile(
            k,
            p,
            obs,
            progress,
            source_name,
            setup_help,
            remove_help,
        ))
}

/// Section divider title of a quiet Manage & details group.
fn manage_title(k: &Kit, p: &Pal, title: &str, key: &'static str) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(text(title.to_string()).font(k.ty.ui_medium).color(p.muted))
        .child(el().grow(1.0).h(Heights::DIVIDER).fill(p.border_soft))
}

/// Management card: the collapsible connection row (Save only shows while the fields are
/// expanded) with the editable fields below. The live connection status and
/// Reconnect/Refresh actions live on the Connect action tile above.
fn connection_manage_card(s: &AppState, k: &Kit, p: &Pal) -> El {
    compact_card(p).child(connection_block(s, k, p))
}

/// Management card: switch the audio route between the two audio-route tiles.
fn route_manage_card(k: &Kit, p: &Pal, route: AudioRoute, install: &PluginInstallView) -> El {
    let mut card = compact_card(p)
        .key("obs-audio-route-card")
        .child(text("Audio route").font(k.ty.ui_medium).color(p.text))
        .child(
            row()
                .key("obs-audio-route-options")
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .items_start()
                .child(route_tile(
                    k,
                    p,
                    AudioRoute::ObsPlugin,
                    route == AudioRoute::ObsPlugin,
                ))
                .child(route_tile(
                    k,
                    p,
                    AudioRoute::Cable,
                    route == AudioRoute::Cable,
                )),
        );
    if route_plugin_hint_visible(route, install) {
        card = card.child(
            text(ROUTE_PLUGIN_HINT)
                .key("obs-route-plugin-hint")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    }
    card
}

/// Quiet Plugin details card: header with quiet bundled-version meta, a clear status block
/// (context-aware primary status, health chips for files / OBS plugin-kind detection / source
/// communication, any detail line), callouts and notes, then a balanced action row (install
/// details toggle + quiet Uninstall), divider and collapsible install details pane. The
/// state-specific Install/Update/Reinstall or Restart action lives on the OBS plugin tile above.
fn plugin_manage_card(
    s: &AppState,
    k: &Kit,
    p: &Pal,
    obs: &ObsState,
    link: &PluginLinkView,
    install: &PluginInstallView,
) -> El {
    let summary = plugin_health_summary(obs, link, install);
    let working = install.state == PluginInstallState::Working;
    let mut card = compact_card(p).key("obs-plugin-install-card").child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(Space::SM)
            .center_y()
            .child(text("Plugin details").font(k.ty.ui_medium).color(p.text))
            .child(
                text(plugin_install_title(&install.bundled_plugin_version))
                    .key("obs-plugin-bundled")
                    .font(k.ty.small)
                    .color(p.faint)
                    .nowrap(),
            ),
    );
    let mut status = col()
        .key("obs-plugin-status-block")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .padding(Space::MD)
        .radius(Radius::LG)
        .fill(p.card)
        .border(1.0, p.border_soft)
        .child(plugin_status_primary_row(k, p, &summary, working, None))
        .child(plugin_health_chips_row(k, p, obs, link, install));
    if let Some(detail) = &summary.detail {
        status = status.child(
            text(detail.clone())
                .key("obs-plugin-link-detail")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    }
    card = card.child(status);
    for callout in install_callouts(obs, link, k, p, install) {
        card = card.child(callout);
    }
    if let Some(note) = install_note_row(k, p, obs, link, install) {
        card = card.child(note);
    }
    if let Some(pending) = install_pending_row(k, p, install) {
        card = card.child(pending);
    }
    let toggle_text = if s.obs_install_details_open {
        "Hide install details"
    } else {
        "Show install details"
    };
    let toggle = row()
        .key("obs-plugin-details-toggle")
        .role("button")
        .label(toggle_text)
        .help("Show or hide the plugin target folders, detected OBS installations and the folder picker")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(Heights::SETUP_ROW)
        .px(Space::XS)
        .gap(Space::SM)
        .center_y()
        .radius(Radius::MD)
        .hover(p.hover())
        .press(p.press())
        .on_press(|s: &mut AppState| {
            s.obs_install_details_open = !s.obs_install_details_open;
        })
        .child(
            icon(
                if s.obs_install_details_open {
                    &widgets::CHEVRON_DOWN
                } else {
                    &widgets::CHEVRON_RIGHT
                },
                14.0,
            )
            .color(p.muted),
        )
        .child(
            text(toggle_text)
                .font(k.ty.small_medium)
                .color(p.muted),
        );
    let toggle = widgets::key_activate(toggle, |s: &mut AppState, _tx: &mut Tx| {
        s.obs_install_details_open = !s.obs_install_details_open;
    });
    card = card.child(
        row()
            .key("obs-plugin-manage-row")
            .w_full()
            .min_w(0.0)
            .gap(Space::MD)
            .center_y()
            .flex_wrap()
            .child(toggle)
            .child(el().grow(1.0))
            .child(uninstall_plugin_button(k, install)),
    );
    if s.obs_install_details_open {
        card = card
            .child(divider_el(p))
            .child(install_details(k, p, install, false));
    }
    card
}

/// Settings → OBS: the guided setup card (progress header + numbered checklist with the
/// active step expanded as the wizard panel) while setup is in progress or being edited, and
/// the calm "You're set up" summary with the three action tiles once setup is complete. The
/// quiet Manage & details cards follow either way (without a card that the active wizard step
/// already expands inline, so no controls or keys appear twice on one screen).
pub(super) fn tab_obs(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let st = s.settings();
    let obs = &snap.obs;
    let route = st.audio_route;
    let link = &snap.plugin_link;
    let install = &snap.plugin_install;
    let progress = SetupProgress::for_snapshot(snap, route, &st.source_excluded_scenes);
    let current = progress.resolve(s.obs_wizard_step, s.obs_route_confirmed);
    let cable_source = obs_source_name(&s.obs_source.text, AudioRoute::Cable);
    let plugin_source = obs_source_name(&s.obs_source.text, AudioRoute::ObsPlugin);
    let setup_help = format!(
        "Save these OBS settings, then create or reuse the source for the selected audio route and add it to every scene (monitoring off). VB-Cable: Audio Input Capture \u{201c}{}\u{201d} on CABLE Output. OBS plugin (direct): the \u{201c}{}\u{201d} plugin source. Only the active route receives audio; the other route\u{2019}s source is left in place.",
        cable_source, plugin_source,
    );
    let remove_help_body = "Saves these OBS settings first and asks to confirm removing the selected route\u{2019}s OBS source from every scene (top-level scene items only; inputs and the other route\u{2019}s source stay untouched).";
    let remove_help = if obs.connected {
        remove_help_body.to_string()
    } else {
        format!("OBS is offline \u{2014} reconnect first. {remove_help_body}")
    };
    let mut page = col().key("settings-obs").w_full().gap(Space::LG);
    if current == WizardStep::Done {
        let source_name = source_name_for(route, &plugin_source, &cable_source);
        page = page
            .child(done_summary_card(k, p, obs, route))
            .child(action_tiles_row(
                s,
                k,
                p,
                obs,
                link,
                install,
                &progress,
                source_name,
                &setup_help,
                &remove_help,
            ));
    } else {
        page = page.child(setup_card(
            s,
            k,
            p,
            obs,
            link,
            install,
            &progress,
            current,
            &plugin_source,
            &cable_source,
            &setup_help,
            &remove_help,
        ));
    }
    page = page.child(manage_title(k, p, "Manage & details", "obs-manage-title"));
    if current != WizardStep::Connect {
        page = page.child(connection_manage_card(s, k, p));
    }
    if current != WizardStep::Route {
        page = page.child(route_manage_card(k, p, route, install));
    }
    if current != WizardStep::Plugin {
        page = page.child(plugin_manage_card(s, k, p, obs, link, install));
    }
    page.child(source_management::auto_source_card(s, k, p, snap))
        .child(source_management::scene_exclusions_card(s, k, p, snap))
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

    fn link_summary(
        link: &PluginLinkView,
        bundled: &str,
        state: PluginInstallState,
        pending: Option<PendingPluginAction>,
    ) -> StatusSummary {
        plugin_link_summary(&obs_state(true), link, bundled, state, pending)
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
    fn plugin_health_chips_report_files_obs_detection_and_source_link() {
        let listening = PluginLinkView::default();
        let mut loaded = obs_state(true);
        loaded.plugin_kind_available = Some(true);
        let mut not_loaded = obs_state(true);
        not_loaded.plugin_kind_available = Some(false);
        let unknown = obs_state(true);
        let offline = obs_state(false);
        let current = PluginInstallView {
            state: Current,
            ..Default::default()
        };
        let missing = demo_missing_install();

        assert_eq!(plugin_obs_chip(&loaded, &listening).0, "OBS: plugin loaded");
        assert_eq!(plugin_obs_chip(&loaded, &listening).1, StatusTone::Ok);
        assert_eq!(
            plugin_obs_chip(&not_loaded, &listening).0,
            "OBS: plugin not loaded"
        );
        assert_eq!(
            plugin_obs_chip(&unknown, &listening).0,
            "OBS: checking\u{2026}"
        );
        assert_eq!(
            plugin_obs_chip(&offline, &listening).0,
            "OBS: connect to check"
        );
        // A live handshake proves the plugin is loaded even if OBS detection lags.
        let (ready_link, _) = ready_plugin();
        assert_eq!(
            plugin_obs_chip(&not_loaded, &ready_link),
            ("OBS: plugin loaded".to_string(), StatusTone::Ok)
        );

        assert_eq!(
            plugin_files_chip(&listening, &current),
            (
                "Files: installed \u{00b7} up to date".to_string(),
                StatusTone::Ok
            )
        );
        assert_eq!(
            plugin_files_chip(&listening, &missing),
            ("Files: not installed".to_string(), StatusTone::Warn)
        );
        // Discovery lagging behind a healthy current handshake never shows "not installed".
        assert_eq!(
            plugin_files_chip(&ready_link, &missing),
            ("Files: installed".to_string(), StatusTone::Ok)
        );

        assert_eq!(
            plugin_comm_chip(&listening),
            ("Source: waiting for a source".to_string(), StatusTone::Info)
        );
        assert_eq!(
            plugin_comm_chip(&ready_link),
            ("Source: connected".to_string(), StatusTone::Ok)
        );
        let mut older = link(PluginLinkState::Connected);
        older.plugin_version = Some("0.0.9".into());
        older.protocol = Some(1);
        assert_eq!(
            plugin_comm_chip(&older),
            (
                "Source: connected \u{00b7} older plugin".to_string(),
                StatusTone::Warn
            )
        );
        assert_eq!(
            plugin_comm_chip(&link(PluginLinkState::Error)),
            ("Source: connection error".to_string(), StatusTone::Error)
        );
    }

    #[test]
    fn install_button_labels_are_state_specific() {
        assert_eq!(install_button_label(Missing), "Install plugin");
        assert_eq!(install_button_label(Error), "Install plugin");
        assert_eq!(install_button_label(NeedsElevation), "Install plugin");
        assert_eq!(install_button_label(NoHandshake), "Reinstall plugin");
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
        let summary = link_summary(&pre, "0.1.0", Current, None);
        assert!(summary.label.contains("older than v0.1.0"));
        assert!(summary.label.contains("upgrade available"));
        assert_eq!(summary.tone, StatusTone::Warn);

        let mut leading_v = link(PluginLinkState::Connected);
        leading_v.plugin_version = Some("v0.1.0".into());
        leading_v.protocol = Some(1);
        let summary = link_summary(&leading_v, "0.1.0", Current, None);
        assert!(summary
            .label
            .contains("Plugin reports an unrecognised version"));
        assert!(summary.label.contains("reinstall or update the plugin"));
        assert!(!summary.label.contains("update the app"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut build = link(PluginLinkState::Connected);
        build.plugin_version = Some("0.1.0+abc".into());
        build.protocol = Some(1);
        let summary = link_summary(&build, "0.1.0", Current, None);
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
        // NoHandshake owns a short context-aware next step instead of the backend prose.
        let no_handshake = PluginInstallView {
            state: NoHandshake,
            detail: Some("Plugin files are installed — click Set up OBS source".into()),
            ..Default::default()
        };
        let listening = link(PluginLinkState::Listening);
        assert_eq!(
            custom_install_detail(&obs_state(true), &listening, &no_handshake),
            Some("Restart OBS to load the plugin, then set up OBS source.")
        );
        let mut kind_loaded = obs_state(true);
        kind_loaded.plugin_kind_available = Some(true);
        assert_eq!(
            custom_install_detail(&kind_loaded, &listening, &no_handshake),
            Some("Set up OBS source to connect to the plugin.")
        );
        assert_eq!(
            custom_install_detail(&obs_state(false), &listening, &no_handshake),
            None
        );
        assert_eq!(
            custom_install_detail(&obs_state(true), &listening, &no_detail),
            None
        );
    }

    const PLUGIN_SETUP_OK: &str = "Plugin source 'Scene Music (Direct)' added to 2 scenes (2 added). The VB-Cable source 'Scene Music' is left in place.";
    const PLUGIN_SETUP_REAL: &str = "Created plugin source 'Scene Music (Direct)'; added it to 2 scenes; the VB-Cable source 'Scene Music' is left in place.";
    const PLUGIN_SETUP_EXISTS: &str = "Plugin source 'Scene Music (Direct)' already exists; it is already in 2 scenes; the VB-Cable source 'Scene Music' is left in place.";
    const CABLE_SETUP_REAL: &str = "Created 'Scene Music'; added it to 2 scenes; select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet.";
    const CABLE_SETUP_UPDATED: &str = "Updated 'Scene Music' on the selected capture device; added it to 1 more scene (now in all 3).";
    const CABLE_SETUP_EXISTS: &str = "'Scene Music' already exists; it is already in 2 scenes; re-enabled it in 1 scene; select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet.";
    const REMOVED_OK: &str = "Removed \u{201c}Scene Music (Direct)\u{201d} from 2 scenes (2 scene items). Items inside OBS groups are left in place.";
    const REMOVED_NONE: &str =
        "No source named \u{201c}Scene Music\u{201d} was found in OBS \u{2014} nothing to remove.";
    const REMOVED_NO_ITEMS: &str =
        "\u{201c}Scene Music\u{201d} has no top-level scene items \u{2014} nothing to remove.";
    const REMOVED_PARTIAL: &str = "Could not fully remove \u{201c}Scene Music\u{201d}: removed from 2 scenes (2 scene items); could not remove item in \u{201c}Scene 2\u{201d}: scene item is locked (code 608).";

    fn obs_state(connected: bool) -> ObsState {
        ObsState {
            connected,
            version: if connected {
                "5.5.0".into()
            } else {
                String::new()
            },
            ..Default::default()
        }
    }

    fn obs_with_setup(ok: bool, message: &str) -> ObsState {
        ObsState {
            setup_ok: ok,
            setup_message: Some(message.to_string()),
            ..obs_state(true)
        }
    }

    fn ready_plugin() -> (PluginLinkView, PluginInstallView) {
        let mut connected = link(PluginLinkState::Connected);
        connected.plugin_version = Some("0.1.0".into());
        connected.protocol = Some(1);
        (
            connected,
            PluginInstallView {
                state: Current,
                ..Default::default()
            },
        )
    }

    #[test]
    fn wizard_step_lists_follow_the_route() {
        assert_eq!(
            step_list(AudioRoute::ObsPlugin),
            vec![
                WizardStep::Connect,
                WizardStep::Route,
                WizardStep::Plugin,
                WizardStep::Source,
                WizardStep::Done,
            ]
        );
        // VB-Cable skips the plugin install step.
        assert_eq!(
            step_list(AudioRoute::Cable),
            vec![
                WizardStep::Connect,
                WizardStep::Route,
                WizardStep::Source,
                WizardStep::Done,
            ]
        );
        assert_eq!(numbered_steps(AudioRoute::ObsPlugin), 4);
        assert_eq!(numbered_steps(AudioRoute::Cable), 3);
        assert_eq!(
            step_number(AudioRoute::ObsPlugin, WizardStep::Plugin),
            Some(3)
        );
        assert_eq!(
            step_number(AudioRoute::ObsPlugin, WizardStep::Source),
            Some(4)
        );
        assert_eq!(step_number(AudioRoute::Cable, WizardStep::Source), Some(3));
        assert_eq!(step_number(AudioRoute::Cable, WizardStep::Plugin), None);
        assert_eq!(step_number(AudioRoute::ObsPlugin, WizardStep::Done), None);

        assert_eq!(prev_step(AudioRoute::ObsPlugin, WizardStep::Connect), None);
        assert_eq!(
            next_step(AudioRoute::ObsPlugin, WizardStep::Route),
            Some(WizardStep::Plugin)
        );
        assert_eq!(
            next_step(AudioRoute::ObsPlugin, WizardStep::Plugin),
            Some(WizardStep::Source)
        );
        assert_eq!(
            next_step(AudioRoute::ObsPlugin, WizardStep::Source),
            Some(WizardStep::Done)
        );
        assert_eq!(
            prev_step(AudioRoute::ObsPlugin, WizardStep::Done),
            Some(WizardStep::Source)
        );
        assert_eq!(
            next_step(AudioRoute::Cable, WizardStep::Route),
            Some(WizardStep::Source)
        );
        assert_eq!(next_step(AudioRoute::Cable, WizardStep::Done), None);
        // Continue walks to the next real step; Finish (last step) follows the automatic step.
        assert_eq!(
            continue_target(AudioRoute::ObsPlugin, WizardStep::Connect),
            Some(WizardStep::Route)
        );
        assert_eq!(
            continue_target(AudioRoute::ObsPlugin, WizardStep::Route),
            Some(WizardStep::Plugin)
        );
        assert_eq!(
            continue_target(AudioRoute::ObsPlugin, WizardStep::Plugin),
            Some(WizardStep::Source)
        );
        assert_eq!(
            continue_target(AudioRoute::ObsPlugin, WizardStep::Source),
            None
        );
        assert_eq!(
            continue_target(AudioRoute::Cable, WizardStep::Route),
            Some(WizardStep::Source)
        );
        assert_eq!(continue_target(AudioRoute::Cable, WizardStep::Source), None);
        assert_eq!(continue_target(AudioRoute::Cable, WizardStep::Done), None);
        // Every step has a label and a unique slug; the same is true for the cable list.
        let labels: Vec<&str> = step_list(AudioRoute::ObsPlugin)
            .iter()
            .map(|s| step_label(*s))
            .collect();
        assert_eq!(
            labels,
            vec![
                "Connect",
                "Audio route",
                "Install plugin",
                "Set up source",
                "Done"
            ]
        );
        let slugs: Vec<&str> = step_list(AudioRoute::ObsPlugin)
            .iter()
            .map(|s| step_slug(*s))
            .collect();
        assert_eq!(slugs, vec!["connect", "route", "plugin", "source", "done"]);
        assert!(step_label(WizardStep::Connect).len() <= 16);
        assert!(step_label(WizardStep::Plugin).len() <= 16);
    }

    #[test]
    fn setup_source_succeeded_only_accepts_setup_results() {
        // Real OBS worker setup results (plugin and VB-Cable) mark the source step done.
        for message in [
            PLUGIN_SETUP_OK,
            PLUGIN_SETUP_REAL,
            PLUGIN_SETUP_EXISTS,
            CABLE_SETUP_REAL,
            CABLE_SETUP_UPDATED,
            CABLE_SETUP_EXISTS,
        ] {
            assert!(
                setup_source_succeeded(Some(message), true),
                "should count as set up: {message}"
            );
            // A failed result sharing the prefix never counts.
            assert!(!setup_source_succeeded(Some(message), false), "{message}");
        }
        assert!(setup_source_succeeded(
            Some("Plugin source 'Alpha Direct' already exists; added it to 1 more scene (now in all 2); the VB-Cable source 'Scene Music' is left in place."),
            true
        ));
        assert!(setup_source_succeeded(
            Some("Created 'Scene Music' on the selected capture device; added it to 5 scenes."),
            true
        ));
        // Source-removal results share `setup_message` and must never look like "set up".
        for message in [
            REMOVED_OK,
            REMOVED_NONE,
            REMOVED_NO_ITEMS,
            REMOVED_PARTIAL,
            "Could not remove the OBS source \"Scene Music (Direct)\": an input with that name exists but is not the Obs Music Manager plugin source. Nothing was removed.",
            "Source \u{201c}Scene Music\u{201d} is not the VB-Cable audio input capture \u{2014} nothing was removed.",
            "Could not read the OBS input list: nope",
        ] {
            assert!(
                !setup_source_succeeded(Some(message), true),
                "should not count as set up: {message}"
            );
            assert!(!setup_source_succeeded(Some(message), false), "{message}");
        }
        // Partial setup results (scenes not covered) are failures.
        assert!(!setup_source_succeeded(
            Some("Plugin source 'Scene Music (Direct)' already exists; could not re-enable it in 1 scene: Scene 1 (scene item is locked (code 608)); the VB-Cable source 'Scene Music' is left in place."),
            false
        ));
        assert!(!setup_source_succeeded(None, true));
        assert!(!setup_source_succeeded(Some("   "), true));
    }

    #[test]
    fn auto_step_walks_the_setup_in_order() {
        let missing = demo_missing_install();
        let (ready_link, ready_install) = ready_plugin();
        let listening = PluginLinkView::default();

        // Fresh first run (offline, default plugin route): Connect.
        let p = SetupProgress::new(
            &obs_state(false),
            AudioRoute::ObsPlugin,
            &missing,
            &listening,
        );
        assert_eq!(p.auto_step(false), WizardStep::Connect);
        assert_eq!(p.auto_step(true), WizardStep::Connect);
        assert!(!p.complete());

        // Connected with the default route not confirmed yet: Audio route comes first.
        let p = SetupProgress::new(
            &obs_state(true),
            AudioRoute::ObsPlugin,
            &missing,
            &listening,
        );
        assert_eq!(p.auto_step(false), WizardStep::Route);
        // Confirming the route moves on to the plugin install step.
        assert_eq!(p.auto_step(true), WizardStep::Plugin);
        assert!(p.route_done(true));
        assert!(!p.route_done(false));
        assert!(p.step_done(WizardStep::Connect, false));
        assert!(!p.step_done(WizardStep::Plugin, true));

        // An outdated (handshaken but old) plugin still needs the plugin step.
        let mut outdated = link(PluginLinkState::Connected);
        outdated.plugin_version = Some("0.0.9".into());
        outdated.protocol = Some(1);
        let outdated_install = PluginInstallView {
            state: Outdated,
            ..Default::default()
        };
        let p = SetupProgress::new(
            &obs_state(true),
            AudioRoute::ObsPlugin,
            &outdated_install,
            &outdated,
        );
        assert!(!p.plugin_done);
        assert_eq!(p.auto_step(false), WizardStep::Route);
        assert_eq!(p.auto_step(true), WizardStep::Plugin);

        // A connected, current plugin settles the route step on its own and moves to Source.
        let p = SetupProgress::new(
            &obs_state(true),
            AudioRoute::ObsPlugin,
            &ready_install,
            &ready_link,
        );
        assert!(p.plugin_done);
        assert!(p.route_done(false));
        assert_eq!(p.auto_step(false), WizardStep::Source);
        assert!(p.step_done(WizardStep::Plugin, false));
        assert!(!p.step_done(WizardStep::Source, true));

        // A successful source setup completes setup -> Done summary.
        let p = SetupProgress::new(
            &obs_with_setup(true, PLUGIN_SETUP_OK),
            AudioRoute::ObsPlugin,
            &ready_install,
            &ready_link,
        );
        assert!(p.complete());
        assert_eq!(p.auto_step(false), WizardStep::Done);
        assert!(p.step_done(WizardStep::Source, false));
        assert!(p.step_done(WizardStep::Done, false));

        // A failed setup (or a source-removal result) keeps the wizard on Source.
        let failed = SetupProgress::new(
            &obs_with_setup(false, PLUGIN_SETUP_OK),
            AudioRoute::ObsPlugin,
            &ready_install,
            &ready_link,
        );
        assert!(!failed.complete());
        assert_eq!(failed.auto_step(true), WizardStep::Source);
        let removed = SetupProgress::new(
            &obs_with_setup(true, REMOVED_OK),
            AudioRoute::ObsPlugin,
            &ready_install,
            &ready_link,
        );
        assert!(!removed.source_done);
        assert_eq!(removed.auto_step(true), WizardStep::Source);

        // VB-Cable never needs the plugin and its route step counts as chosen, so a connected
        // OBS goes straight to setting up the source; a cable setup result completes it.
        let p = SetupProgress::new(&obs_state(true), AudioRoute::Cable, &missing, &listening);
        assert!(p.plugin_done && !p.plugin_needed() && p.route_done(false));
        assert_eq!(p.auto_step(false), WizardStep::Source);
        let p = SetupProgress::new(
            &obs_with_setup(true, CABLE_SETUP_REAL),
            AudioRoute::Cable,
            &missing,
            &listening,
        );
        assert!(p.complete());
        assert_eq!(p.auto_step(false), WizardStep::Done);

        // VB-Cable while OBS is offline: Connect first.
        let p = SetupProgress::new(&obs_state(false), AudioRoute::Cable, &missing, &listening);
        assert_eq!(p.auto_step(false), WizardStep::Connect);
        // Cable never counts the plugin step as needed, even when it is ready.
        assert!(p.step_done(WizardStep::Plugin, false));
    }

    fn demo_missing_install() -> PluginInstallView {
        PluginInstallView {
            state: Missing,
            ..Default::default()
        }
    }

    #[test]
    fn plugin_step_completes_when_obs_loads_plugin_kind_with_ready_files() {
        let listening = PluginLinkView::default();
        let mut loaded = obs_state(true);
        loaded.plugin_kind_available = Some(true);
        let mut not_loaded = obs_state(true);
        not_loaded.plugin_kind_available = Some(false);
        let unknown = obs_state(true);
        let offline = obs_state(false);

        for state in [Current, NewerCompatible, NoHandshake] {
            let install = PluginInstallView {
                state,
                ..Default::default()
            };
            let p = SetupProgress::new(&loaded, AudioRoute::ObsPlugin, &install, &listening);
            assert!(p.plugin_done, "{state:?} + loaded kind should be done");
            assert_eq!(p.auto_step(true), WizardStep::Source, "{state:?}");
            // Without OBS reporting the plugin kind loaded, no handshake means not done yet.
            for obs in [&not_loaded, &unknown, &offline] {
                let p = SetupProgress::new(obs, AudioRoute::ObsPlugin, &install, &listening);
                assert!(
                    !p.plugin_done,
                    "{state:?} with kind {:?}/connected {} should not be done",
                    obs.plugin_kind_available, obs.connected
                );
            }
        }
        // Files that need an install/update or are broken never complete on kind detection alone.
        for state in [
            Missing,
            Outdated,
            Error,
            UnsupportedObs,
            NeedsElevation,
            Incompatible,
            RestartRequired,
            UpdateDeferred,
            Working,
            Idle,
        ] {
            let install = PluginInstallView {
                state,
                ..Default::default()
            };
            let p = SetupProgress::new(&loaded, AudioRoute::ObsPlugin, &install, &listening);
            assert!(
                !p.plugin_done,
                "{state:?} should not complete the plugin step"
            );
        }
        // An outdated handshake still needs an update even with kind loaded and current files.
        let mut older = link(PluginLinkState::Connected);
        older.plugin_version = Some("0.0.9".into());
        older.protocol = Some(1);
        let current_files = PluginInstallView {
            state: Current,
            ..Default::default()
        };
        let p = SetupProgress::new(&loaded, AudioRoute::ObsPlugin, &current_files, &older);
        assert!(!p.plugin_done);
        // Healthy connected current plugin completes even when OBS kind detection is unknown.
        let (ready_link, ready_install) = ready_plugin();
        let p = SetupProgress::new(&unknown, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert!(p.plugin_done);
    }

    #[test]
    fn healthy_handshake_overrides_lagging_installer_discovery() {
        let (ready_link, base_install) = ready_plugin();
        let online = obs_state(true);
        // The handshake is proof the plugin works even when discovery still reports lagging
        // files or an outdated install: step done, tile Connected, Continue not blocked.
        for state in [Missing, NoHandshake, Outdated] {
            let install = PluginInstallView {
                state,
                ..base_install.clone()
            };
            let p = SetupProgress::new(&online, AudioRoute::ObsPlugin, &install, &ready_link);
            assert!(p.plugin_done, "{state:?}");
            assert!(p.step_done(WizardStep::Plugin, false), "{state:?}");
            assert_eq!(
                plugin_tile_status(&online, &ready_link, &install, AudioRoute::ObsPlugin),
                ("Connected", StatusTone::Ok),
                "{state:?}"
            );
            assert_eq!(
                continue_block_reason(WizardStep::Plugin, &p, &online, &ready_link, &install),
                None,
                "{state:?}"
            );
        }
        // A staged pending action keeps the step open and the tile not Connected.
        let pending = PluginInstallView {
            state: Outdated,
            pending: Some(PendingPluginAction::Upgrade),
            ..base_install.clone()
        };
        let p = SetupProgress::new(&online, AudioRoute::ObsPlugin, &pending, &ready_link);
        assert!(!p.plugin_done);
        assert_ne!(
            plugin_tile_status(&online, &ready_link, &pending, AudioRoute::ObsPlugin).0,
            "Connected"
        );
        // An older handshake still needs the plugin update (unchanged behavior).
        let mut older = link(PluginLinkState::Connected);
        older.plugin_version = Some("0.0.9".into());
        older.protocol = Some(1);
        let current = PluginInstallView {
            state: Current,
            ..base_install
        };
        let p = SetupProgress::new(&online, AudioRoute::ObsPlugin, &current, &older);
        assert!(!p.plugin_done);
        assert_eq!(
            plugin_tile_status(&online, &older, &current, AudioRoute::ObsPlugin),
            ("Update available", StatusTone::Warn)
        );
        assert_eq!(
            continue_block_reason(WizardStep::Plugin, &p, &online, &older, &current).as_deref(),
            Some("Update the plugin to continue")
        );
    }

    #[test]
    fn resolve_honours_explicit_steps_and_guards_done() {
        let missing = demo_missing_install();
        let (ready_link, ready_install) = ready_plugin();
        let listening = PluginLinkView::default();

        let incomplete = SetupProgress::new(
            &obs_state(true),
            AudioRoute::ObsPlugin,
            &ready_install,
            &ready_link,
        );
        // No explicit step follows the automatic step.
        assert_eq!(incomplete.resolve(None, true), WizardStep::Source);
        // An explicit Done falls back to the automatic step while setup is incomplete.
        assert_eq!(
            incomplete.resolve(Some(WizardStep::Done), true),
            WizardStep::Source
        );
        // Completed steps are viewable (Edit setup path).
        assert_eq!(
            incomplete.resolve(Some(WizardStep::Route), true),
            WizardStep::Route
        );
        assert_eq!(
            incomplete.resolve(Some(WizardStep::Connect), true),
            WizardStep::Connect
        );
        // Back on step 1 with OBS offline stays on the pinned step.
        let offline = SetupProgress::new(
            &obs_state(false),
            AudioRoute::ObsPlugin,
            &missing,
            &listening,
        );
        assert_eq!(
            offline.resolve(Some(WizardStep::Connect), false),
            WizardStep::Connect
        );
        assert_eq!(
            offline.resolve(Some(WizardStep::Done), false),
            WizardStep::Connect
        );
        assert_eq!(
            offline.resolve(Some(WizardStep::Source), false),
            WizardStep::Source
        );

        let complete = SetupProgress::new(
            &obs_with_setup(true, PLUGIN_SETUP_OK),
            AudioRoute::ObsPlugin,
            &ready_install,
            &ready_link,
        );
        assert_eq!(complete.resolve(None, true), WizardStep::Done);
        assert_eq!(
            complete.resolve(Some(WizardStep::Done), true),
            WizardStep::Done
        );
        assert_eq!(
            complete.resolve(Some(WizardStep::Route), true),
            WizardStep::Route
        );
        assert_eq!(
            complete.resolve(Some(WizardStep::Plugin), true),
            WizardStep::Plugin
        );

        // The plugin step does not exist on VB-Cable: an explicit Plugin falls back to auto.
        let cable = SetupProgress::new(&obs_state(true), AudioRoute::Cable, &missing, &listening);
        assert_eq!(
            cable.resolve(Some(WizardStep::Plugin), false),
            WizardStep::Source
        );
        assert_eq!(
            cable.resolve(Some(WizardStep::Route), false),
            WizardStep::Route
        );
    }

    #[test]
    fn continue_is_gated_with_a_clear_reason_per_step() {
        let missing = demo_missing_install();
        let (ready_link, ready_install) = ready_plugin();
        let offline = obs_state(false);
        let online = obs_state(true);
        let mut kind_loaded = obs_state(true);
        kind_loaded.plugin_kind_available = Some(true);
        let listening = PluginLinkView::default();

        // Connect: offline blocks, connected allows.
        let p_off = SetupProgress::new(&offline, AudioRoute::ObsPlugin, &missing, &listening);
        assert_eq!(
            continue_block_reason(WizardStep::Connect, &p_off, &offline, &listening, &missing)
                .as_deref(),
            Some("Connect to OBS to continue")
        );
        let p_on = SetupProgress::new(&online, AudioRoute::ObsPlugin, &missing, &listening);
        assert_eq!(
            continue_block_reason(WizardStep::Connect, &p_on, &online, &listening, &missing),
            None
        );
        // Route is always allowed (a route is always selected).
        assert_eq!(
            continue_block_reason(WizardStep::Route, &p_on, &online, &listening, &missing),
            None
        );

        // Plugin step reasons.
        let p_ready =
            SetupProgress::new(&online, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert_eq!(
            continue_block_reason(
                WizardStep::Plugin,
                &p_ready,
                &online,
                &ready_link,
                &ready_install
            ),
            None
        );
        assert_eq!(
            continue_block_reason(WizardStep::Plugin, &p_on, &online, &listening, &missing)
                .as_deref(),
            Some("Install the plugin to continue")
        );
        let working = PluginInstallView {
            state: Working,
            obs: vec![crate::api::ObsInstallView::default()],
            ..Default::default()
        };
        assert_eq!(
            continue_block_reason(WizardStep::Plugin, &p_on, &online, &listening, &working)
                .as_deref(),
            Some("Waiting for the plugin install to finish")
        );
        let restart = PluginInstallView {
            state: RestartRequired,
            obs: vec![crate::api::ObsInstallView::default()],
            ..Default::default()
        };
        assert_eq!(
            continue_block_reason(WizardStep::Plugin, &p_on, &online, &listening, &restart)
                .as_deref(),
            Some("Restart OBS to finish the plugin setup")
        );
        let no_handshake = PluginInstallView {
            state: NoHandshake,
            obs: vec![crate::api::ObsInstallView::default()],
            ..Default::default()
        };
        assert_eq!(
            continue_block_reason(
                WizardStep::Plugin,
                &p_on,
                &online,
                &listening,
                &no_handshake
            )
            .as_deref(),
            Some("Restart OBS to load the plugin")
        );
        // Disconnected with installed files: ask to connect to check instead of restarting.
        let p_off_ready =
            SetupProgress::new(&offline, AudioRoute::ObsPlugin, &no_handshake, &listening);
        assert_eq!(
            continue_block_reason(
                WizardStep::Plugin,
                &p_off_ready,
                &offline,
                &listening,
                &no_handshake
            )
            .as_deref(),
            Some("Connect to OBS to check the plugin")
        );
        // OBS reports the plugin kind loaded: the plugin step is done, no restart hint.
        let p_loaded = SetupProgress::new(
            &kind_loaded,
            AudioRoute::ObsPlugin,
            &no_handshake,
            &listening,
        );
        assert!(p_loaded.plugin_done);
        assert_eq!(
            continue_block_reason(
                WizardStep::Plugin,
                &p_loaded,
                &kind_loaded,
                &listening,
                &no_handshake
            ),
            None
        );
        let unsupported = PluginInstallView {
            state: UnsupportedObs,
            obs: vec![crate::api::ObsInstallView::default()],
            ..Default::default()
        };
        assert_eq!(
            continue_block_reason(WizardStep::Plugin, &p_on, &online, &listening, &unsupported)
                .as_deref(),
            Some("Switch to VB-Cable \u{2014} it works with OBS 28+")
        );
        let incompatible = PluginInstallView {
            state: Incompatible,
            ..Default::default()
        };
        assert_eq!(
            continue_block_reason(
                WizardStep::Plugin,
                &p_on,
                &online,
                &listening,
                &incompatible
            )
            .as_deref(),
            Some("Update the app, or uninstall and reinstall the plugin")
        );

        // Source step reasons.
        assert_eq!(
            continue_block_reason(WizardStep::Source, &p_off, &offline, &listening, &missing)
                .as_deref(),
            Some("Connect to OBS first")
        );
        assert_eq!(
            continue_block_reason(WizardStep::Source, &p_on, &online, &listening, &missing)
                .as_deref(),
            Some("Finish the plugin step first")
        );
        assert_eq!(
            continue_block_reason(
                WizardStep::Source,
                &p_ready,
                &online,
                &ready_link,
                &ready_install
            )
            .as_deref(),
            Some("Set up the source to finish")
        );
        let p_done = SetupProgress::new(
            &obs_with_setup(true, PLUGIN_SETUP_OK),
            AudioRoute::ObsPlugin,
            &ready_install,
            &ready_link,
        );
        assert_eq!(
            continue_block_reason(
                WizardStep::Source,
                &p_done,
                &online,
                &ready_link,
                &ready_install
            ),
            None
        );
        assert_eq!(
            continue_block_reason(
                WizardStep::Done,
                &p_done,
                &online,
                &ready_link,
                &ready_install
            ),
            None
        );

        // Cable: the source step is not blocked by the plugin.
        let p_cable = SetupProgress::new(&online, AudioRoute::Cable, &missing, &listening);
        assert_eq!(
            continue_block_reason(WizardStep::Source, &p_cable, &online, &listening, &missing)
                .as_deref(),
            Some("Set up the source to finish")
        );
    }

    #[test]
    fn connect_form_error_and_step_marks() {
        assert_eq!(connect_form_error("4455"), None);
        assert_eq!(connect_form_error(" 65535 "), None);
        assert_eq!(connect_form_error("1"), None);
        assert_eq!(connect_form_error("0"), Some(PORT_ERROR));
        assert_eq!(connect_form_error("70000"), Some(PORT_ERROR));
        assert_eq!(connect_form_error("abc"), Some(PORT_ERROR));
        assert_eq!(connect_form_error(""), Some(PORT_ERROR));
        assert!(PORT_ERROR.contains("1 to 65535"));

        assert_eq!(StepMark::of(false), StepMark::Upcoming);
        assert_eq!(StepMark::of(true), StepMark::Done);
        assert!(!StepMark::Upcoming.done());
        assert!(StepMark::Done.done());

        // Connection line shapes.
        assert_eq!(obs_connection_line(&obs_state(false)), "Not connected");
        let mut no_version = obs_state(true);
        no_version.version.clear();
        assert_eq!(obs_connection_line(&no_version), "Connected to OBS");
        assert_eq!(
            obs_connection_line(&obs_state(true)),
            "Connected to OBS (WebSocket 5.5.0)"
        );
        assert_eq!(route_title(AudioRoute::ObsPlugin), ROUTE_PLUGIN_LABEL);
        assert_eq!(route_title(AudioRoute::Cable), ROUTE_CABLE_LABEL);
        assert_eq!(
            route_a11y_label(AudioRoute::ObsPlugin),
            "OBS plugin (direct), default"
        );
        assert_eq!(route_a11y_label(AudioRoute::Cable), "VB-Cable");
    }

    #[test]
    fn link_summary_is_state_aware_and_concise() {
        let ready = Current;
        let summary = link_summary(&link(PluginLinkState::Listening), "0.1.0", ready, None);
        assert_eq!(summary.label, "Installed \u{2014} restart OBS to load it");
        assert_eq!(summary.tone, StatusTone::Info);
        assert!(summary.detail.is_none());

        // OBS reporting the plugin kind loaded turns the listening line into loaded/waiting.
        let mut kind_loaded = obs_state(true);
        kind_loaded.plugin_kind_available = Some(true);
        let loaded = plugin_link_summary(
            &kind_loaded,
            &link(PluginLinkState::Listening),
            "0.1.0",
            ready,
            None,
        );
        assert_eq!(loaded.label, "Loaded in OBS \u{2014} waiting for a source");
        assert_eq!(loaded.tone, StatusTone::Ok);

        // Disconnected: files installed, connection needed to check (no restart or missing claim).
        let offline_ready = plugin_link_summary(
            &obs_state(false),
            &link(PluginLinkState::Listening),
            "0.1.0",
            ready,
            None,
        );
        assert_eq!(
            offline_ready.label,
            "Installed \u{2014} connect to OBS to check"
        );
        assert_eq!(offline_ready.tone, StatusTone::Info);

        // Listening follows the install state: no "waiting" when the plugin is missing.
        let missing = link_summary(&link(PluginLinkState::Listening), "0.1.0", Missing, None);
        assert_eq!(missing.label, "Plugin not installed");
        assert_eq!(missing.tone, StatusTone::Warn);
        assert!(missing.detail.is_none());

        let no_handshake = link_summary(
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

        let unsupported = link_summary(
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
        let plugin = link_summary(&connected, "0.1.0", ready, None);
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
        let summary = link_summary(&older, "0.1.0", Current, None);
        assert!(summary.label.contains("Plugin v0.0.9 is older than v0.1.0"));
        assert!(summary.label.contains("upgrade available"));
        assert!(!summary.label.contains("restart OBS"));
        assert_eq!(summary.tone, StatusTone::Warn);

        let staged = link_summary(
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
        let summary = link_summary(&newer, "0.1.0", Current, None);
        assert!(summary
            .label
            .contains("Plugin v0.2.0 is newer than v0.1.0 (compatible)"));
        assert_eq!(summary.tone, StatusTone::Ok);

        let mut wrong_protocol = link(PluginLinkState::Connected);
        wrong_protocol.plugin_version = Some("0.1.0".into());
        wrong_protocol.protocol = Some(2);
        let summary = link_summary(&wrong_protocol, "0.1.0", Incompatible, None);
        assert_eq!(
            summary.label,
            "OBS plugin incompatible \u{2014} update the app or reinstall the plugin"
        );
        assert!(!summary.label.contains("protocol 2"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut incompatible = link(PluginLinkState::Incompatible);
        incompatible.protocol = Some(3);
        let summary = link_summary(&incompatible, "0.1.0", Incompatible, None);
        assert_eq!(
            summary.label,
            "OBS plugin incompatible \u{2014} update the app or reinstall the plugin"
        );
        assert!(!summary.label.to_lowercase().contains("downgrade"));
        assert_eq!(summary.tone, StatusTone::Error);

        let mut error = link(PluginLinkState::Error);
        error.detail = Some("pipe busy".into());
        let summary = link_summary(&error, "0.1.0", Current, None);
        assert_eq!(summary.label, "Plugin link error: pipe busy");
        assert_eq!(summary.tone, StatusTone::Error);

        let summary = link_summary(&link(PluginLinkState::Error), "0.1.0", Current, None);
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
        assert!(ROUTE_PLUGIN_DESC.contains("Direct to OBS"));
        assert!(ROUTE_CABLE_DESC.contains("VB-Audio"));
        assert!(ROUTE_CABLE_DESC.contains("OBS 28+"));
        assert!(ROUTE_CABLE_DESC.contains("VB-Audio Virtual Cable"));
        assert!(ROUTE_PLUGIN_HINT.contains("needs the bundled OBS plugin"));
        // One short line per route (no second tagline repeating the same fact).
        assert!(ROUTE_PLUGIN_DESC.chars().count() <= 48);
        assert!(ROUTE_CABLE_DESC.chars().count() <= 56);
        assert_eq!(
            crate::api::obs_source_name("", AudioRoute::ObsPlugin),
            "Scene Music (Direct)"
        );
        assert_eq!(PROTOCOL_VERSION, 1);
    }

    #[test]
    fn checklist_titles_and_status_follow_the_snapshot() {
        let missing = demo_missing_install();
        let listening = PluginLinkView::default();
        assert_eq!(step_title(WizardStep::Connect), "Connect to OBS");
        assert_eq!(step_title(WizardStep::Route), "Audio route");
        assert_eq!(step_title(WizardStep::Plugin), "Install the OBS plugin");
        assert_eq!(step_title(WizardStep::Source), "Set up OBS source");
        for step in [
            WizardStep::Connect,
            WizardStep::Route,
            WizardStep::Plugin,
            WizardStep::Source,
            WizardStep::Done,
        ] {
            assert!(!step_title(step).is_empty());
            assert!(!step_status_key(step).is_empty());
        }
        // Complete titles differ from the short stepper labels (used in Continue tooltips).
        assert_ne!(
            step_title(WizardStep::Plugin),
            step_label(WizardStep::Plugin)
        );
        assert_ne!(
            step_title(WizardStep::Source),
            step_label(WizardStep::Source)
        );

        // Fresh first run: offline, plugin route, route not confirmed.
        let offline = obs_state(false);
        let p = SetupProgress::new(&offline, AudioRoute::ObsPlugin, &missing, &listening);
        assert_eq!(p.done_count(false), 0);
        let connect = checklist_status(
            WizardStep::Connect,
            &offline,
            &listening,
            &missing,
            &p,
            false,
        );
        assert_eq!(connect.label, "Not connected");
        assert_eq!(connect.tone, StatusTone::Info);
        assert!(!connect.done);
        let route = checklist_status(WizardStep::Route, &offline, &listening, &missing, &p, false);
        assert_eq!(route.label, "OBS plugin (direct) \u{00b7} default");
        assert_eq!(route.tone, StatusTone::Info);
        assert!(!route.done);
        let plugin = checklist_status(
            WizardStep::Plugin,
            &offline,
            &listening,
            &missing,
            &p,
            false,
        );
        assert_eq!(plugin.label, "Plugin not installed");
        assert_eq!(plugin.tone, StatusTone::Warn);
        assert!(!plugin.done);
        let source = checklist_status(
            WizardStep::Source,
            &offline,
            &listening,
            &missing,
            &p,
            false,
        );
        assert_eq!(source.label, "Waiting for OBS");
        assert_eq!(source.tone, StatusTone::Info);
        assert!(!source.done);
        assert_eq!(
            step_tone(WizardStep::Connect, &offline, &listening, &missing, &p),
            StatusTone::Info
        );
        assert_eq!(
            step_tone(WizardStep::Plugin, &offline, &listening, &missing, &p),
            StatusTone::Warn
        );

        // An OBS connection error turns the Connect step red.
        let mut errored = obs_state(false);
        errored.error = Some("connection refused (os error 10061)".into());
        let pe = SetupProgress::new(&errored, AudioRoute::ObsPlugin, &missing, &listening);
        let connect = checklist_status(
            WizardStep::Connect,
            &errored,
            &listening,
            &missing,
            &pe,
            false,
        );
        assert_eq!(connect.tone, StatusTone::Error);
        assert_eq!(
            step_tone(WizardStep::Connect, &errored, &listening, &missing, &pe),
            StatusTone::Error
        );
        errored.error = Some("   ".into());
        let connect = checklist_status(
            WizardStep::Connect,
            &errored,
            &listening,
            &missing,
            &pe,
            false,
        );
        assert_eq!(connect.tone, StatusTone::Info);

        // Connected + current plugin with no setup result: connect and plugin done, source next.
        let (ready_link, ready_install) = ready_plugin();
        let online = obs_state(true);
        let p = SetupProgress::new(&online, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert_eq!(p.done_count(false), 3);
        let connect = checklist_status(
            WizardStep::Connect,
            &online,
            &ready_link,
            &ready_install,
            &p,
            false,
        );
        assert_eq!(connect.label, "Connected to OBS (WebSocket 5.5.0)");
        assert_eq!(connect.tone, StatusTone::Ok);
        assert!(connect.done);
        let route = checklist_status(
            WizardStep::Route,
            &online,
            &ready_link,
            &ready_install,
            &p,
            false,
        );
        assert_eq!(route.label, "OBS plugin (direct)");
        assert!(route.done);
        let plugin = checklist_status(
            WizardStep::Plugin,
            &online,
            &ready_link,
            &ready_install,
            &p,
            false,
        );
        assert_eq!(plugin.label, "Plugin connected (v0.1.0)");
        assert_eq!(plugin.tone, StatusTone::Ok);
        assert!(plugin.done);
        let source = checklist_status(
            WizardStep::Source,
            &online,
            &ready_link,
            &ready_install,
            &p,
            false,
        );
        assert_eq!(source.label, "Ready to add");
        assert!(!source.done);
        // A confirmed default route counts even before the plugin step is finished.
        let p = SetupProgress::new(&online, AudioRoute::ObsPlugin, &missing, &listening);
        let route = checklist_status(WizardStep::Route, &online, &listening, &missing, &p, true);
        assert!(route.done);
        assert_eq!(route.tone, StatusTone::Ok);

        // A failed source change turns the source row and step red.
        let failed = obs_with_setup(false, PLUGIN_SETUP_OK);
        let pf = SetupProgress::new(&failed, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        let source = checklist_status(
            WizardStep::Source,
            &failed,
            &ready_link,
            &ready_install,
            &pf,
            true,
        );
        assert_eq!(source.label, "Setup failed");
        assert_eq!(source.tone, StatusTone::Error);
        assert!(!source.done);
        assert!(setup_failed(&failed));
        assert!(!setup_failed(&obs_with_setup(true, PLUGIN_SETUP_OK)));
        assert!(!setup_failed(&obs_state(true)));
        assert_eq!(
            step_tone(
                WizardStep::Source,
                &failed,
                &ready_link,
                &ready_install,
                &pf
            ),
            StatusTone::Error
        );

        // A finished setup marks every row done and counts them all.
        let done = obs_with_setup(true, PLUGIN_SETUP_OK);
        let pd = SetupProgress::new(&done, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert_eq!(pd.done_count(true), 4);
        for step in [
            WizardStep::Connect,
            WizardStep::Route,
            WizardStep::Plugin,
            WizardStep::Source,
        ] {
            let status = checklist_status(step, &done, &ready_link, &ready_install, &pd, true);
            assert!(status.done, "{step:?} should be done");
            assert_eq!(status.tone, StatusTone::Ok, "{step:?}");
        }
        assert_eq!(
            checklist_status(
                WizardStep::Source,
                &done,
                &ready_link,
                &ready_install,
                &pd,
                true
            )
            .label,
            "Added to scenes"
        );

        // A successful removal shares setup_message but is not a setup-failed state.
        let removed = obs_with_setup(true, REMOVED_OK);
        let pr = SetupProgress::new(&removed, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert!(!setup_failed(&removed));
        let source = checklist_status(
            WizardStep::Source,
            &removed,
            &ready_link,
            &ready_install,
            &pr,
            true,
        );
        assert_eq!(source.label, "Ready to add");
        assert!(!source.done);

        // VB-Cable: three numbered steps and the plugin row never exists; the source waits
        // for the plugin only on the plugin route.
        let pc = SetupProgress::new(&online, AudioRoute::Cable, &missing, &listening);
        assert_eq!(pc.done_count(false), 2);
        assert_eq!(numbered_steps(AudioRoute::Cable), 3);
        let source = checklist_status(
            WizardStep::Source,
            &online,
            &listening,
            &missing,
            &pc,
            false,
        );
        assert_eq!(source.label, "Ready to add");
    }

    #[test]
    fn plugin_row_status_prefers_link_errors_and_marks_done_only_when_current() {
        let listening = PluginLinkView::default();
        let online = obs_state(true);
        let offline = obs_state(false);
        let mut kind_loaded = online.clone();
        kind_loaded.plugin_kind_available = Some(true);
        // Link errors override whatever the install state says.
        let mut bad_link = link(PluginLinkState::Incompatible);
        bad_link.detail = None;
        let status = plugin_row_status(&online, &bad_link, &ready_plugin().1);
        assert_eq!(status.label, INCOMPATIBLE_LABEL);
        assert_eq!(status.tone, StatusTone::Error);
        assert!(!status.done);
        let mut err_link = link(PluginLinkState::Error);
        err_link.detail = Some("pipe busy".into());
        let status = plugin_row_status(&online, &err_link, &ready_plugin().1);
        assert_eq!(status.label, "Plugin link error: pipe busy");
        assert_eq!(status.tone, StatusTone::Error);
        assert!(!status.done);

        let (ready_link, mut ready_install) = ready_plugin();
        ready_install.bundled_plugin_version = "0.1.0".into();
        let status = plugin_row_status(&online, &ready_link, &ready_install);
        assert_eq!(status.label, "Plugin connected (v0.1.0)");
        assert_eq!(status.tone, StatusTone::Ok);
        assert!(status.done);

        // Files current but OBS does not list the plugin kind yet: restart OBS to load it.
        let status = plugin_row_status(&online, &listening, &ready_install);
        assert_eq!(status.label, "Installed \u{2014} restart OBS to load it");
        assert_eq!(status.tone, StatusTone::Info);
        assert!(!status.done);

        // OBS reports the plugin kind loaded even before a source creates the handshake:
        // the plugin step is complete and the status says loaded/waiting.
        let status = plugin_row_status(&kind_loaded, &listening, &ready_install);
        assert_eq!(status.label, "Loaded in OBS \u{2014} waiting for a source");
        assert_eq!(status.tone, StatusTone::Ok);
        assert!(status.done);
        let no_handshake = PluginInstallView {
            state: NoHandshake,
            ..ready_install.clone()
        };
        let status = plugin_row_status(&kind_loaded, &listening, &no_handshake);
        assert_eq!(status.label, "Loaded in OBS \u{2014} waiting for a source");
        assert!(status.done);

        // OBS offline: files installed, connect to check instead of a false restart/missing.
        let status = plugin_row_status(&offline, &listening, &ready_install);
        assert_eq!(status.label, "Installed \u{2014} connect to OBS to check");
        assert_eq!(status.tone, StatusTone::Info);
        assert!(!status.done);

        // Any other install state reports through the install summary (or link when error).
        for (state, label, tone) in [
            (Missing, "Plugin not installed", StatusTone::Warn),
            (Outdated, "Update available", StatusTone::Warn),
            (
                RestartRequired,
                "Restart OBS to finish updating",
                StatusTone::Warn,
            ),
            (
                UpdateDeferred,
                "Update waiting for OBS to stop streaming/recording",
                StatusTone::Warn,
            ),
            (
                NeedsElevation,
                "Administrator permission required",
                StatusTone::Warn,
            ),
            (
                UnsupportedObs,
                "OBS 33+ required for the plugin",
                StatusTone::Error,
            ),
            (Working, "Working\u{2026}", StatusTone::Info),
            (
                NoHandshake,
                "Installed \u{2014} restart OBS to load it",
                StatusTone::Info,
            ),
            (Error, "Plugin setup error", StatusTone::Error),
        ] {
            let install = PluginInstallView {
                state,
                ..ready_install.clone()
            };
            let status = plugin_row_status(&online, &listening, &install);
            assert_eq!(status.label, label, "{state:?}");
            assert_eq!(status.tone, tone, "{state:?}");
            assert!(!status.done, "{state:?}");
        }

        // Connected with an older plugin handshake: the staged/available link line is shown.
        let mut older = link(PluginLinkState::Connected);
        older.plugin_version = Some("0.0.9".into());
        older.protocol = Some(1);
        let outdated = PluginInstallView {
            state: Outdated,
            ..ready_install.clone()
        };
        let status = plugin_row_status(&online, &older, &outdated);
        assert_eq!(
            status.label,
            "Plugin v0.0.9 is older than v0.1.0 \u{2014} upgrade available"
        );
        assert_eq!(status.tone, StatusTone::Warn);
        // ...and a Current install can never be done while the handshake is old.
        let status = plugin_row_status(&online, &older, &ready_install);
        assert!(status.label.contains("older than v0.1.0"));
        assert_eq!(status.tone, StatusTone::Warn);
        assert!(!status.done);
    }

    #[test]
    fn setup_header_summary_tracks_progress_and_current_step_tone() {
        let missing = demo_missing_install();
        let listening = PluginLinkView::default();
        let (ready_link, ready_install) = ready_plugin();
        let offline = obs_state(false);
        let online = obs_state(true);

        // Fresh first run: nothing done yet.
        let p = SetupProgress::new(&offline, AudioRoute::ObsPlugin, &missing, &listening);
        assert_eq!(setup_summary(&p, false), "0 of 4 done");
        // Connected, default route unconfirmed: one done.
        let p = SetupProgress::new(&online, AudioRoute::ObsPlugin, &missing, &listening);
        assert_eq!(setup_summary(&p, false), "1 of 4 done");
        // Route confirmed: two done (badge/panel name any warning, so the header stays short).
        assert_eq!(setup_summary(&p, true), "2 of 4 done");
        // Ready source: three done.
        let p = SetupProgress::new(&online, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert_eq!(setup_summary(&p, false), "3 of 4 done");
        // Failed source change counts the same numbered progress.
        let failed = obs_with_setup(false, PLUGIN_SETUP_OK);
        let p = SetupProgress::new(&failed, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert_eq!(setup_summary(&p, true), "3 of 4 done");
        // Finished setup (viewed while editing a step) is complete.
        let done = obs_with_setup(true, PLUGIN_SETUP_OK);
        let p = SetupProgress::new(&done, AudioRoute::ObsPlugin, &ready_install, &ready_link);
        assert_eq!(setup_summary(&p, true), "4 of 4 done");
        // VB-Cable counts three numbered steps; the plugin step is not part of the total.
        let p = SetupProgress::new(&online, AudioRoute::Cable, &missing, &listening);
        assert_eq!(setup_summary(&p, false), "2 of 3 done");
    }

    #[test]
    fn setup_tile_pills_and_actions_are_short_and_state_specific() {
        for state in ALL_INSTALL_STATES {
            let (label, _) = plugin_tile_summary(state);
            assert!(!label.trim().is_empty(), "empty tile pill for {state:?}");
            assert!(
                label.len() <= 24,
                "tile pill too long for {state:?}: {label}"
            );
            assert!(!label.contains("protocol"));
        }
        assert_eq!(plugin_tile_summary(Current), ("Installed", StatusTone::Ok));
        assert_eq!(
            plugin_tile_summary(Missing),
            ("Not installed", StatusTone::Warn)
        );
        assert_eq!(
            plugin_tile_summary(Outdated),
            ("Update available", StatusTone::Warn)
        );
        assert_eq!(
            plugin_tile_summary(Incompatible),
            ("Incompatible", StatusTone::Error)
        );
        // On the plugin route the pill merges the live handshake and OBS plugin-kind detection:
        // connected + current reads "Connected"; OBS reports the plugin loaded while no source
        // is connected reads "Loaded"; offline says "Connect to check"; VB-Cable keeps a short
        // installed state.
        let (ready_link, ready_install) = ready_plugin();
        let online = obs_state(true);
        let offline = obs_state(false);
        let mut kind_loaded = online.clone();
        kind_loaded.plugin_kind_available = Some(true);
        assert_eq!(
            plugin_tile_status(&online, &ready_link, &ready_install, AudioRoute::ObsPlugin),
            ("Connected", StatusTone::Ok)
        );
        assert_eq!(
            plugin_tile_status(&online, &ready_link, &ready_install, AudioRoute::Cable),
            ("Installed", StatusTone::Ok)
        );
        assert_eq!(
            plugin_tile_status(
                &online,
                &link(PluginLinkState::Listening),
                &ready_install,
                AudioRoute::ObsPlugin
            ),
            ("Restart OBS", StatusTone::Warn)
        );
        assert_eq!(
            plugin_tile_status(
                &kind_loaded,
                &link(PluginLinkState::Listening),
                &ready_install,
                AudioRoute::ObsPlugin
            ),
            ("Loaded", StatusTone::Ok)
        );
        assert_eq!(
            plugin_tile_status(
                &offline,
                &link(PluginLinkState::Listening),
                &ready_install,
                AudioRoute::ObsPlugin
            ),
            ("Connect to check", StatusTone::Info)
        );
        assert_eq!(
            plugin_tile_status(
                &online,
                &link(PluginLinkState::Incompatible),
                &ready_install,
                AudioRoute::ObsPlugin
            ),
            ("Incompatible", StatusTone::Error)
        );
        assert_eq!(
            plugin_tile_status(
                &online,
                &link(PluginLinkState::Error),
                &ready_install,
                AudioRoute::ObsPlugin
            ),
            ("Link error", StatusTone::Error)
        );

        let idle_obs = ObsState {
            connected: true,
            ..Default::default()
        };
        let missing = install_with_obs(Missing);
        let (kind, label, enabled, _) = plugin_tile_action(&missing, &idle_obs);
        assert_eq!(kind, PluginActionKind::Install);
        assert_eq!(label, "Install plugin");
        assert!(enabled);
        assert!(plugin_tile_action_primary(&missing, &idle_obs, kind));

        let current = install_with_obs(Current);
        let (kind, label, enabled, _) = plugin_tile_action(&current, &idle_obs);
        assert_eq!(kind, PluginActionKind::Install);
        assert_eq!(label, "Reinstall plugin");
        assert!(enabled);
        assert!(!plugin_tile_action_primary(&current, &idle_obs, kind));

        // A staged restart takes over the tile action; it is primary only when enabled.
        let staged = PluginInstallView {
            state: RestartRequired,
            pending: Some(PendingPluginAction::Upgrade),
            ..install_with_obs(RestartRequired)
        };
        let (kind, label, enabled, _) = plugin_tile_action(&staged, &idle_obs);
        assert_eq!(kind, PluginActionKind::Restart);
        assert_eq!(label, "Restart OBS now");
        assert!(enabled);
        assert!(plugin_tile_action_primary(&staged, &idle_obs, kind));
        let streaming = ObsState {
            connected: true,
            streaming: true,
            ..Default::default()
        };
        let (kind, _, enabled, _) = plugin_tile_action(&staged, &streaming);
        assert_eq!(kind, PluginActionKind::Restart);
        assert!(!enabled);
        assert!(!plugin_tile_action_primary(&staged, &streaming, kind));
    }

    #[test]
    fn live_presence_completes_setup_for_song_bearing_scenes_only() {
        let excluded = vec!["Scene 3".to_string()];
        let has_songs = |scene: &str| matches!(scene, "Scene 1" | "Scene 2" | "Scene 3");
        let mut obs = ObsState {
            connected: true,
            scenes: vec![
                "Scene 1".into(),
                "Scene 2".into(),
                "Scene 3".into(),
                "Scene 4".into(),
            ],
            source_presence: crate::api::ObsSourcePresence {
                source_found: true,
                present_scenes: vec!["Scene 1".into()],
                disabled_scenes: Vec::new(),
            },
            ..Default::default()
        };
        // Scene 2 is song-bearing, non-excluded and missing the source.
        assert!(!live_source_ready(&obs, &excluded, has_songs));
        // Scene 4 has no songs and Scene 3 is excluded, so neither blocks readiness.
        obs.source_presence.present_scenes.push("Scene 2".into());
        assert!(live_source_ready(&obs, &excluded, has_songs));
        // Disabled-in-OBS source on a song-bearing scene is not usable audio.
        obs.source_presence.disabled_scenes.push("Scene 1".into());
        assert!(!live_source_ready(&obs, &excluded, has_songs));
        obs.source_presence.disabled_scenes.clear();
        // Zero song-bearing scenes: an existing source is enough, absence is not.
        let no_songs = |_: &str| false;
        assert!(live_source_ready(&obs, &excluded, no_songs));
        obs.source_presence.source_found = false;
        assert!(!live_source_ready(&obs, &excluded, no_songs));
        assert!(!live_source_ready(&obs, &excluded, has_songs));
    }

    #[test]
    fn wizard_source_ready_combines_transient_result_and_live_presence() {
        let excluded: Vec<String> = Vec::new();
        let no_songs = |_: &str| false;

        // Fresh connected OBS with no setup result and no source: not ready.
        let mut obs = ObsState {
            connected: true,
            scenes: vec!["Scene 1".into()],
            ..Default::default()
        };
        assert!(!wizard_source_ready(&obs, None, true, &excluded, no_songs));
        // A transient successful "Set up OBS source" message completes it.
        let message = PLUGIN_SETUP_OK;
        assert!(wizard_source_ready(
            &obs,
            Some(message),
            true,
            &excluded,
            no_songs
        ));
        // A failed or removal message never counts as setup success.
        assert!(!wizard_source_ready(
            &obs,
            Some(message),
            false,
            &excluded,
            no_songs
        ));
        assert!(!wizard_source_ready(
            &obs,
            Some(REMOVED_OK),
            true,
            &excluded,
            no_songs
        ));
        // After a reconnect (no setup message) the live presence still completes it.
        obs.source_presence = crate::api::ObsSourcePresence {
            source_found: true,
            present_scenes: vec!["Scene 1".into()],
            disabled_scenes: Vec::new(),
        };
        assert!(wizard_source_ready(&obs, None, true, &excluded, |_| true));
        // The snapshot-driven progress counts it as Done.
        obs.setup_message = None;
        let install = PluginInstallView {
            state: Current,
            ..Default::default()
        };
        let mut ready_link = link(PluginLinkState::Connected);
        ready_link.plugin_version = Some("0.1.0".into());
        ready_link.protocol = Some(1);
        let p =
            SetupProgress::with_source(&obs, AudioRoute::ObsPlugin, &install, &ready_link, true);
        assert!(p.complete());
        assert_eq!(p.resolve(None, true), WizardStep::Done);
    }

    #[test]
    fn route_status_hint_and_plugin_hint_visibility() {
        assert_eq!(
            route_status_label(AudioRoute::ObsPlugin, false),
            "OBS plugin (direct) \u{00b7} default"
        );
        assert_eq!(
            route_status_label(AudioRoute::ObsPlugin, true),
            "OBS plugin (direct)"
        );
        assert_eq!(route_status_label(AudioRoute::Cable, true), "VB-Cable");

        let install = |state: PluginInstallState| PluginInstallView {
            state,
            ..Default::default()
        };
        // The VB-Cable route hint only shows while the plugin is not current/compatible.
        for state in [
            Working,
            Missing,
            NoHandshake,
            Outdated,
            Incompatible,
            RestartRequired,
            UpdateDeferred,
            NeedsElevation,
            UnsupportedObs,
            Error,
        ] {
            assert!(
                route_plugin_hint_visible(AudioRoute::Cable, &install(state)),
                "{state:?} should show the hint on the cable route"
            );
        }
        for state in [Idle, Current, NewerCompatible] {
            assert!(
                !route_plugin_hint_visible(AudioRoute::Cable, &install(state)),
                "{state:?} should hide the hint"
            );
        }
        for state in [Missing, Current] {
            assert!(!route_plugin_hint_visible(
                AudioRoute::ObsPlugin,
                &install(state)
            ));
        }
    }
}
