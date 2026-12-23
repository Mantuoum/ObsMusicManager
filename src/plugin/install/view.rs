//! Pure plugin-install status classification from discovery, link handshake, pending action
//! and transient operation overrides.

use std::path::Path;

use crate::api::{PluginInstallState, PluginInstallView, PluginLinkState, PluginLinkView};
use crate::plugin::install::discover::{plugin_target_dir, Discovery, OBS_MIN_MAJOR};
use crate::plugin::install::InstallContext;
use crate::plugin::{compare_spoken_version, Compatibility, PLUGIN_VERSION, PROTOCOL_VERSION};

pub(crate) struct ViewInputs<'a> {
    pub scanned: bool,
    pub discovery: &'a Discovery,
    pub context: &'a InstallContext,
    pub pending: Option<crate::api::PendingPluginAction>,
    pub override_state: Option<(PluginInstallState, Option<String>)>,
    pub target_present: &'a dyn Fn(&Path) -> bool,
    /// Invalid/rejected user-chosen or persisted OBS folder: `(raw_path, reason)`. Shown as
    /// `selected_obs_path` with `Error` state and the "Invalid OBS folder: … — …" detail.
    pub invalid_path: Option<&'a (String, String)>,
}

/// Exact detail format for an invalid/rejected user OBS folder (shown by the UI).
pub(crate) fn invalid_path_detail(raw_path: &str, reason: &str) -> String {
    format!("Invalid OBS folder: {raw_path} — {reason}")
}

fn no_handshake_state(present: bool, target: &Path) -> (PluginInstallState, Option<String>) {
    if present {
        (
            PluginInstallState::NoHandshake,
            Some(
                "Plugin files are installed — click Set up OBS source to add it (or restart OBS to load the plugin)."
                    .into(),
            ),
        )
    } else {
        (
            PluginInstallState::Missing,
            Some(format!(
                "The OBS plugin is not installed for OBS (target {}). Click Install / Upgrade plugin for OBS.",
                target.display()
            )),
        )
    }
}

const UNRECOGNISED_PLUGIN_VERSION_DETAIL: &str =
    "Plugin reports an unrecognised version — reinstall or update the plugin.";

fn incompatible_protocol_detail(protocol: Option<u16>) -> String {
    match protocol {
        Some(protocol) => {
            format!("Plugin protocol {protocol} is incompatible — update Obs Music Manager.")
        }
        None => "Plugin protocol unknown is incompatible — update Obs Music Manager.".to_string(),
    }
}

fn version_is_recognised(version: Option<&str>) -> bool {
    let Some(version) = version else {
        return false;
    };
    if version.trim().is_empty() {
        return false;
    }
    matches!(
        compare_spoken_version(PROTOCOL_VERSION, version),
        Compatibility::Current | Compatibility::Outdated | Compatibility::NewerCompatible
    )
}

fn classify_link(link: &PluginLinkView) -> Option<(PluginInstallState, Option<String>)> {
    match link.state {
        PluginLinkState::Incompatible => {
            let detail = match link.protocol {
                Some(protocol) if protocol != PROTOCOL_VERSION => {
                    incompatible_protocol_detail(Some(protocol))
                }
                Some(_) => {
                    // Protocol 1 but rejected: an unrecognised/empty spoken version gets the
                    // actionable version message; other handshake rejections keep the detail.
                    if !version_is_recognised(link.plugin_version.as_deref()) {
                        UNRECOGNISED_PLUGIN_VERSION_DETAIL.to_string()
                    } else if let Some(detail) = &link.detail {
                        format!(
                            "The OBS plugin handshake was rejected: {detail}. Update Obs Music Manager or reinstall the plugin."
                        )
                    } else {
                        "The OBS plugin handshake was rejected by this app. Update Obs Music Manager or reinstall the plugin.".to_string()
                    }
                }
                None => incompatible_protocol_detail(None),
            };
            Some((PluginInstallState::Incompatible, Some(detail)))
        }
        PluginLinkState::Connected => match link.protocol {
            Some(protocol) if protocol != PROTOCOL_VERSION => Some((
                PluginInstallState::Incompatible,
                Some(incompatible_protocol_detail(Some(protocol))),
            )),
            Some(_) => {
                // Protocol 1 connected: compare the spoken version against the bundled one.
                let Some(version) = link.plugin_version.as_deref() else {
                    return Some((
                        PluginInstallState::Incompatible,
                        Some(UNRECOGNISED_PLUGIN_VERSION_DETAIL.to_string()),
                    ));
                };
                if !version_is_recognised(Some(version)) {
                    return Some((
                        PluginInstallState::Incompatible,
                        Some(UNRECOGNISED_PLUGIN_VERSION_DETAIL.to_string()),
                    ));
                }
                match compare_spoken_version(PROTOCOL_VERSION, version) {
                    Compatibility::Current => Some((PluginInstallState::Current, None)),
                    Compatibility::Outdated => Some((
                        PluginInstallState::Outdated,
                        Some(format!(
                            "OBS is running plugin {version} (protocol {PROTOCOL_VERSION}); bundled version is {PLUGIN_VERSION} (protocol {PROTOCOL_VERSION}). Click Install / Upgrade plugin for OBS to update it."
                        )),
                    )),
                    Compatibility::NewerCompatible => Some((
                        PluginInstallState::NewerCompatible,
                        Some(format!(
                            "OBS is running plugin {version}, which is newer than bundled {PLUGIN_VERSION}; it is compatible and kept as-is (no downgrade)."
                        )),
                    )),
                    Compatibility::Incompatible(_) => Some((
                        PluginInstallState::Incompatible,
                        Some(UNRECOGNISED_PLUGIN_VERSION_DETAIL.to_string()),
                    )),
                }
            }
            None => {
                if link.plugin_version.is_some() {
                    Some((
                        PluginInstallState::Incompatible,
                        Some(incompatible_protocol_detail(None)),
                    ))
                } else {
                    None
                }
            }
        },
        PluginLinkState::Listening | PluginLinkState::Error => None,
    }
}

pub(crate) fn build_view(inputs: ViewInputs<'_>) -> PluginInstallView {
    let ViewInputs {
        scanned,
        discovery,
        context,
        pending,
        override_state,
        target_present,
        invalid_path,
    } = inputs;

    let obs = discovery.obs.iter().map(|o| o.view()).collect();
    let selected_obs_path = match invalid_path {
        Some((raw, _)) => Some(raw.clone()),
        None => discovery
            .user
            .as_ref()
            .map(|u| u.root.to_string_lossy().into_owned()),
    };
    let spoken = if context.link.state == PluginLinkState::Connected {
        context.link.plugin_version.as_deref()
    } else {
        None
    };
    let targets = discovery.target_views(|p| target_present(p), spoken);

    let (state, detail) = match invalid_path {
        Some((raw, reason)) => (
            PluginInstallState::Error,
            Some(invalid_path_detail(raw, reason)),
        ),
        None => classify(
            scanned,
            discovery,
            context,
            pending,
            override_state.as_ref(),
            target_present,
        ),
    };

    PluginInstallView {
        obs,
        selected_obs_path,
        bundled_plugin_version: PLUGIN_VERSION.to_string(),
        state,
        detail,
        targets,
        pending,
    }
}

fn classify(
    scanned: bool,
    discovery: &Discovery,
    context: &InstallContext,
    pending: Option<crate::api::PendingPluginAction>,
    override_state: Option<&(PluginInstallState, Option<String>)>,
    target_present: &dyn Fn(&Path) -> bool,
) -> (PluginInstallState, Option<String>) {
    if !scanned {
        return (PluginInstallState::Idle, None);
    }

    if let Some((state, detail)) = override_state {
        if matches!(
            state,
            PluginInstallState::Working
                | PluginInstallState::Error
                | PluginInstallState::NeedsElevation
                | PluginInstallState::UnsupportedObs
        ) {
            return (*state, detail.clone());
        }
    }

    let running = discovery.any_running();
    if pending.is_some() && running {
        if context.obs_streaming || context.obs_recording {
            return (
                PluginInstallState::UpdateDeferred,
                Some(
                    "OBS is streaming or recording; the plugin update is deferred until it is safe to restart OBS."
                        .into(),
                ),
            );
        }
        let detail = match override_state {
            Some((PluginInstallState::RestartRequired, Some(detail))) => detail.clone(),
            _ if context.obs_connected => {
                "Restart OBS to finish the plugin update (use Restart OBS now when idle).".to_string()
            }
            _ => {
                "Restart OBS to finish the plugin update (OBS is not connected to Obs Music Manager over obs-websocket)."
                    .to_string()
            }
        };
        return (PluginInstallState::RestartRequired, Some(detail));
    }

    if let Some((PluginInstallState::RestartRequired, detail)) = override_state {
        return (PluginInstallState::RestartRequired, detail.clone());
    }

    if let Some(unsupported) = discovery.unsupported_primary() {
        return (
            PluginInstallState::UnsupportedObs,
            Some(format!(
                "OBS {} at {} is not supported; the direct audio plugin requires OBS {OBS_MIN_MAJOR} or newer.",
                unsupported.version,
                unsupported.root.display()
            )),
        );
    }

    let Some(obs) = discovery.primary_obs() else {
        return (
            PluginInstallState::Missing,
            Some(
                "No OBS Studio installation was found. Install OBS Studio 33 or newer, or choose your portable OBS folder."
                    .into(),
            ),
        );
    };

    let target = plugin_target_dir(obs.kind, &obs.root, &discovery.layout.program_data);
    let present = target_present(&target);
    if let Some(classified) = classify_link(&context.link) {
        return classified;
    }
    no_handshake_state(present, &target)
}
