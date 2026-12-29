//! `omm-plugin-install` worker state machine: discovery, explicit install/upgrade/uninstall,
//! running-OBS guards, graceful close/restart, staging, elevation fallback and status events.
//!
//! Only manual commands (`InstallOrUpdate`, `Uninstall`, `RestartObs`) ever write plugin files
//! or close OBS. `Scan`, `Context` and `SetObsPath` only refresh status/view. While idle the
//! worker also runs a read-only health poll (`HEALTH_POLL_MS`) that only checks anything when
//! OBS is open (cheap process check when closed): it refreshes discovery on OBS open/close and
//! re-emits the view when the plugin file state changes - detect-and-guide only, never writes,
//! installs, elevates or restarts.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use crate::api::{
    NoticeLevel, ObsKind, PendingPluginAction, PluginInstallState, PluginInstallView,
    PluginLinkState,
};
use crate::plugin::install::apply::{self, ApplyError};
use crate::plugin::install::discover::{
    self, legacy_items, payload_dir_for_app, pending_marker_path, plugin_target_dir, staging_dir,
    staging_root, Discovery, DiscoveryInput, ResolvedObs, OBS_DLL,
};
use crate::plugin::install::helper::{HELPER_EXIT_INVALID, HELPER_EXIT_IO};
use crate::plugin::install::payload;
use crate::plugin::install::platform::{same_path, ElevateError, FileSystem, Platform, RunningObs};
use crate::plugin::install::view::{build_view, ViewInputs};
use crate::plugin::install::{InstallCommand, InstallContext, InstallEvent, StopSignal};
use crate::plugin::{compare_spoken_version, Compatibility, PLUGIN_VERSION};

const CLOSE_WAIT_MS: u32 = 15_000;
const PENDING_POLL_MS: u64 = 500;
/// Idle health-poll period: cheap OBS-running check, plus view refresh while OBS is open.
/// Detection only - never writes files, installs, elevates or restarts anything.
const HEALTH_POLL_MS: u64 = 2000;

enum OpFailure {
    NeedsElevation(String),
    Error(String),
}

fn op_arg(op: PendingPluginAction) -> &'static str {
    match op {
        PendingPluginAction::Install => "install",
        PendingPluginAction::Upgrade => "upgrade",
        PendingPluginAction::Uninstall => "uninstall",
    }
}

fn success_message(
    op: PendingPluginAction,
    target: &Path,
    restarted: bool,
    was_present: bool,
) -> (NoticeLevel, String) {
    let suffix = if restarted { " and restarted OBS" } else { "" };
    match op {
        PendingPluginAction::Install => (
            NoticeLevel::Success,
            format!(
                "Installed OBS plugin {PLUGIN_VERSION} to {}{suffix}.",
                target.display()
            ),
        ),
        PendingPluginAction::Upgrade => (
            NoticeLevel::Success,
            format!(
                "Upgraded OBS plugin to {PLUGIN_VERSION} in {}{suffix}.",
                target.display()
            ),
        ),
        PendingPluginAction::Uninstall => {
            if was_present {
                (
                    NoticeLevel::Success,
                    format!("Removed the OBS plugin from {}{suffix}.", target.display()),
                )
            } else if restarted {
                (
                    NoticeLevel::Info,
                    format!(
                        "No OBS plugin was installed in {} (OBS was restarted).",
                        target.display()
                    ),
                )
            } else {
                (
                    NoticeLevel::Info,
                    format!(
                        "No OBS plugin was installed in {}; nothing to remove.",
                        target.display()
                    ),
                )
            }
        }
    }
}

pub(crate) struct Worker {
    platform: Arc<dyn Platform>,
    fs: Arc<dyn FileSystem>,
    config_dir: PathBuf,
    app_exe: PathBuf,
    user_path: Option<String>,
    context: InstallContext,
    discovery: Discovery,
    pending: Option<PendingPluginAction>,
    override_state: Option<(PluginInstallState, Option<String>)>,
    scanned: bool,
    shutdown: bool,
    stop: Arc<AtomicBool>,
    /// Set when an automatic (non-elevated) pending apply hit access denied; stops the pending
    /// poll from retrying until an explicit command resets it.
    auto_apply_blocked: bool,
    /// Invalid/rejected user OBS folder: `(raw_path, reason)`. Kept until the path is changed
    /// or cleared; drives the view's `selected_obs_path` + Error/"Invalid OBS folder: …" detail.
    path_error: Option<(String, String)>,
    last_view: Option<PluginInstallView>,
    last_user_error_logged: Option<String>,
    /// Last OBS-running state seen by health polling (or seeded by startup discovery).
    /// `None` until startup confirms it; drives closed->open rescan and open->closed flag clear.
    obs_running_last: Option<bool>,
}

impl Worker {
    #[cfg(test)]
    pub(crate) fn new(
        platform: Arc<dyn Platform>,
        fs: Arc<dyn FileSystem>,
        config_dir: PathBuf,
        app_exe: PathBuf,
        initial_obs_install_path: Option<String>,
    ) -> Self {
        Self::with_stop(
            platform,
            fs,
            config_dir,
            app_exe,
            initial_obs_install_path,
            Arc::new(AtomicBool::new(false)),
        )
    }

    pub(crate) fn with_stop(
        platform: Arc<dyn Platform>,
        fs: Arc<dyn FileSystem>,
        config_dir: PathBuf,
        app_exe: PathBuf,
        initial_obs_install_path: Option<String>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        let user_path = initial_obs_install_path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        Worker {
            platform,
            fs,
            config_dir,
            app_exe,
            user_path,
            context: InstallContext::default(),
            discovery: Discovery::default(),
            pending: None,
            override_state: None,
            scanned: false,
            shutdown: false,
            stop,
            auto_apply_blocked: false,
            path_error: None,
            last_view: None,
            last_user_error_logged: None,
            obs_running_last: None,
        }
    }

    pub(crate) fn is_shutdown(&self) -> bool {
        self.shutdown || self.stop.load(Ordering::SeqCst)
    }

    /// True when the pending poll should run (a pending action exists and is not blocked on an
    /// automatic elevation failure).
    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some() && !self.auto_apply_blocked
    }

    fn helper_log_path(&self) -> PathBuf {
        self.config_dir.join("plugin-helper.log")
    }

    // ---------------------------------------------------------------------
    // Helpers
    // ---------------------------------------------------------------------

    fn payload_dir(&self) -> PathBuf {
        payload_dir_for_app(&self.app_exe)
    }

    fn staging_dir(&self) -> PathBuf {
        staging_dir(&self.config_dir)
    }

    fn rescan(&mut self) {
        let env = self.platform.discovery_env();
        let input = DiscoveryInput::from_env(env, self.user_path.clone());
        let platform = self.platform.clone();
        let version_of = |p: &Path| platform.exe_version(p);
        self.discovery = discover::discover(&input, &*self.fs, &version_of);
        // Keep health tracking in sync with discovery so an engine-triggered Scan
        // (or rescan after a transition) does not cause a redundant discovery pass
        // on the next health tick.
        self.obs_running_last = Some(self.discovery.any_running());
    }

    fn build_view_with(
        &self,
        override_state: Option<(PluginInstallState, Option<String>)>,
    ) -> PluginInstallView {
        let fs = &self.fs;
        let target_present = |target: &Path| fs.is_file(&target.join(OBS_DLL));
        build_view(ViewInputs {
            scanned: self.scanned,
            discovery: &self.discovery,
            context: &self.context,
            pending: self.pending,
            override_state,
            target_present: &target_present,
            invalid_path: self.path_error.as_ref(),
        })
    }

    // ---------------------------------------------------------------------
    // Pending-action marker (`<config>/plugin-pending.json`, outside staging)
    // ---------------------------------------------------------------------

    fn marker_path(&self) -> PathBuf {
        pending_marker_path(&self.config_dir)
    }

    fn write_pending_marker(&self, op: PendingPluginAction) {
        let action = match op {
            PendingPluginAction::Install => "install",
            PendingPluginAction::Upgrade => "upgrade",
            PendingPluginAction::Uninstall => "uninstall",
        };
        let value = serde_json::json!({ "action": action, "version": PLUGIN_VERSION });
        let path = self.marker_path();
        let tmp = path.with_extension("json.tmp");
        if std::fs::create_dir_all(&self.config_dir).is_ok()
            && std::fs::write(&tmp, value.to_string()).is_ok()
            && std::fs::rename(&tmp, &path).is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn clear_pending_marker(&self) {
        let path = self.marker_path();
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
    }

    fn read_pending_marker(&self) -> Result<Option<PendingPluginAction>, String> {
        let path = self.marker_path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("could not read {}: {err}", path.display())),
        };
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|err| format!("corrupt pending marker: {err}"))?;
        let version = value
            .get("version")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "pending marker is missing its version".to_string())?;
        if version != PLUGIN_VERSION {
            return Err(format!(
                "pending marker version {version} does not match bundled {PLUGIN_VERSION}"
            ));
        }
        match value.get("action").and_then(|v| v.as_str()) {
            Some("install") => Ok(Some(PendingPluginAction::Install)),
            Some("upgrade") => Ok(Some(PendingPluginAction::Upgrade)),
            Some("uninstall") => Ok(Some(PendingPluginAction::Uninstall)),
            Some(other) => Err(format!("unknown pending marker action \"{other}\"")),
            None => Err("pending marker is missing its action".to_string()),
        }
    }

    fn sync_path_error_from_discovery(&mut self) {
        if self.path_error.is_none() {
            if let (Some(reason), Some(raw)) =
                (self.discovery.user_error.clone(), self.user_path.clone())
            {
                self.path_error = Some((raw, reason));
            }
        }
    }

    fn current_view(&self) -> PluginInstallView {
        self.build_view_with(self.override_state.clone())
    }

    fn push_view(&mut self, events: &mut Vec<InstallEvent>, _force: bool) {
        // Emitted at the end of every command even when unchanged, per the installer contract.
        let view = self.current_view();
        self.last_view = Some(view.clone());
        events.push(InstallEvent::View(view));
    }

    fn log(events: &mut Vec<InstallEvent>, level: &str, text: impl Into<String>) {
        events.push(InstallEvent::Log {
            level: level.to_string(),
            text: text.into(),
        });
    }

    fn notice(events: &mut Vec<InstallEvent>, level: NoticeLevel, message: impl Into<String>) {
        events.push(InstallEvent::Notice {
            level,
            message: message.into(),
        });
    }

    fn note_user_error(&mut self, events: &mut Vec<InstallEvent>) {
        if let Some(err) = self.discovery.user_error.clone() {
            if self.last_user_error_logged.as_deref() != Some(err.as_str()) {
                Self::log(
                    events,
                    "warn",
                    format!("Saved OBS folder is not valid and was ignored: {err}"),
                );
                self.last_user_error_logged = Some(err);
            }
        }
    }

    fn primary_supported_clone(&self) -> Option<ResolvedObs> {
        self.discovery.primary_obs().cloned()
    }

    fn legacy_for_obs(&self, obs: &ResolvedObs) -> Vec<discover::LegacyItem> {
        let layout = &self.discovery.layout;
        let _ = obs;
        legacy_items(layout, &self.discovery.obs_roots())
    }

    fn target_for(&self, obs: &ResolvedObs) -> PathBuf {
        plugin_target_dir(obs.kind, &obs.root, &self.discovery.layout.program_data)
    }

    fn installed_presence(&self, op: PendingPluginAction, obs: &ResolvedObs) -> bool {
        if op == PendingPluginAction::Install {
            return false;
        }
        let target = self.target_for(obs);
        if self.fs.exists(&target) {
            return true;
        }
        if self
            .legacy_for_obs(obs)
            .iter()
            .any(|item| self.fs.exists(item.path()))
        {
            return true;
        }
        if op == PendingPluginAction::Uninstall && self.fs.exists(&staging_root(&self.config_dir)) {
            return true;
        }
        false
    }

    fn set_final_state(
        &mut self,
        events: &mut Vec<InstallEvent>,
        state: PluginInstallState,
        detail: String,
        level: NoticeLevel,
        log_level: &str,
    ) {
        self.pending = None;
        self.auto_apply_blocked = false;
        self.clear_pending_marker();
        self.override_state = Some((state, Some(detail.clone())));
        Self::log(events, log_level, detail.clone());
        Self::notice(events, level, detail);
        self.rescan();
        self.push_view(events, false);
    }

    fn fail_no_obs(&mut self, events: &mut Vec<InstallEvent>) {
        if let Some(unsupported) = self.discovery.unsupported_primary() {
            let detail = format!(
                "OBS {} at {} is not supported; the direct audio plugin requires OBS {} or newer.",
                unsupported.version,
                unsupported.root.display(),
                discover::OBS_MIN_MAJOR
            );
            self.set_final_state(
                events,
                PluginInstallState::UnsupportedObs,
                detail,
                NoticeLevel::Warning,
                "warn",
            );
        } else {
            let detail = "No OBS Studio installation was found. Install OBS Studio 33 or newer, or choose your portable OBS folder first.".to_string();
            self.set_final_state(
                events,
                PluginInstallState::Error,
                detail,
                NoticeLevel::Error,
                "error",
            );
        }
    }

    // ---------------------------------------------------------------------
    // Apply with elevation fallback
    // ---------------------------------------------------------------------

    fn run_helper(
        &self,
        op: PendingPluginAction,
        obs: &ResolvedObs,
        helper_payload: &Path,
        target: &Path,
    ) -> Result<(), OpFailure> {
        let log_path = self.helper_log_path();
        match self.platform.run_helper_elevated(
            op_arg(op),
            &obs.root,
            helper_payload,
            &self.config_dir,
        ) {
            Ok(result) => match result.code {
                0 => Ok(()),
                code if code == HELPER_EXIT_INVALID as u32 => Err(OpFailure::Error(format!(
                    "The elevated helper rejected the plugin {} arguments (exit code {}). See {} for details.",
                    op_arg(op),
                    code,
                    log_path.display()
                ))),
                code if code == HELPER_EXIT_IO as u32 => Err(OpFailure::Error(format!(
                    "The elevated helper could not modify {} (exit code {}). See {} for details.",
                    target.display(),
                    code,
                    log_path.display()
                ))),
                other => Err(OpFailure::Error(format!(
                    "The elevated helper exited with code {other} while modifying {}. See {} for details.",
                    target.display(),
                    log_path.display()
                ))),
            },
            Err(ElevateError::Cancelled) => Err(OpFailure::NeedsElevation(format!(
                "Administrator permission is required to modify {} (the UAC prompt was cancelled). Retry, choose a portable OBS folder under your user profile, or copy the plugin files manually.",
                target.display()
            ))),
            Err(ElevateError::Failed(reason)) => Err(OpFailure::Error(format!(
                "Could not start the elevated plugin helper for {}: {reason}. Retry, or copy the plugin files manually from the app's plugin folder.",
                target.display()
            ))),
        }
    }

    /// Applies `op` directly; on access denied launches the elevated helper (only when
    /// `allow_elevation` is true and an OBS install is known) and re-scans the files afterwards -
    /// never trusting the exit code alone. Automatic pending paths pass `allow_elevation = false`
    /// so they never trigger an unprompted UAC prompt.
    #[allow(clippy::too_many_arguments)]
    fn apply_op(
        &self,
        op: PendingPluginAction,
        payload_dir: &Path,
        obs: Option<&ResolvedObs>,
        staging_for_helper: Option<&Path>,
        allow_elevation: bool,
    ) -> Result<(), OpFailure> {
        let layout = &self.discovery.layout;
        let (target, legacy) = match obs {
            Some(obs) => (
                self.target_for(obs),
                legacy_items(layout, &self.discovery.obs_roots()),
            ),
            None => (
                plugin_target_dir(ObsKind::Regular, Path::new(""), &layout.program_data),
                legacy_items(layout, &[]),
            ),
        };
        let verify = |verify_payload: &Path| -> Result<(), String> {
            match op {
                PendingPluginAction::Install | PendingPluginAction::Upgrade => {
                    apply::verify_installed(&*self.fs, verify_payload, &target)?;
                    apply::verify_legacy_absent(&*self.fs, &legacy)
                }
                PendingPluginAction::Uninstall => {
                    apply::verify_uninstalled(&*self.fs, &target, &legacy)
                }
            }
        };

        let direct = match op {
            PendingPluginAction::Install | PendingPluginAction::Upgrade => apply::apply_install(
                &*self.fs,
                payload_dir,
                &target,
                &self.config_dir,
                &legacy,
                self.platform.now_millis(),
            ),
            PendingPluginAction::Uninstall => {
                apply::apply_uninstall(&*self.fs, &target, &legacy, &self.config_dir).map(|_| ())
            }
        };

        match direct {
            Ok(()) => verify(payload_dir).map_err(|message| {
                OpFailure::Error(format!(
                    "Plugin files in {} could not be verified after writing: {message}",
                    target.display()
                ))
            }),
            Err(err) if err.is_access_denied() => {
                if !allow_elevation {
                    return Err(OpFailure::NeedsElevation(format!(
                        "Administrator permission is required to modify {}. No elevation prompt was shown automatically; click Install / Upgrade plugin for OBS (or Restart OBS now) to retry with elevation, or choose a portable OBS folder under your user profile.",
                        target.display()
                    )));
                }
                let Some(obs) = obs else {
                    return Err(OpFailure::NeedsElevation(format!(
                        "Administrator permission is required to modify {} ({}). Retry as administrator or remove the plugin folder manually.",
                        target.display(),
                        err.message()
                    )));
                };
                let helper_payload = staging_for_helper.unwrap_or(payload_dir);
                self.run_helper(op, obs, helper_payload, &target)?;
                // Re-scan files after the helper; never trust the exit code alone.
                verify(payload_dir).map_err(|message| {
                    OpFailure::Error(format!(
                        "The plugin helper finished, but the files could not be verified: {message}"
                    ))
                })
            }
            Err(err @ ApplyError::Payload(_)) => Err(OpFailure::Error(err.message())),
            Err(err) => Err(OpFailure::Error(err.message())),
        }
    }

    /// Gracefully closes OBS (WM_CLOSE only), waits up to 15 s, applies the staged payload (or
    /// removes for uninstall) and relaunches OBS. Never force-kills OBS.
    fn close_apply_relaunch(
        &mut self,
        events: &mut Vec<InstallEvent>,
        op: PendingPluginAction,
        obs: &ResolvedObs,
        staging: Option<&Path>,
        was_present: bool,
    ) {
        let target = self.target_for(obs);
        let running: Option<RunningObs> = self.discovery.primary_running(Some(obs));
        let Some(running) = running else {
            // OBS is no longer running: apply directly without closing/relaunching.
            self.pending = Some(op);
            let payload_dir = staging
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.payload_dir());
            match self.apply_op(op, &payload_dir, Some(obs), staging, true) {
                Ok(()) => {
                    payload::clear_staging(&*self.fs, &self.config_dir);
                    self.pending = None;
                    self.clear_pending_marker();
                    self.override_state = None;
                    self.rescan();
                    let (level, msg) = success_message(op, &target, false, was_present);
                    Self::log(events, "info", &msg);
                    Self::notice(events, level, msg);
                }
                Err(OpFailure::NeedsElevation(detail)) => {
                    self.finish_failure(events, PluginInstallState::NeedsElevation, detail, true);
                }
                Err(OpFailure::Error(detail)) => {
                    self.finish_failure(events, PluginInstallState::Error, detail, true);
                }
            }
            self.push_view(events, false);
            return;
        };

        let posted = self.platform.close_obs(running.pid);
        Self::log(
            events,
            "info",
            format!(
                "Requested OBS to close gracefully (pid {}{})",
                running.pid,
                if posted {
                    ""
                } else {
                    ", no window message posted"
                }
            ),
        );
        let exited =
            self.platform
                .wait_obs_exit_interruptible(running.pid, CLOSE_WAIT_MS, &self.stop);
        if !exited {
            if self.stop.load(Ordering::SeqCst) {
                // Shutdown requested while waiting for OBS to close: WM_CLOSE was already posted
                // so OBS will still close on its own; only the apply/relaunch steps are skipped
                // (staging, marker and the pending action stay intact for the next session).
                self.pending = Some(op);
                return;
            }
            let detail = format!(
                "OBS did not close within {} seconds; restart OBS manually to finish the plugin update.",
                CLOSE_WAIT_MS / 1000
            );
            self.pending = Some(op);
            self.override_state = Some((PluginInstallState::RestartRequired, Some(detail.clone())));
            Self::log(events, "warn", detail.clone());
            Self::notice(
                events,
                NoticeLevel::Warning,
                "OBS did not close; restart OBS manually to finish the plugin update.",
            );
            self.rescan();
            self.push_view(events, false);
            return;
        }

        let payload_dir = staging
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.payload_dir());
        let applied = self.apply_op(op, &payload_dir, Some(obs), staging, true);
        let launch_exe = match &running.exe_path {
            Some(path) if !same_path(path, &obs.exe_path) => path.clone(),
            _ => obs.exe_path.clone(),
        };
        let launched = self
            .platform
            .launch_obs(&launch_exe, running.command_line.as_deref());

        match applied {
            Ok(()) => {
                payload::clear_staging(&*self.fs, &self.config_dir);
                self.pending = None;
                self.clear_pending_marker();
                self.override_state = None;
                self.rescan();
                match launched {
                    Ok(()) => {
                        let (level, msg) = success_message(op, &target, true, was_present);
                        Self::log(events, "info", &msg);
                        Self::notice(events, level, msg);
                    }
                    Err(err) => {
                        let detail = format!(
                            "The plugin change completed, but OBS could not be restarted: {err}. Start OBS manually."
                        );
                        self.override_state =
                            Some((PluginInstallState::Error, Some(detail.clone())));
                        Self::log(events, "warn", detail.clone());
                        Self::notice(events, NoticeLevel::Warning, detail);
                    }
                }
            }
            Err(OpFailure::NeedsElevation(detail)) => {
                payload::clear_staging(&*self.fs, &self.config_dir);
                self.pending = None;
                self.clear_pending_marker();
                self.override_state =
                    Some((PluginInstallState::NeedsElevation, Some(detail.clone())));
                if let Err(err) = launched {
                    Self::log(
                        events,
                        "warn",
                        format!("OBS could not be restarted: {err}. Start OBS manually."),
                    );
                }
                Self::log(events, "warn", detail.clone());
                Self::notice(events, NoticeLevel::Warning, detail);
                self.rescan();
            }
            Err(OpFailure::Error(detail)) => {
                payload::clear_staging(&*self.fs, &self.config_dir);
                self.pending = None;
                self.clear_pending_marker();
                self.override_state = Some((PluginInstallState::Error, Some(detail.clone())));
                if let Err(err) = launched {
                    Self::log(
                        events,
                        "warn",
                        format!("OBS could not be restarted: {err}. Start OBS manually."),
                    );
                }
                Self::log(events, "error", detail.clone());
                Self::notice(events, NoticeLevel::Error, detail);
                self.rescan();
            }
        }
        self.push_view(events, false);
    }

    fn finish_failure(
        &mut self,
        events: &mut Vec<InstallEvent>,
        state: PluginInstallState,
        detail: String,
        clear_stage: bool,
    ) {
        if clear_stage {
            payload::clear_staging(&*self.fs, &self.config_dir);
        }
        let level = match state {
            PluginInstallState::NeedsElevation => NoticeLevel::Warning,
            _ => NoticeLevel::Error,
        };
        let log_level = match state {
            PluginInstallState::NeedsElevation => "warn",
            _ => "error",
        };
        self.set_final_state(events, state, detail, level, log_level);
    }

    // ---------------------------------------------------------------------
    // Command handlers
    // ---------------------------------------------------------------------

    pub(crate) fn startup(&mut self) -> Vec<InstallEvent> {
        let mut events = Vec::new();
        self.rescan();
        self.scanned = true;
        self.sync_path_error_from_discovery();
        self.note_user_error(&mut events);

        let staging = self.staging_dir();
        let staging_valid = payload::validate_payload_dir(&*self.fs, &staging).is_ok();
        let marker = match self.read_pending_marker() {
            Ok(marker) => marker,
            Err(reason) => {
                // Corrupt / version-mismatched marker: ignore it, remove it once and log.
                self.clear_pending_marker();
                Self::log(
                    &mut events,
                    "warn",
                    format!("Ignored and removed invalid plugin pending marker: {reason}"),
                );
                None
            }
        };
        match marker {
            Some(op @ (PendingPluginAction::Install | PendingPluginAction::Upgrade)) => {
                if !staging_valid {
                    // Marker without a valid staged payload: discard the incomplete pending change.
                    payload::clear_staging(&*self.fs, &self.config_dir);
                    self.clear_pending_marker();
                    self.pending = None;
                    Self::log(
                        &mut events,
                        "warn",
                        "Pending OBS plugin change was discarded: the staged plugin payload is missing or invalid.",
                    );
                } else if self.discovery.any_running() {
                    // Pending install/upgrade left from a previous session while OBS is running.
                    self.pending = Some(op);
                    Self::log(
                        &mut events,
                        "info",
                        format!(
                            "Pending OBS plugin {} found; OBS is running so it stays staged.",
                            op_arg(op)
                        ),
                    );
                } else if let Some(obs) = self.primary_supported_clone() {
                    self.pending = Some(op);
                    let target = self.target_for(&obs);
                    let was_present = self.installed_presence(op, &obs);
                    // Automatic startup apply: direct writes only, never an unprompted UAC prompt.
                    match self.apply_op(op, &staging, Some(&obs), Some(&staging), false) {
                        Ok(()) => {
                            payload::clear_staging(&*self.fs, &self.config_dir);
                            self.clear_pending_marker();
                            self.pending = None;
                            self.auto_apply_blocked = false;
                            self.override_state = None;
                            self.rescan();
                            let (level, msg) = success_message(op, &target, false, was_present);
                            Self::log(
                                &mut events,
                                "info",
                                format!(
                                    "Applied a pending plugin change staged in a previous session: {msg}"
                                ),
                            );
                            Self::notice(&mut events, level, msg);
                        }
                        Err(OpFailure::NeedsElevation(detail)) => {
                            // Keep marker, pending action and staged payload; no UAC prompt.
                            self.pending = Some(op);
                            self.auto_apply_blocked = true;
                            self.override_state =
                                Some((PluginInstallState::NeedsElevation, Some(detail.clone())));
                            Self::log(&mut events, "warn", detail.clone());
                            Self::notice(&mut events, NoticeLevel::Warning, detail);
                        }
                        Err(OpFailure::Error(detail)) => {
                            self.finish_failure(
                                &mut events,
                                PluginInstallState::Error,
                                detail,
                                true,
                            );
                        }
                    }
                } else {
                    // Marker without a supported OBS: discard the incomplete pending change.
                    payload::clear_staging(&*self.fs, &self.config_dir);
                    self.clear_pending_marker();
                    self.pending = None;
                    Self::log(
                        &mut events,
                        "warn",
                        "Pending OBS plugin change was discarded: no supported OBS installation was found.",
                    );
                }
            }
            Some(PendingPluginAction::Uninstall) => {
                // Uninstall supersedes any staged install payload.
                payload::clear_staging(&*self.fs, &self.config_dir);
                self.write_pending_marker(PendingPluginAction::Uninstall);
                self.pending = Some(PendingPluginAction::Uninstall);
                if self.discovery.any_running() {
                    Self::log(
                        &mut events,
                        "info",
                        "Pending OBS plugin removal found; OBS is running so it stays pending.",
                    );
                } else {
                    let obs = self.primary_supported_clone();
                    let layout = &self.discovery.layout;
                    let target = match &obs {
                        Some(obs) => self.target_for(obs),
                        None => {
                            plugin_target_dir(ObsKind::Regular, Path::new(""), &layout.program_data)
                        }
                    };
                    let was_present = match &obs {
                        Some(obs) => self.installed_presence(PendingPluginAction::Uninstall, obs),
                        None => {
                            self.fs.exists(&target)
                                || legacy_items(layout, &[])
                                    .iter()
                                    .any(|item| self.fs.exists(item.path()))
                                || self.fs.exists(&staging_root(&self.config_dir))
                        }
                    };
                    let payload_dir = self.payload_dir();
                    match self.apply_op(
                        PendingPluginAction::Uninstall,
                        &payload_dir,
                        obs.as_ref(),
                        None,
                        false,
                    ) {
                        Ok(()) => {
                            payload::clear_staging(&*self.fs, &self.config_dir);
                            self.clear_pending_marker();
                            self.pending = None;
                            self.auto_apply_blocked = false;
                            self.override_state = None;
                            self.rescan();
                            let (level, msg) = success_message(
                                PendingPluginAction::Uninstall,
                                &target,
                                false,
                                was_present,
                            );
                            Self::log(
                                &mut events,
                                "info",
                                format!(
                                    "Applied the pending plugin removal from a previous session: {msg}"
                                ),
                            );
                            Self::notice(&mut events, level, msg);
                        }
                        Err(OpFailure::NeedsElevation(detail)) => {
                            self.pending = Some(PendingPluginAction::Uninstall);
                            self.auto_apply_blocked = true;
                            self.override_state =
                                Some((PluginInstallState::NeedsElevation, Some(detail.clone())));
                            Self::log(&mut events, "warn", detail.clone());
                            Self::notice(&mut events, NoticeLevel::Warning, detail);
                        }
                        Err(OpFailure::Error(detail)) => {
                            self.finish_failure(
                                &mut events,
                                PluginInstallState::Error,
                                detail,
                                true,
                            );
                        }
                    }
                }
            }
            None => {
                // No marker: never auto-apply leftover staging (e.g. after a superseded install
                // followed by a requested uninstall). Leave it and ignore safely.
                if self.fs.exists(&staging_root(&self.config_dir)) {
                    Self::log(
                        &mut events,
                        "info",
                        "Ignoring leftover plugin staging without a pending action marker.",
                    );
                }
            }
        }

        // Seed health-poll tracking from the final discovery pass so the next tick can tell a
        // closed->open or open->closed transition without any extra process check.
        self.obs_running_last = Some(self.discovery.any_running());
        self.push_view(&mut events, true);
        events
    }

    /// Periodic detect-and-guide health poll (called on the idle `HEALTH_POLL_MS` timeout).
    ///
    /// While OBS is closed only the cheap `Platform::any_obs_running` process check runs:
    /// no discovery, filesystem/plugin probes or events. When OBS opens (first observed
    /// running), discovery is refreshed once so running flags/targets are current; while
    /// OBS stays open the view is rebuilt cheaply (it checks target file presence) and emitted
    /// only when it differs from `last_view`. A single open->closed transition refreshes
    /// discovery to clear stale running flags and emit the changed view once.
    ///
    /// Never writes files, stages/applies plugin changes, logs, shows notices or elevates.
    pub(crate) fn on_health_tick(&mut self) -> Vec<InstallEvent> {
        let mut events = Vec::new();
        if self.is_shutdown() || !self.scanned {
            return events;
        }
        let running = self.platform.any_obs_running();
        let was_running = self.obs_running_last.replace(running);
        if !running {
            if was_running == Some(true) {
                // OBS closed: refresh once so stale running flags are cleared.
                self.rescan();
            } else {
                return events;
            }
        } else if was_running != Some(true) {
            // OBS opened (or first observed running): refresh discovery for running flags,
            // targets and versions.
            self.rescan();
        }
        let view = self.build_view_with(self.override_state.clone());
        if self.last_view.as_ref() != Some(&view) {
            self.last_view = Some(view.clone());
            events.push(InstallEvent::View(view));
        }
        events
    }

    pub(crate) fn on_tick(&mut self) -> Vec<InstallEvent> {
        let mut events = Vec::new();
        if self.pending.is_none() || self.auto_apply_blocked || self.is_shutdown() {
            return events;
        }
        // Cheap process-snapshot-only check: no registry/version/file discovery while OBS is
        // still running.
        if self.platform.any_obs_running() {
            return events;
        }
        // OBS exited while a plugin change was pending: refresh discovery once and apply the
        // pending action directly (automatic paths never trigger a UAC prompt).
        self.rescan();
        let Some(op) = self.pending else {
            return events;
        };
        let obs_opt = self.primary_supported_clone();
        if obs_opt.is_none() && op != PendingPluginAction::Uninstall {
            let detail = "OBS closed, but no supported OBS installation was found to apply the pending plugin change.".to_string();
            self.finish_failure(&mut events, PluginInstallState::Error, detail, true);
            return events;
        }
        let payload_dir = if op == PendingPluginAction::Uninstall {
            self.payload_dir()
        } else {
            self.staging_dir()
        };
        if op != PendingPluginAction::Uninstall
            && payload::validate_payload_dir(&*self.fs, &payload_dir).is_err()
        {
            let detail = format!(
                "OBS closed, but the staged plugin payload is missing or invalid ({}). Click Install / Upgrade plugin for OBS to retry.",
                payload_dir.display()
            );
            self.finish_failure(&mut events, PluginInstallState::Error, detail, true);
            return events;
        }
        let layout = &self.discovery.layout;
        let target = match &obs_opt {
            Some(obs) => self.target_for(obs),
            None => plugin_target_dir(ObsKind::Regular, Path::new(""), &layout.program_data),
        };
        let was_present = match &obs_opt {
            Some(obs) => self.installed_presence(op, obs),
            None => {
                self.fs.exists(&target)
                    || legacy_items(layout, &[])
                        .iter()
                        .any(|item| self.fs.exists(item.path()))
                    || self.fs.exists(&staging_root(&self.config_dir))
            }
        };
        let staging_for_helper = if op == PendingPluginAction::Uninstall {
            None
        } else {
            Some(payload_dir.as_path())
        };
        match self.apply_op(
            op,
            &payload_dir,
            obs_opt.as_ref(),
            staging_for_helper,
            false,
        ) {
            Ok(()) => {
                payload::clear_staging(&*self.fs, &self.config_dir);
                self.pending = None;
                self.auto_apply_blocked = false;
                self.clear_pending_marker();
                self.override_state = None;
                self.rescan();
                let (level, msg) = success_message(op, &target, false, was_present);
                Self::log(
                    &mut events,
                    "info",
                    format!("Applied the pending plugin change after OBS closed: {msg}"),
                );
                Self::notice(&mut events, level, msg);
                self.push_view(&mut events, false);
            }
            Err(OpFailure::NeedsElevation(detail)) => {
                // Access denied on the automatic path: keep the pending action, marker and the
                // staged payload; do not prompt for elevation; an explicit click retries with UAC.
                self.pending = Some(op);
                self.auto_apply_blocked = true;
                self.override_state =
                    Some((PluginInstallState::NeedsElevation, Some(detail.clone())));
                Self::log(&mut events, "warn", detail.clone());
                Self::notice(&mut events, NoticeLevel::Warning, detail);
                self.push_view(&mut events, false);
            }
            Err(OpFailure::Error(detail)) => {
                self.finish_failure(&mut events, PluginInstallState::Error, detail, true);
            }
        }
        events
    }

    pub(crate) fn handle(&mut self, cmd: InstallCommand) -> Vec<InstallEvent> {
        let mut events = Vec::new();
        match cmd {
            InstallCommand::Scan => {
                self.rescan();
                self.sync_path_error_from_discovery();
                self.note_user_error(&mut events);
                self.push_view(&mut events, false);
            }
            InstallCommand::Context(ctx) => {
                self.context = ctx;
                self.push_view(&mut events, false);
            }
            InstallCommand::SetObsPath(path) => self.on_set_obs_path(path, &mut events),
            InstallCommand::InstallOrUpdate => self.on_install_or_update(&mut events),
            InstallCommand::Uninstall => self.on_uninstall(&mut events),
            InstallCommand::RestartObs => self.on_restart_obs(&mut events),
            InstallCommand::Shutdown => {
                self.shutdown = true;
            }
        }
        events
    }

    fn on_set_obs_path(&mut self, path: Option<String>, events: &mut Vec<InstallEvent>) {
        let raw = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        match raw {
            None => {
                self.user_path = None;
                self.path_error = None;
                self.override_state = None;
                self.auto_apply_blocked = false;
                self.last_user_error_logged = None;
                self.rescan();
                events.push(InstallEvent::PathAccepted(None));
                Self::log(
                    events,
                    "info",
                    "Cleared the custom OBS folder; using automatic discovery.",
                );
                self.push_view(events, false);
            }
            Some(trimmed) => {
                let platform = self.platform.clone();
                let version_of = |p: &Path| platform.exe_version(p);
                match discover::validate_user_obs(&trimmed, &*self.fs, &version_of) {
                    Ok(resolved) => {
                        let root = resolved.root.to_string_lossy().into_owned();
                        self.user_path = Some(root.clone());
                        self.path_error = None;
                        self.override_state = None;
                        self.auto_apply_blocked = false;
                        self.last_user_error_logged = None;
                        self.rescan();
                        events.push(InstallEvent::PathAccepted(Some(root.clone())));
                        Self::log(
                            events,
                            "info",
                            format!("Using OBS folder {root} (OBS {})", resolved.version),
                        );
                        self.push_view(events, false);
                    }
                    Err(message) => {
                        // Keep the previous validated path internally (engine keeps previous
                        // settings), but show the rejected raw path + Error detail until the
                        // path is changed or cleared.
                        self.path_error = Some((trimmed.clone(), message.clone()));
                        let view = self.build_view_with(self.override_state.clone());
                        self.last_view = Some(view.clone());
                        events.push(InstallEvent::View(view.clone()));
                        events.push(InstallEvent::PathRejected { message, view });
                    }
                }
            }
        }
    }

    fn on_install_or_update(&mut self, events: &mut Vec<InstallEvent>) {
        // An explicit Install / Upgrade always progresses: clear any stale invalid-folder error
        // so the view reflects the actual install outcome.
        self.auto_apply_blocked = false;
        self.path_error = None;
        self.last_user_error_logged = None;
        self.override_state = None;
        self.rescan();
        if self.discovery.user_error.is_some() {
            // The persisted user path is invalid: fall back to automatic discovery for this
            // explicit install instead of keeping a stale error state.
            self.user_path = None;
            self.rescan();
        }
        self.override_state = Some((
            PluginInstallState::Working,
            Some("Installing or updating the OBS plugin...".into()),
        ));
        self.push_view(events, true);

        let Some(obs) = self.primary_supported_clone() else {
            self.fail_no_obs(events);
            return;
        };
        let target = self.target_for(&obs);

        // Handshake policy: never downgrade a newer compatible plugin; never touch an
        // incompatible one; current = no-op unless legacy owned copies need cleaning.
        if self.context.link.state == PluginLinkState::Incompatible {
            self.override_state = None;
            let msg = "The installed OBS plugin is incompatible with this app; update Obs Music Manager instead of reinstalling the plugin.";
            Self::log(events, "warn", msg);
            Self::notice(events, NoticeLevel::Warning, msg);
            self.push_view(events, false);
            return;
        }
        let mut handshake_outdated = false;
        if self.context.link.state == PluginLinkState::Connected {
            if let (Some(version), Some(protocol)) = (
                self.context.link.plugin_version.clone(),
                self.context.link.protocol,
            ) {
                match compare_spoken_version(protocol, &version) {
                    Compatibility::Current => {
                        let legacy = self.legacy_for_obs(&obs);
                        let legacy_present = legacy.iter().any(|item| self.fs.exists(item.path()));
                        if !legacy_present {
                            self.override_state = None;
                            let msg = format!(
                                "The OBS plugin {PLUGIN_VERSION} is already installed and up to date."
                            );
                            Self::log(events, "info", &msg);
                            Self::notice(events, NoticeLevel::Info, msg);
                            self.push_view(events, false);
                            return;
                        }
                    }
                    Compatibility::NewerCompatible => {
                        self.override_state = None;
                        let msg = format!(
                            "OBS is running plugin {version}, which is newer than bundled {PLUGIN_VERSION}; it was left in place."
                        );
                        Self::log(events, "info", &msg);
                        Self::notice(events, NoticeLevel::Info, msg);
                        self.push_view(events, false);
                        return;
                    }
                    Compatibility::Incompatible(reason) => {
                        self.override_state = None;
                        let msg = format!(
                            "OBS plugin {version} is incompatible with this app ({reason}); update Obs Music Manager."
                        );
                        Self::log(events, "warn", &msg);
                        Self::notice(events, NoticeLevel::Warning, msg);
                        self.push_view(events, false);
                        return;
                    }
                    Compatibility::Outdated => {
                        handshake_outdated = true;
                    }
                }
            }
        }

        let is_upgrade =
            handshake_outdated || self.fs.exists(&target) || self.fs.is_file(&target.join(OBS_DLL));
        let op = if is_upgrade {
            PendingPluginAction::Upgrade
        } else {
            PendingPluginAction::Install
        };

        let app_payload = self.payload_dir();
        if let Err(message) = payload::validate_payload_dir(&*self.fs, &app_payload) {
            let detail = format!("Bundled plugin payload is not usable: {message}");
            self.finish_failure(events, PluginInstallState::Error, detail, false);
            return;
        }

        if !self.discovery.any_running() {
            let was_present = self.installed_presence(op, &obs);
            match self.apply_op(op, &app_payload, Some(&obs), None, true) {
                Ok(()) => {
                    payload::clear_staging(&*self.fs, &self.config_dir);
                    self.pending = None;
                    self.clear_pending_marker();
                    self.override_state = None;
                    self.rescan();
                    let (level, msg) = success_message(op, &target, false, was_present);
                    Self::log(events, "info", &msg);
                    Self::notice(events, level, msg);
                    self.push_view(events, false);
                }
                Err(OpFailure::NeedsElevation(detail)) => {
                    self.finish_failure(events, PluginInstallState::NeedsElevation, detail, false);
                }
                Err(OpFailure::Error(detail)) => {
                    self.finish_failure(events, PluginInstallState::Error, detail, false);
                }
            }
            return;
        }

        // OBS is running: always stage the payload first, never replace a loaded DLL in place.
        let staging = match payload::stage_payload(&*self.fs, &app_payload, &self.config_dir) {
            Ok(staging) => staging,
            Err(message) => {
                self.finish_failure(
                    events,
                    PluginInstallState::Error,
                    format!("Could not stage the plugin payload: {message}"),
                    true,
                );
                return;
            }
        };
        self.pending = Some(op);
        self.write_pending_marker(op);

        if self.context.obs_streaming || self.context.obs_recording {
            self.override_state = None;
            let msg = "OBS is streaming or recording; plugin update deferred until it is safe to restart OBS.";
            Self::log(events, "info", msg);
            Self::notice(events, NoticeLevel::Warning, msg);
            self.push_view(events, false);
            return;
        }
        if !self.context.obs_connected {
            self.override_state = None;
            let msg = "OBS is running but Obs Music Manager is not connected to it over obs-websocket; close and reopen OBS to finish the plugin update (or click Restart OBS now once connected).";
            Self::log(events, "info", msg);
            Self::notice(events, NoticeLevel::Warning, msg);
            self.push_view(events, false);
            return;
        }

        // Running + connected + idle: explicit button click performs the full graceful
        // close -> apply -> relaunch flow.
        let was_present = self.installed_presence(op, &obs);
        self.override_state = Some((
            PluginInstallState::Working,
            Some("Closing OBS to apply the plugin change...".into()),
        ));
        Self::log(
            events,
            "info",
            "OBS is idle; closing it gracefully to apply the plugin change.",
        );
        self.close_apply_relaunch(events, op, &obs, Some(&staging), was_present);
    }

    fn on_uninstall(&mut self, events: &mut Vec<InstallEvent>) {
        self.auto_apply_blocked = false;
        self.override_state = None;
        self.pending = None;
        // A new explicit uninstall supersedes any previously scheduled pending action.
        self.clear_pending_marker();
        self.rescan();
        self.override_state = Some((
            PluginInstallState::Working,
            Some("Removing the OBS plugin...".into()),
        ));
        self.push_view(events, true);

        let obs_opt = self.primary_supported_clone();
        if obs_opt.is_none() {
            if let Some(unsupported) = self.discovery.unsupported_primary() {
                let detail = format!(
                    "OBS {} at {} is not supported; the direct audio plugin requires OBS {} or newer.",
                    unsupported.version,
                    unsupported.root.display(),
                    discover::OBS_MIN_MAJOR
                );
                self.finish_failure(events, PluginInstallState::UnsupportedObs, detail, false);
                return;
            }
        }
        let target = match &obs_opt {
            Some(obs) => self.target_for(obs),
            None => plugin_target_dir(
                ObsKind::Regular,
                Path::new(""),
                &self.discovery.layout.program_data,
            ),
        };

        if self.discovery.any_running() {
            self.pending = Some(PendingPluginAction::Uninstall);
            // Uninstall supersedes any staged install payload; persist the pending action.
            payload::clear_staging(&*self.fs, &self.config_dir);
            self.write_pending_marker(PendingPluginAction::Uninstall);
            self.override_state = None;
            if self.context.obs_streaming || self.context.obs_recording {
                let msg = "OBS is streaming or recording; plugin removal deferred until it is safe to restart OBS.";
                Self::log(events, "info", msg);
                Self::notice(events, NoticeLevel::Warning, msg);
                self.push_view(events, false);
                return;
            }
            if !self.context.obs_connected {
                let msg = "OBS is running but Obs Music Manager is not connected to it over obs-websocket; close and reopen OBS to finish removing the plugin.";
                Self::log(events, "info", msg);
                Self::notice(events, NoticeLevel::Warning, msg);
                self.push_view(events, false);
                return;
            }
            let Some(obs) = obs_opt else {
                let detail = "OBS is running but its installation could not be validated; close OBS manually and click Uninstall again.".to_string();
                self.finish_failure(events, PluginInstallState::Error, detail, false);
                return;
            };
            let was_present = self.installed_presence(PendingPluginAction::Uninstall, &obs);
            self.override_state = Some((
                PluginInstallState::Working,
                Some("Closing OBS to remove the plugin...".into()),
            ));
            Self::log(
                events,
                "info",
                "OBS is idle; closing it gracefully to remove the plugin.",
            );
            self.close_apply_relaunch(
                events,
                PendingPluginAction::Uninstall,
                &obs,
                None,
                was_present,
            );
            return;
        }

        // OBS not running: direct uninstall.
        let was_present = match &obs_opt {
            Some(obs) => self.installed_presence(PendingPluginAction::Uninstall, obs),
            None => {
                let layout = &self.discovery.layout;
                self.fs.exists(&target)
                    || legacy_items(layout, &[])
                        .iter()
                        .any(|item| self.fs.exists(item.path()))
                    || self.fs.exists(&staging_root(&self.config_dir))
            }
        };
        let payload_dir = self.payload_dir();
        match self.apply_op(
            PendingPluginAction::Uninstall,
            &payload_dir,
            obs_opt.as_ref(),
            None,
            true,
        ) {
            Ok(()) => {
                payload::clear_staging(&*self.fs, &self.config_dir);
                self.pending = None;
                self.clear_pending_marker();
                self.override_state = None;
                self.rescan();
                let (level, msg) =
                    success_message(PendingPluginAction::Uninstall, &target, false, was_present);
                Self::log(events, "info", &msg);
                Self::notice(events, level, msg);
                self.push_view(events, false);
            }
            Err(OpFailure::NeedsElevation(detail)) => {
                self.finish_failure(events, PluginInstallState::NeedsElevation, detail, false);
            }
            Err(OpFailure::Error(detail)) => {
                self.finish_failure(events, PluginInstallState::Error, detail, false);
            }
        }
    }

    fn on_restart_obs(&mut self, events: &mut Vec<InstallEvent>) {
        self.auto_apply_blocked = false;
        let Some(op) = self.pending else {
            Self::notice(
                events,
                NoticeLevel::Info,
                "No plugin change is pending; nothing to restart OBS for.",
            );
            self.push_view(events, false);
            return;
        };
        self.override_state = None;
        self.rescan();

        if !self.discovery.any_running() {
            // OBS already closed: just apply the pending change. Install/upgrade need a
            // supported OBS target; a pending uninstall can always clean the regular
            // ProgramData store even when no OBS installation was found.
            let obs_opt = self.primary_supported_clone();
            if obs_opt.is_none() && op != PendingPluginAction::Uninstall {
                self.fail_no_obs(events);
                return;
            }
            let payload_dir = if op == PendingPluginAction::Uninstall {
                self.payload_dir()
            } else {
                self.staging_dir()
            };
            if op != PendingPluginAction::Uninstall
                && payload::validate_payload_dir(&*self.fs, &payload_dir).is_err()
            {
                let detail = format!(
                    "The staged plugin payload is missing or invalid ({}); click Install / Upgrade plugin for OBS to retry.",
                    payload_dir.display()
                );
                self.finish_failure(events, PluginInstallState::Error, detail, true);
                return;
            }
            let layout = &self.discovery.layout;
            let target = match &obs_opt {
                Some(obs) => self.target_for(obs),
                None => plugin_target_dir(ObsKind::Regular, Path::new(""), &layout.program_data),
            };
            let was_present = match &obs_opt {
                Some(obs) => self.installed_presence(op, obs),
                None => {
                    self.fs.exists(&target)
                        || legacy_items(layout, &[])
                            .iter()
                            .any(|item| self.fs.exists(item.path()))
                        || self.fs.exists(&staging_root(&self.config_dir))
                }
            };
            let staging_for_helper = if op == PendingPluginAction::Uninstall {
                None
            } else {
                Some(payload_dir.as_path())
            };
            match self.apply_op(op, &payload_dir, obs_opt.as_ref(), staging_for_helper, true) {
                Ok(()) => {
                    payload::clear_staging(&*self.fs, &self.config_dir);
                    self.pending = None;
                    self.clear_pending_marker();
                    self.override_state = None;
                    self.rescan();
                    let (level, msg) = success_message(op, &target, false, was_present);
                    Self::log(events, "info", &msg);
                    Self::notice(events, level, msg);
                    self.push_view(events, false);
                }
                Err(OpFailure::NeedsElevation(detail)) if obs_opt.is_none() => {
                    // No validated OBS folder to hand to the elevated helper: keep the pending
                    // uninstall + marker so the user can retry as administrator.
                    self.pending = Some(op);
                    self.auto_apply_blocked = true;
                    self.override_state =
                        Some((PluginInstallState::NeedsElevation, Some(detail.clone())));
                    Self::log(events, "warn", detail.clone());
                    Self::notice(events, NoticeLevel::Warning, detail);
                    self.rescan();
                    self.push_view(events, false);
                }
                Err(OpFailure::NeedsElevation(detail)) => {
                    self.finish_failure(events, PluginInstallState::NeedsElevation, detail, true);
                }
                Err(OpFailure::Error(detail)) => {
                    self.finish_failure(events, PluginInstallState::Error, detail, true);
                }
            }
            return;
        }

        if self.context.obs_streaming || self.context.obs_recording {
            let msg = "OBS is streaming or recording; plugin change deferred until it is safe to restart OBS.";
            Self::log(events, "info", msg);
            Self::notice(events, NoticeLevel::Warning, msg);
            self.push_view(events, false);
            return;
        }
        if !self.context.obs_connected {
            let msg = "OBS is not connected to Obs Music Manager over obs-websocket; close and reopen OBS manually to finish the plugin change.";
            Self::log(events, "info", msg);
            Self::notice(events, NoticeLevel::Warning, msg);
            self.push_view(events, false);
            return;
        }
        let Some(obs) = self.primary_supported_clone() else {
            self.fail_no_obs(events);
            return;
        };
        let staging = if op == PendingPluginAction::Uninstall {
            None
        } else {
            let existing = self.staging_dir();
            if payload::validate_payload_dir(&*self.fs, &existing).is_ok() {
                Some(existing)
            } else {
                match payload::stage_payload(&*self.fs, &self.payload_dir(), &self.config_dir) {
                    Ok(staging) => Some(staging),
                    Err(message) => {
                        let detail = format!("Could not stage the plugin payload: {message}");
                        self.finish_failure(events, PluginInstallState::Error, detail, true);
                        return;
                    }
                }
            }
        };
        let was_present = self.installed_presence(op, &obs);
        self.override_state = Some((
            PluginInstallState::Working,
            Some("Restarting OBS to apply the plugin change...".into()),
        ));
        self.push_view(events, true);
        Self::log(
            events,
            "info",
            "Restarting OBS now to apply the pending plugin change.",
        );
        self.close_apply_relaunch(events, op, &obs, staging.as_deref(), was_present);
    }
}

pub(crate) fn coalesce_commands(cmds: Vec<InstallCommand>) -> Vec<InstallCommand> {
    let mut out: Vec<InstallCommand> = Vec::new();
    for cmd in cmds {
        match cmd {
            InstallCommand::Context(ctx) => {
                if let Some(InstallCommand::Context(prev)) = out.last_mut() {
                    *prev = ctx;
                } else {
                    out.push(InstallCommand::Context(ctx));
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn send_all(tx: &Sender<InstallEvent>, events: Vec<InstallEvent>) {
    for event in events {
        let _ = tx.send(event);
    }
}

struct StopGuard(Arc<StopSignal>);

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.0.signal();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExplicitAction {
    InstallOrUpdate,
    Uninstall,
    RestartObs,
}

fn explicit_action_kind(cmd: &InstallCommand) -> Option<ExplicitAction> {
    match cmd {
        InstallCommand::InstallOrUpdate => Some(ExplicitAction::InstallOrUpdate),
        InstallCommand::Uninstall => Some(ExplicitAction::Uninstall),
        InstallCommand::RestartObs => Some(ExplicitAction::RestartObs),
        _ => None,
    }
}

fn worker_loop_inner(mut worker: Worker, rx: Receiver<InstallCommand>, tx: Sender<InstallEvent>) {
    send_all(&tx, worker.startup());
    if worker.is_shutdown() {
        return;
    }
    loop {
        if worker.is_shutdown() {
            break;
        }
        let first = if worker.has_pending() {
            match rx.recv_timeout(Duration::from_millis(PENDING_POLL_MS)) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    if worker.is_shutdown() {
                        break;
                    }
                    send_all(&tx, worker.on_tick());
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(HEALTH_POLL_MS)) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    if worker.is_shutdown() {
                        break;
                    }
                    send_all(&tx, worker.on_health_tick());
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        };
        let mut batch = vec![first];
        batch.extend(rx.try_iter());
        let mut queued = coalesce_commands(batch);
        while !queued.is_empty() {
            if worker.is_shutdown() {
                return;
            }
            let cmd = queued.remove(0);
            let action_kind = explicit_action_kind(&cmd);
            send_all(&tx, worker.handle(cmd));
            if worker.is_shutdown() {
                return;
            }
            if let Some(kind) = action_kind {
                // A rapid double-click can queue the same explicit action while the first one
                // is still running (e.g. blocked in the graceful-close wait). Drop duplicates
                // of that action - both already queued and newly arrived - while keeping
                // Context / Scan / SetObsPath commands in order.
                queued.retain(|c| explicit_action_kind(c) != Some(kind));
                let drained: Vec<InstallCommand> = rx
                    .try_iter()
                    .filter(|c| explicit_action_kind(c) != Some(kind))
                    .collect();
                if !drained.is_empty() {
                    queued.extend(coalesce_commands(drained));
                    queued = coalesce_commands(queued);
                }
            }
        }
    }
}

fn worker_loop(
    worker: Worker,
    rx: Receiver<InstallCommand>,
    tx: Sender<InstallEvent>,
    stopped: Arc<StopSignal>,
) {
    // The guard signals `stopped` on every exit path (including unwind), so `shutdown()` can
    // never block forever waiting for a dead thread.
    let _guard = StopGuard(stopped);
    worker_loop_inner(worker, rx, tx);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_worker(
    platform: Arc<dyn Platform>,
    fs: Arc<dyn FileSystem>,
    config_dir: PathBuf,
    app_exe: PathBuf,
    initial_obs_install_path: Option<String>,
    cmd_rx: crossbeam_channel::Receiver<InstallCommand>,
    stop: Arc<AtomicBool>,
    stopped: Arc<StopSignal>,
) -> (
    Option<JoinHandle<()>>,
    crossbeam_channel::Receiver<InstallEvent>,
) {
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let worker = Worker::with_stop(
        platform,
        fs,
        config_dir,
        app_exe,
        initial_obs_install_path,
        stop,
    );
    let stopped_for_thread = stopped.clone();
    let join = match std::thread::Builder::new()
        .name("omm-plugin-install".into())
        .spawn(move || worker_loop(worker, cmd_rx, event_tx, stopped_for_thread))
    {
        Ok(handle) => Some(handle),
        Err(_) => {
            stopped.signal();
            None
        }
    };
    (join, event_rx)
}

/// Test-only helpers for the worker state machine.
#[cfg(test)]
impl Worker {
    pub(crate) fn test_view(&self) -> PluginInstallView {
        self.current_view()
    }
}

#[allow(dead_code)]
fn _unused_duration() -> Duration {
    Duration::from_millis(PENDING_POLL_MS)
}
