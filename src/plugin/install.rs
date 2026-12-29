//! App-managed OBS source plugin installer/worker (F-01 Phases 1–4).
//!
//! All discovery, filesystem, registry and process work runs on the dedicated
//! `omm-plugin-install` worker thread. Writes happen only on explicit [`InstallCommand`]
//! actions (`InstallOrUpdate`, `Uninstall`, `RestartObs`) or when applying an already-requested
//! pending action after OBS exits / on the next startup. [`InstallCommand::Scan`],
//! [`InstallCommand::Context`] and [`InstallCommand::SetObsPath`] only update status.
//!
//! While idle (`HEALTH_POLL_MS` = 2 s) the worker also performs detect-and-guide periodic health
//! detection so status recovers after the plugin is installed/removed or OBS is started/stopped
//! while the app runs. It only inspects anything while OBS is open (a cheap process check when
//! closed), never writes files, never installs/updates/restarts OBS and never prompts for UAC;
//! it emits a view only when the observed status changes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::api::{
    NoticeLevel, PendingPluginAction, PluginInstallState, PluginInstallView, PluginLinkView,
};

mod apply;
mod discover;
mod helper;
mod payload;
mod platform;
mod view;
mod worker;

#[cfg(test)]
mod tests;

/// Link/OBS state pushed by the engine; used for status classification and restart guards.
#[derive(Clone, Debug, Default)]
pub struct InstallContext {
    pub link: PluginLinkView,
    pub obs_connected: bool,
    pub obs_streaming: bool,
    pub obs_recording: bool,
}

/// Commands accepted by the installer worker.
#[derive(Debug)]
pub enum InstallCommand {
    /// Refresh discovery/status only (never writes plugin files).
    Scan,
    /// Manual click: install/upgrade the plugin (and run the graceful restart flow if safe).
    InstallOrUpdate,
    /// Explicit confirmed uninstall.
    Uninstall,
    /// Explicit "Restart OBS now": graceful close -> apply pending -> relaunch.
    RestartObs,
    /// Validate a user-chosen OBS folder; accepted updates the engine's persisted path.
    SetObsPath(Option<String>),
    /// Engine pushes link/OBS state changes.
    Context(InstallContext),
    Shutdown,
}

/// Events emitted by the installer worker.
#[derive(Clone, Debug)]
pub enum InstallEvent {
    /// Latest plugin-install snapshot view.
    View(PluginInstallView),
    /// Validated/normalized user OBS folder (engine persists + saves).
    PathAccepted(Option<String>),
    /// Invalid user folder; previous path kept, `view` carries the Error state/detail.
    PathRejected {
        message: String,
        view: PluginInstallView,
    },
    /// Engine log line (`info`/`warn`/`error`).
    Log { level: String, text: String },
    /// User-facing toast notice.
    Notice { level: NoticeLevel, message: String },
}

/// One-shot stopped signal shared between the worker thread and [`InstallHandle::shutdown`].
pub(crate) struct StopSignal {
    stopped: Mutex<bool>,
    cv: Condvar,
}

impl StopSignal {
    pub(crate) fn new() -> Self {
        StopSignal {
            stopped: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    pub(crate) fn signal(&self) {
        let mut stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        *stopped = true;
        self.cv.notify_all();
    }

    pub(crate) fn is_signalled(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        while !*stopped {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (guard, wait) = self
                .cv
                .wait_timeout(stopped, remaining)
                .unwrap_or_else(|e| e.into_inner());
            stopped = guard;
            if wait.timed_out() && !*stopped {
                return false;
            }
        }
        true
    }
}

/// Cloneable handle to the installer worker command channel and thread.
#[derive(Clone)]
pub struct InstallHandle {
    tx: crossbeam_channel::Sender<InstallCommand>,
    stop: Arc<AtomicBool>,
    stopped: Arc<StopSignal>,
    join: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl InstallHandle {
    pub fn send(&self, cmd: InstallCommand) {
        let _ = self.tx.send(cmd);
    }

    pub fn update_context(&self, ctx: InstallContext) {
        self.send(InstallCommand::Context(ctx));
    }

    /// Signals the worker to stop and waits up to `timeout` for the thread to exit.
    ///
    /// Returns `true` when the worker stopped within `timeout` (the thread is joined before
    /// returning). Returns `false` when the timeout expired first: the worker keeps finishing
    /// its current operation (a later `shutdown` call can reap it). Idle workers, the pending
    /// poll loop and the graceful-close wait stop promptly; an in-flight quick apply completes
    /// or rolls back before the thread exits, so the filesystem is never left mid-transaction.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(InstallCommand::Shutdown);
        if !self.stopped.wait_timeout(timeout) {
            return false;
        }
        let handle = self.join.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        true
    }

    /// True once the worker thread has signalled that it exited.
    #[allow(dead_code)]
    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped.is_signalled()
    }
}

/// Spawns the `omm-plugin-install` worker thread with the real Windows platform.
///
/// `config_dir` is the engine's config directory (staging/backups live there); `app_exe` is
/// `current_exe()` with the bundled payload at `<app_exe dir>/plugin`;
/// `initial_obs_install_path` is the persisted `settings.obs_install_path` revalidated by the
/// initial scan. Never blocks the caller; the worker starts with a scan (and applies a valid
/// staged payload left from a previous session when OBS is not running).
pub fn spawn(
    config_dir: PathBuf,
    app_exe: PathBuf,
    initial_obs_install_path: Option<String>,
) -> (InstallHandle, crossbeam_channel::Receiver<InstallEvent>) {
    let platform = Arc::new(platform::RealPlatform::new(app_exe.clone()));
    let fs = platform::real_fs();
    spawn_with(config_dir, app_exe, initial_obs_install_path, platform, fs)
}

pub(crate) fn spawn_with(
    config_dir: PathBuf,
    app_exe: PathBuf,
    initial_obs_install_path: Option<String>,
    platform: Arc<dyn platform::Platform>,
    fs: Arc<dyn platform::FileSystem>,
) -> (InstallHandle, crossbeam_channel::Receiver<InstallEvent>) {
    // A relative config dir (e.g. relative `OMM_CONFIG_DIR`) would be rejected by the
    // elevated helper's normalized-path validation; normalize once here for staging, backups,
    // logs and helper invocations.
    let config_dir = platform::absolutize_config_dir(config_dir);
    let (tx, rx) = crossbeam_channel::unbounded();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(StopSignal::new());
    let (join, events) = worker::spawn_worker(
        platform,
        fs,
        config_dir,
        app_exe,
        initial_obs_install_path,
        rx,
        stop.clone(),
        stopped.clone(),
    );
    let handle = InstallHandle {
        tx,
        stop,
        stopped,
        join: Arc::new(Mutex::new(join)),
    };
    (handle, events)
}

/// Early `--plugin-helper <install|upgrade|uninstall> <obs-folder> <payload-dir>` dispatch.
/// Returns `Some(exit_code)` only when `argv[1] == "--plugin-helper"`.
pub fn helper_dispatch() -> Option<i32> {
    helper::helper_dispatch()
}

/// Re-exported for engine/tests that used the shared pending type through this module.
pub use crate::api::PendingPluginAction as InstallPendingAction;

#[allow(dead_code)]
fn _state_types() -> (PluginInstallState, Option<PendingPluginAction>) {
    (PluginInstallState::Idle, None)
}
