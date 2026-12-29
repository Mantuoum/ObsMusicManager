//! Unit tests for the plugin installer: discovery/classification, payload validation,
//! apply/upgrade/rollback/uninstall, guards, helper validation and worker events.
//!
//! Every test uses temp directories under `std::env::temp_dir()` (removed on drop) and mocks
//! for processes/registry/UAC. Nothing touches the real OBS install, ProgramData or UAC.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::apply::{self, ApplyError};
use super::discover::{
    self, classify_obs, discover, legacy_items, payload_dir_for_app, pending_marker_path,
    plugin_target_dir, resolve_obs_location, staging_dir, staging_root, validate_user_obs,
    version_major, DiscoveryInput, LegacyItem, ResolveError, OBS_DLL,
};
use super::helper::{
    helper_main, plan_helper, HelperEnv, HELPER_EXIT_INVALID, HELPER_EXIT_IO, HELPER_EXIT_OK,
};
use super::payload;
use super::platform::{
    absolutize_config_dir, format_helper_params, process_pid_present,
    registry_candidates_from_values, strip_verbatim_prefix, DiscoveryEnv, ElevateError,
    ElevateResult, FileSystem, LayoutEnv, Platform, RealFs, RunningObs,
};
use super::view::{build_view, ViewInputs};
use super::worker::{coalesce_commands, Worker};
use super::{spawn_with, InstallCommand, InstallContext, InstallEvent, InstallHandle};
use crate::api::{
    NoticeLevel, ObsKind, PendingPluginAction, PluginInstallState, PluginInstallView,
    PluginLinkState, PluginLinkView, PluginStats,
};

// ---------------------------------------------------------------------------
// Shared test utilities
// ---------------------------------------------------------------------------

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "omm-install-test-{}-{}-{}",
            std::process::id(),
            id,
            label
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        let path = strip_verbatim_prefix(std::fs::canonicalize(&path).expect("canonicalize temp"));
        TempDir { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn key(path: &Path) -> String {
    discover::path_key(path)
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, bytes).expect("write file");
}

fn read_file(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn write_marker(fx: &Fixture, action: &str) {
    write_file(
        &pending_marker_path(&fx.config_dir),
        format!("{{\"action\":\"{action}\",\"version\":\"0.1.0\"}}").as_bytes(),
    );
}

fn marker_exists(fx: &Fixture) -> bool {
    pending_marker_path(&fx.config_dir).exists()
}

fn make_payload(dir: &Path, dll: &str, license: &str, readme: &str) {
    write_file(&dir.join("obs-music-manager.dll"), dll.as_bytes());
    write_file(&dir.join("LICENSE"), license.as_bytes());
    write_file(&dir.join("README.txt"), readme.as_bytes());
}

fn make_obs_portable(root: &Path) -> PathBuf {
    let exe = root.join("obs64.exe");
    write_file(&exe, b"MZ fake obs");
    exe
}

fn make_obs_installed(root: &Path) -> PathBuf {
    let exe = root.join("bin").join("64bit").join("obs64.exe");
    write_file(&exe, b"MZ fake obs");
    exe
}

/// Filesystem wrapper around `RealFs` that can inject copy/rename/create/remove failures and
/// report a path as a reparse point.
struct FaultFs {
    inner: RealFs,
    fail_copy_needle: Option<String>,
    fail_rename_needle: Option<String>,
    deny_create_needle: Option<String>,
    deny_remove_needle: Option<String>,
    reparse_needle: Option<String>,
    /// Counts `is_file` probes (view target-presence checks) for read-only health tests.
    is_file_calls: AtomicU64,
}

impl FaultFs {
    fn new() -> Self {
        FaultFs {
            inner: RealFs,
            fail_copy_needle: None,
            fail_rename_needle: None,
            deny_create_needle: None,
            deny_remove_needle: None,
            reparse_needle: None,
            is_file_calls: AtomicU64::new(0),
        }
    }

    fn is_file_calls(&self) -> u64 {
        self.is_file_calls.load(Ordering::SeqCst)
    }

    fn matches(needle: &Option<String>, path: &Path) -> bool {
        match needle {
            Some(needle) => key(path).contains(&needle.to_ascii_lowercase()),
            None => false,
        }
    }

    fn with_copy_fail(mut self, needle: &str) -> Self {
        self.fail_copy_needle = Some(needle.to_string());
        self
    }

    fn with_rename_fail(mut self, needle: &str) -> Self {
        self.fail_rename_needle = Some(needle.to_string());
        self
    }

    fn with_deny_create(mut self, needle: &str) -> Self {
        self.deny_create_needle = Some(needle.to_string());
        self
    }

    fn with_deny_remove(mut self, needle: &str) -> Self {
        self.deny_remove_needle = Some(needle.to_string());
        self
    }

    fn with_reparse(mut self, needle: &str) -> Self {
        self.reparse_needle = Some(needle.to_string());
        self
    }
}

impl FileSystem for FaultFs {
    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        self.is_file_calls.fetch_add(1, Ordering::SeqCst);
        if Self::matches(&self.reparse_needle, path) {
            return false;
        }
        self.inner.is_file(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        if Self::matches(&self.reparse_needle, path) {
            return false;
        }
        self.inner.is_dir(path)
    }

    fn is_reparse(&self, path: &Path) -> bool {
        Self::matches(&self.reparse_needle, path) || self.inner.is_reparse(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        self.inner.read_dir(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        if Self::matches(&self.deny_create_needle, path) {
            return Err(io::Error::from_raw_os_error(5));
        }
        self.inner.create_dir_all(path)
    }

    fn copy_file(&self, src: &Path, dst: &Path) -> io::Result<()> {
        if Self::matches(&self.fail_copy_needle, dst) {
            return Err(io::Error::other("injected copy failure"));
        }
        self.inner.copy_file(src, dst)
    }

    fn rename(&self, src: &Path, dst: &Path) -> io::Result<()> {
        if Self::matches(&self.fail_rename_needle, src) {
            return Err(io::Error::other("injected rename failure"));
        }
        self.inner.rename(src, dst)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        if Self::matches(&self.deny_remove_needle, path) {
            return Err(io::Error::from_raw_os_error(5));
        }
        self.inner.remove_file(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        if Self::matches(&self.deny_remove_needle, path) {
            return Err(io::Error::from_raw_os_error(5));
        }
        self.inner.remove_dir_all(path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.inner.canonicalize(path)
    }

    fn file_len(&self, path: &Path) -> io::Result<u64> {
        self.inner.file_len(path)
    }
}

// ---------------------------------------------------------------------------
// Mock platform (processes, versions, close/relaunch, elevated helper)
// ---------------------------------------------------------------------------

type HelperAction = Arc<dyn Fn() + Send + Sync>;

struct MockState {
    env: DiscoveryEnv,
    versions: HashMap<String, String>,
    now: u64,
    close_calls: Vec<u32>,
    close_ok: bool,
    wait_exit: bool,
    wait_calls: Vec<(u32, u32)>,
    auto_exit_on_close: bool,
    launch_calls: Vec<(PathBuf, Option<String>)>,
    launch_result: Result<(), String>,
    helper_calls: Vec<(String, PathBuf, PathBuf, PathBuf)>,
    helper_result: Result<ElevateResult, ElevateError>,
    helper_action: Option<HelperAction>,
    discovery_calls: usize,
    cheap_running_checks: usize,
    /// When true, `wait_obs_exit_interruptible` blocks until the worker stop flag is set,
    /// simulating a slow graceful-close wait that is interrupted by shutdown.
    wait_blocks_on_stop: bool,
    /// Optional release gate: while set, `wait_obs_exit_interruptible` blocks until the flag
    /// becomes true or the worker stop flag is set (lets tests queue duplicate commands while
    /// an explicit action is in flight).
    wait_gate: Option<Arc<AtomicBool>>,
}

struct MockPlatform {
    state: Arc<Mutex<MockState>>,
}

impl MockPlatform {
    fn new(env: DiscoveryEnv, versions: HashMap<String, String>) -> Self {
        MockPlatform {
            state: Arc::new(Mutex::new(MockState {
                env,
                versions,
                now: 1_000,
                close_calls: Vec::new(),
                close_ok: true,
                wait_exit: true,
                wait_calls: Vec::new(),
                auto_exit_on_close: true,
                launch_calls: Vec::new(),
                launch_result: Ok(()),
                helper_calls: Vec::new(),
                helper_result: Ok(ElevateResult { code: 0 }),
                helper_action: None,
                discovery_calls: 0,
                cheap_running_checks: 0,
                wait_blocks_on_stop: false,
                wait_gate: None,
            })),
        }
    }
}

impl Platform for MockPlatform {
    fn discovery_env(&self) -> DiscoveryEnv {
        let mut state = self.state.lock().unwrap();
        state.discovery_calls += 1;
        state.env.clone()
    }

    fn any_obs_running(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        state.cheap_running_checks += 1;
        !state.env.running.is_empty()
    }

    fn exe_version(&self, exe: &Path) -> Option<String> {
        self.state.lock().unwrap().versions.get(&key(exe)).cloned()
    }

    fn close_obs(&self, pid: u32) -> bool {
        let mut state = self.state.lock().unwrap();
        state.close_calls.push(pid);
        if state.close_ok {
            if state.auto_exit_on_close {
                state.env.running.retain(|r| r.pid != pid);
            }
            true
        } else {
            false
        }
    }

    fn wait_obs_exit(&self, pid: u32, timeout_ms: u32) -> bool {
        let mut state = self.state.lock().unwrap();
        state.wait_calls.push((pid, timeout_ms));
        state.wait_exit
    }

    fn wait_obs_exit_interruptible(&self, pid: u32, timeout_ms: u32, stop: &AtomicBool) -> bool {
        let (block_on_stop, gate, wait_exit) = {
            let mut state = self.state.lock().unwrap();
            state.wait_calls.push((pid, timeout_ms));
            (
                state.wait_blocks_on_stop,
                state.wait_gate.clone(),
                state.wait_exit,
            )
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        if block_on_stop {
            while !stop.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            return false;
        }
        if let Some(gate) = gate {
            while !gate.load(Ordering::SeqCst)
                && !stop.load(Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if stop.load(Ordering::SeqCst) {
                return false;
            }
        }
        wait_exit
    }

    fn launch_obs(&self, exe: &Path, command_line: Option<&str>) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state
            .launch_calls
            .push((exe.to_path_buf(), command_line.map(str::to_string)));
        state.launch_result.clone()
    }

    fn run_helper_elevated(
        &self,
        op: &str,
        obs_folder: &Path,
        payload_dir: &Path,
        config_dir: &Path,
    ) -> Result<ElevateResult, ElevateError> {
        let (result, action) = {
            let mut state = self.state.lock().unwrap();
            state.helper_calls.push((
                op.to_string(),
                obs_folder.to_path_buf(),
                payload_dir.to_path_buf(),
                config_dir.to_path_buf(),
            ));
            (state.helper_result.clone(), state.helper_action.clone())
        };
        if let (Ok(_), Some(action)) = (&result, action) {
            action();
        }
        result
    }

    fn now_millis(&self) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.now += 1;
        state.now
    }
}

struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    obs_root: PathBuf,
    obs_exe: PathBuf,
    program_files: PathBuf,
    program_data: PathBuf,
    app_exe: PathBuf,
    config_dir: PathBuf,
    payload_dir: PathBuf,
    fs: Arc<FaultFs>,
    mock: Arc<MockPlatform>,
    state: Arc<Mutex<MockState>>,
    versions: HashMap<String, String>,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let tmp = TempDir::new(label);
        let root = tmp.path().to_path_buf();
        let obs_root = root.join("obs-portable");
        let obs_exe = make_obs_portable(&obs_root);
        let program_files = root.join("ProgramFiles");
        let program_data = root.join("ProgramData");
        std::fs::create_dir_all(&program_files).unwrap();
        std::fs::create_dir_all(&program_data).unwrap();
        let app_exe = root.join("app").join("obs-music-manager.exe");
        write_file(&app_exe, b"MZ app");
        let payload_dir = payload_dir_for_app(&app_exe);
        make_payload(&payload_dir, "NEW-DLL", "NEW-LICENSE", "NEW-README");
        let config_dir = root.join("app").join("config");
        let mut versions = HashMap::new();
        versions.insert(key(&obs_exe), "33.0.3".to_string());
        let env = DiscoveryEnv {
            running: Vec::new(),
            registry_candidates: Vec::new(),
            default_exe: None,
            layout: LayoutEnv {
                program_data: program_data.clone(),
                program_files: vec![program_files.clone()],
                installed_exes: Vec::new(),
            },
        };
        let mock = Arc::new(MockPlatform::new(env, versions.clone()));
        let state = mock.state.clone();
        let fs = Arc::new(FaultFs::new());
        Fixture {
            _tmp: tmp,
            root,
            obs_root,
            obs_exe,
            program_files,
            program_data,
            app_exe,
            config_dir,
            payload_dir,
            fs,
            mock,
            state,
            versions,
        }
    }

    fn worker(&self, initial: Option<String>) -> Worker {
        Worker::new(
            self.mock.clone(),
            self.fs.clone(),
            self.config_dir.clone(),
            self.app_exe.clone(),
            initial,
        )
    }

    fn worker_with_fs(&self, fs: Arc<FaultFs>, initial: Option<String>) -> Worker {
        Worker::new(
            self.mock.clone(),
            fs,
            self.config_dir.clone(),
            self.app_exe.clone(),
            initial,
        )
    }

    fn user_path_str(&self) -> String {
        self.obs_root.to_string_lossy().into_owned()
    }

    fn worker_user(&self) -> Worker {
        self.worker(Some(self.user_path_str()))
    }

    fn portable_target(&self) -> PathBuf {
        self.obs_root.join("plugins").join("obs-music-manager")
    }

    fn regular_target(&self) -> PathBuf {
        self.program_data
            .join("obs-studio")
            .join("plugins")
            .join("obs-music-manager")
    }

    fn set_running(&self, pid: u32, cmd: Option<&str>) {
        self.state.lock().unwrap().env.running = vec![RunningObs {
            pid,
            exe_path: Some(self.obs_exe.clone()),
            command_line: cmd.map(str::to_string),
        }];
    }

    fn ctx(&self, connected: bool, streaming: bool, recording: bool) -> InstallContext {
        InstallContext {
            link: PluginLinkView::default(),
            obs_connected: connected,
            obs_streaming: streaming,
            obs_recording: recording,
        }
    }

    fn ctx_link(
        &self,
        state: PluginLinkState,
        version: Option<&str>,
        protocol: Option<u16>,
    ) -> InstallContext {
        InstallContext {
            link: PluginLinkView {
                state,
                plugin_version: version.map(str::to_string),
                protocol,
                obs_version: None,
                detail: None,
                stats: None,
            },
            obs_connected: true,
            obs_streaming: false,
            obs_recording: false,
        }
    }
}

fn view_events(events: &[InstallEvent]) -> Vec<PluginInstallView> {
    events
        .iter()
        .filter_map(|e| match e {
            InstallEvent::View(v) => Some(v.clone()),
            _ => None,
        })
        .collect()
}

fn last_view(events: &[InstallEvent]) -> PluginInstallView {
    view_events(events)
        .last()
        .cloned()
        .expect("expected a View event")
}

fn notice_events(events: &[InstallEvent]) -> Vec<(NoticeLevel, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            InstallEvent::Notice { level, message } => Some((*level, message.clone())),
            _ => None,
        })
        .collect()
}

fn log_events(events: &[InstallEvent]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            InstallEvent::Log { level, text } => Some((level.clone(), text.clone())),
            _ => None,
        })
        .collect()
}

fn user_error_events(events: &[InstallEvent]) -> Vec<(String, PluginInstallView)> {
    events
        .iter()
        .filter_map(|e| match e {
            InstallEvent::PathRejected { message, view } => Some((message.clone(), view.clone())),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Discovery / validation
// ---------------------------------------------------------------------------

#[test]
fn resolve_accepts_portable_nested_and_direct_exe_paths() {
    let tmp = TempDir::new("resolve");
    let fs = RealFs;
    // Portable layout: <folder>\obs64.exe
    let portable = tmp.join("OBS-Portable");
    let portable_exe = make_obs_portable(&portable);
    let versions = HashMap::from([(key(&portable_exe), "33.0.3".to_string())]);
    let version_of = |p: &Path| versions.get(&key(p)).cloned();

    let res = resolve_obs_location(&portable, &fs, &version_of).unwrap();
    assert_eq!(res.root, portable);
    assert_eq!(res.exe_path, portable_exe);
    assert_eq!(res.version, "33.0.3");
    assert!(res.supported);

    // Passing the exe directly works too.
    let res_exe = resolve_obs_location(&portable_exe, &fs, &version_of).unwrap();
    assert_eq!(res_exe.root, portable);
    assert_eq!(res_exe.exe_path, portable_exe);

    // Installed layout: <root>\bin\64bit\obs64.exe
    let installed = tmp.join("obs-installed");
    let installed_exe = make_obs_installed(&installed);
    let versions2 = HashMap::from([(key(&installed_exe), "34.0.1".to_string())]);
    let version_of2 = |p: &Path| versions2.get(&key(p)).cloned();
    let res_inst = resolve_obs_location(&installed, &fs, &version_of2).unwrap();
    assert_eq!(res_inst.root, installed);
    assert_eq!(res_inst.exe_path, installed_exe);
    assert!(res_inst.supported);

    let res_inst_exe = resolve_obs_location(&installed_exe, &fs, &version_of2).unwrap();
    assert_eq!(res_inst_exe.root, installed);

    // Empty nested folder without obs64.exe is rejected.
    let empty = tmp.join("empty");
    std::fs::create_dir_all(empty.join("bin").join("64bit")).unwrap();
    let err = validate_user_obs(&empty.to_string_lossy(), &fs, &version_of).unwrap_err();
    assert!(err.contains("No obs64.exe found in"), "{err}");
}

#[test]
fn resolve_rejects_missing_relative_parent_dir_and_reparse() {
    let tmp = TempDir::new("resolve-bad");
    let fs = RealFs;
    let versions: HashMap<String, String> = HashMap::new();
    let version_of = |p: &Path| versions.get(&key(p)).cloned();

    let missing = tmp.join("does-not-exist");
    let err = resolve_obs_location(&missing, &fs, &version_of).unwrap_err();
    assert!(matches!(err, ResolveError::NotFound(_)), "{err:?}");
    assert!(err.message().contains("No obs64.exe found in"));

    let portable = tmp.join("OBS");
    let exe = make_obs_portable(&portable);
    let versions = HashMap::from([(key(&exe), "33.0.3".to_string())]);
    let version_of = |p: &Path| versions.get(&key(p)).cloned();

    let relative = Path::new(r"relative\obs-studio");
    let err = resolve_obs_location(relative, &fs, &version_of).unwrap_err();
    assert!(matches!(err, ResolveError::PathInvalid(_)), "{err:?}");

    let with_parent = portable.join("..").join("OBS");
    let err = resolve_obs_location(&with_parent, &fs, &version_of).unwrap_err();
    assert!(err.message().contains(".."), "{err:?}");

    // Reparse points are rejected (fake via FaultFs).
    let fs_reparse = FaultFs::new().with_reparse("\\obs");
    let err = resolve_obs_location(&portable, &fs_reparse, &version_of).unwrap_err();
    assert!(matches!(err, ResolveError::PathInvalid(_)), "{err:?}");
    assert!(err.message().contains("reparse"), "{err:?}");

    // A non-obs64 file is rejected.
    let other = tmp.join("other.exe");
    write_file(&other, b"x");
    let err = resolve_obs_location(&other, &fs, &version_of).unwrap_err();
    assert!(matches!(err, ResolveError::NotFound(_)), "{err:?}");
}

#[test]
fn version_checks_major_33_and_unreadable() {
    let tmp = TempDir::new("versions");
    let fs = RealFs;
    let root_old = tmp.join("obs32");
    let exe_old = make_obs_portable(&root_old);
    let root_no_version = tmp.join("obs-nover");
    let _exe_no_version = make_obs_portable(&root_no_version);

    let versions = HashMap::from([(key(&exe_old), "32.0.1".to_string())]);
    let version_of = |p: &Path| versions.get(&key(p)).cloned();

    let res_old = resolve_obs_location(&root_old, &fs, &version_of).unwrap();
    assert_eq!(res_old.major, 32);
    assert!(!res_old.supported);

    let err = validate_user_obs(&root_old.to_string_lossy(), &fs, &version_of).unwrap_err();
    assert!(err.contains("OBS 32.0.1"), "{err}");
    assert!(err.contains("not supported"), "{err}");

    let err = resolve_obs_location(&root_no_version, &fs, &version_of).unwrap_err();
    assert!(matches!(err, ResolveError::VersionUnreadable(_)), "{err:?}");

    assert_eq!(version_major("33.0.3"), Some(33));
    assert_eq!(version_major("34.1.2.3"), Some(34));
    assert_eq!(version_major("not-a-version"), None);

    // Boundary: 33 is supported, 32 is not.
    let root33 = tmp.join("obs33");
    let exe33 = make_obs_portable(&root33);
    let versions33 = HashMap::from([(key(&exe33), "33.0.0".to_string())]);
    let version33 = |p: &Path| versions33.get(&key(p)).cloned();
    assert!(validate_user_obs(&root33.to_string_lossy(), &fs, &version33).is_ok());
}

#[test]
fn registry_values_derive_candidates_and_filter_other_apps() {
    let other = registry_candidates_from_values(
        "Some Video App",
        "Some Publisher",
        r"C:\Program Files\Other",
        "",
        "",
    );
    assert!(other.is_empty());

    let by_name = registry_candidates_from_values(
        "OBS Studio",
        "OBS Project",
        r"C:\Program Files\obs-studio",
        r"C:\Program Files\obs-studio\bin\64bit\obs64.exe,0",
        r#""C:\Program Files\obs-studio\uninstall.exe""#,
    );
    assert!(by_name.contains(&PathBuf::from(r"C:\Program Files\obs-studio")));
    assert!(by_name.contains(&PathBuf::from(
        r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"
    )));
    assert!(by_name.contains(&PathBuf::from(r"C:\Program Files\obs-studio\uninstall.exe")));

    // Publisher alone is enough; uninstall string without quotes is parsed as a path.
    let by_publisher = registry_candidates_from_values(
        "Anything",
        "OBS Project",
        "",
        "",
        r"D:\OBS\unins000.exe /S",
    );
    assert!(by_publisher.contains(&PathBuf::from(r"D:\OBS\unins000.exe")));
    assert!(by_publisher.contains(&PathBuf::from(r"D:\OBS")));
    assert!(by_publisher.contains(&PathBuf::from(r"D:\")));
}

#[test]
fn classify_regular_vs_portable_and_target_mapping() {
    let tmp = TempDir::new("classify");
    let pf = tmp.join("ProgramFiles");
    let pd = tmp.join("ProgramData");
    let installed_root = pf.join("obs-studio");
    let installed_exe = make_obs_installed(&installed_root);
    let portable_root = tmp.join("OBS-Portable");
    let portable_exe = make_obs_portable(&portable_root);
    let custom_installed_root = tmp.join("CustomOBS");
    let custom_installed_exe = make_obs_installed(&custom_installed_root);

    let layout = LayoutEnv {
        program_data: pd.clone(),
        program_files: vec![pf.clone()],
        installed_exes: vec![custom_installed_exe.clone()],
    };
    assert_eq!(classify_obs(&installed_exe, &layout), ObsKind::Regular);
    assert_eq!(
        classify_obs(&custom_installed_exe, &layout),
        ObsKind::Regular
    );
    assert_eq!(classify_obs(&portable_exe, &layout), ObsKind::Portable);

    assert_eq!(
        plugin_target_dir(ObsKind::Regular, &installed_root, &pd),
        pd.join("obs-studio")
            .join("plugins")
            .join("obs-music-manager")
    );
    assert_eq!(
        plugin_target_dir(ObsKind::Portable, &portable_root, &pd),
        portable_root.join("plugins").join("obs-music-manager")
    );
}

#[test]
fn discover_dedupes_sources_and_prefers_running_then_registry_default_user() {
    let tmp = TempDir::new("discover");
    let tmp_portable = tmp.join("OBS-Portable");
    let portable_exe = make_obs_portable(&tmp_portable);
    let reg_root = tmp.join("CustomOBS");
    let reg_exe = make_obs_installed(&reg_root);
    let default_root = tmp.join("ProgramFiles").join("obs-studio");
    let default_exe = make_obs_installed(&default_root);
    let user_root = tmp.join("UserOBS");
    let user_exe = make_obs_portable(&user_root);

    let versions = HashMap::from([
        (key(&portable_exe), "33.0.3".to_string()),
        (key(&reg_exe), "33.1.0".to_string()),
        (key(&default_exe), "33.0.3".to_string()),
        (key(&user_exe), "33.2.0".to_string()),
    ]);
    let version_of = |p: &Path| versions.get(&key(p)).cloned();

    let input = DiscoveryInput {
        // The same running exe as the registry entry: running must win the source.
        running: vec![RunningObs {
            pid: 4242,
            exe_path: Some(reg_exe.clone()),
            command_line: Some(format!("\"{}\" --minimize-to-tray", reg_exe.display())),
        }],
        registry_candidates: vec![reg_root.clone(), reg_root.clone()],
        default_exe: Some(default_exe.clone()),
        layout: LayoutEnv {
            program_data: tmp.join("ProgramData"),
            program_files: vec![tmp.join("ProgramFiles")],
            installed_exes: Vec::new(),
        },
        user_path: Some(user_root.to_string_lossy().into_owned()),
    };
    let disc = discover(&input, &RealFs, &version_of);
    // Running/registry duplicate collapsed into one entry; default + user follow.
    assert_eq!(disc.obs.len(), 3, "{:?}", disc.obs);
    let running = disc
        .obs
        .iter()
        .find(|o| key(&o.exe_path) == key(&reg_exe))
        .unwrap();
    assert_eq!(running.source, "running");
    assert!(running.running);
    assert_eq!(running.pid, Some(4242));
    assert!(running
        .command_line
        .as_deref()
        .unwrap()
        .contains("--minimize-to-tray"));
    assert_eq!(running.kind, ObsKind::Regular);

    let default = disc
        .obs
        .iter()
        .find(|o| key(&o.exe_path) == key(&default_exe))
        .unwrap();
    assert_eq!(default.source, "default");
    assert_eq!(default.kind, ObsKind::Regular);

    let user = disc
        .obs
        .iter()
        .find(|o| key(&o.exe_path) == key(&user_exe))
        .unwrap();
    assert_eq!(user.source, "user");
    assert_eq!(user.kind, ObsKind::Portable);
    assert_eq!(disc.user.as_ref().unwrap().root, user_root);

    // User path takes priority for the active install.
    assert_eq!(disc.primary_obs().unwrap().root, user_root);

    // Without a user path, a running OBS is the active install even if registry/default exist.
    let mut input2 = input.clone();
    input2.user_path = None;
    let disc2 = discover(&input2, &RealFs, &version_of);
    assert_eq!(disc2.primary_obs().unwrap().exe_path, reg_exe);

    // Targets: regular installs share the ProgramData store; portable has its own target.
    let targets = disc2.targets();
    assert!(targets.iter().any(|(p, active)| *active
        && *p == plugin_target_dir(ObsKind::Regular, &reg_root, &disc2.layout.program_data)));
    let targets_user = disc.targets();
    assert_eq!(
        targets_user[0].0,
        plugin_target_dir(ObsKind::Portable, &user_root, &disc.layout.program_data)
    );
    assert!(targets_user[0].1);
}

#[test]
fn discover_reports_user_error_and_unsupported_installs() {
    let tmp = TempDir::new("discover-unsupported");
    let old_root = tmp.join("OBS32");
    let old_exe = make_obs_installed(&old_root);
    let versions = HashMap::from([(key(&old_exe), "32.1.0".to_string())]);
    let version_of = |p: &Path| versions.get(&key(p)).cloned();

    let input = DiscoveryInput {
        running: vec![],
        registry_candidates: vec![old_root.clone()],
        default_exe: None,
        layout: LayoutEnv {
            program_data: tmp.join("ProgramData"),
            program_files: vec![tmp.join("ProgramFiles")],
            installed_exes: Vec::new(),
        },
        user_path: Some(tmp.join("missing-obs").to_string_lossy().into_owned()),
    };
    let disc = discover(&input, &RealFs, &version_of);
    assert_eq!(disc.obs.len(), 1);
    assert!(!disc.obs[0].supported);
    assert!(disc.primary_obs().is_none());
    assert_eq!(disc.unsupported_primary().unwrap().version, "32.1.0");
    assert!(disc.user.is_none());
    let err = disc.user_error.as_ref().unwrap();
    assert!(err.contains("No obs64.exe found in"), "{err}");
}

#[test]
fn payload_validation_rejects_missing_extra_reparse_and_empty() {
    let tmp = TempDir::new("payload");
    let fs = RealFs;
    let dir = tmp.join("plugin");
    make_payload(&dir, "dll", "license", "readme");
    let sizes = payload::validate_payload_dir(&fs, &dir).unwrap();
    assert_eq!(sizes.len(), 3);
    assert_eq!(sizes[0].0, OBS_DLL);

    // Missing file names the missing payload file.
    std::fs::remove_file(dir.join("LICENSE")).unwrap();
    let err = payload::validate_payload_dir(&fs, &dir).unwrap_err();
    assert!(err.contains("LICENSE"), "{err}");
    assert!(err.contains("Missing plugin payload file"), "{err}");

    // Extra file is rejected.
    write_file(&dir.join("LICENSE"), b"license");
    write_file(&dir.join("extra.txt"), b"nope");
    let err = payload::validate_payload_dir(&fs, &dir).unwrap_err();
    assert!(err.contains("Unexpected file"), "{err}");
    std::fs::remove_file(dir.join("extra.txt")).unwrap();

    // Empty file rejected.
    write_file(&dir.join("README.txt"), b"");
    let err = payload::validate_payload_dir(&fs, &dir).unwrap_err();
    assert!(err.contains("empty"), "{err}");
    write_file(&dir.join("README.txt"), b"readme");

    // Reparse payload folder or file rejected via FaultFs.
    let fs_reparse_dir = FaultFs::new().with_reparse("plugin");
    assert!(payload::validate_payload_dir(&fs_reparse_dir, &dir).is_err());
    let fs_reparse_file = FaultFs::new().with_reparse("readme.txt");
    let err = payload::validate_payload_dir(&fs_reparse_file, &dir).unwrap_err();
    assert!(
        err.contains("reparse") || err.contains("regular file"),
        "{err}"
    );

    // Missing folder.
    let missing = tmp.join("no-such-payload");
    assert!(payload::validate_payload_dir(&fs, &missing).is_err());
}

// ---------------------------------------------------------------------------
// Apply / upgrade / rollback / uninstall
// ---------------------------------------------------------------------------

struct LegacyWorld {
    layout: LayoutEnv,
    items: Vec<LegacyItem>,
    legacy_paths: Vec<PathBuf>,
    preserved_paths: Vec<PathBuf>,
}

/// Creates legacy owned duplicates across the portable OBS root, ProgramData plugin store and
/// Program Files default root, plus sibling non-owned plugins and OBS config that must survive.
fn create_legacy_world(fx: &Fixture) -> LegacyWorld {
    let layout = LayoutEnv {
        program_data: fx.program_data.clone(),
        program_files: vec![fx.program_files.clone()],
        installed_exes: Vec::new(),
    };
    let legacy_paths = vec![
        fx.obs_root
            .join("obs-plugins")
            .join("64bit")
            .join("obs-music-manager.dll"),
        fx.obs_root
            .join("data")
            .join("obs-plugins")
            .join("obs-music-manager")
            .join("locale.txt"),
        fx.program_data
            .join("obs-studio")
            .join("plugins")
            .join("bin")
            .join("64bit")
            .join("obs-music-manager.dll"),
        fx.program_data
            .join("obs-studio")
            .join("plugins")
            .join("data")
            .join("obs-plugins")
            .join("obs-music-manager")
            .join("data.txt"),
        fx.program_files
            .join("obs-studio")
            .join("obs-plugins")
            .join("64bit")
            .join("obs-music-manager.dll"),
        fx.program_files
            .join("obs-studio")
            .join("data")
            .join("obs-plugins")
            .join("obs-music-manager")
            .join("old.txt"),
    ];
    for path in &legacy_paths {
        write_file(path, b"LEGACY-OWNED");
    }
    let preserved_paths = vec![
        fx.obs_root
            .join("obs-plugins")
            .join("64bit")
            .join("other-plugin.dll"),
        fx.obs_root
            .join("data")
            .join("obs-plugins")
            .join("other-plugin")
            .join("data.txt"),
        fx.obs_root
            .join("plugins")
            .join("other-plugin")
            .join("other.dll"),
        fx.program_data
            .join("obs-studio")
            .join("plugins")
            .join("other-plugin")
            .join("other.dll"),
        fx.program_files
            .join("obs-studio")
            .join("obs-plugins")
            .join("64bit")
            .join("other-plugin.dll"),
        fx.obs_root
            .join("config")
            .join("obs-studio")
            .join("scenes.json"),
        fx.root
            .join("AppData")
            .join("obs-studio")
            .join("global.ini"),
    ];
    for path in &preserved_paths {
        write_file(path, b"KEEP-ME");
    }
    let items = legacy_items(&layout, std::slice::from_ref(&fx.obs_root));
    LegacyWorld {
        layout,
        items,
        legacy_paths,
        preserved_paths,
    }
}

fn assert_legacy_world(fx: &Fixture, world: &LegacyWorld, legacy_present: bool) {
    for path in &world.legacy_paths {
        assert_eq!(
            path.exists(),
            legacy_present,
            "legacy path {}",
            path.display()
        );
    }
    for path in &world.preserved_paths {
        assert_eq!(
            read_file(path),
            "KEEP-ME",
            "preserved file {}",
            path.display()
        );
        let _ = &world.layout;
        let _ = fx;
    }
}

fn list_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn backup_entries(config_dir: &Path) -> Vec<PathBuf> {
    let root = config_dir.join("plugin-backup");
    match std::fs::read_dir(root) {
        Ok(iter) => iter.map(|e| e.unwrap().path()).collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn apply_fresh_install_writes_exact_files_and_cleans_legacy_owned_only() {
    let fx = Fixture::new("apply-fresh");
    let world = create_legacy_world(&fx);
    let target = fx.portable_target();
    assert!(!target.exists());

    apply::apply_install(
        &RealFs,
        &fx.payload_dir,
        &target,
        &fx.config_dir,
        &world.items,
        100,
    )
    .unwrap();

    assert_eq!(
        list_names(&target),
        vec!["LICENSE", "README.txt", "obs-music-manager.dll"]
    );
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "NEW-README");
    assert!(backup_entries(&fx.config_dir).is_empty());
    assert_legacy_world(&fx, &world, false);
    // Staging must not exist after an OBS-closed apply.
    assert!(!staging_root(&fx.config_dir).exists());
    apply::verify_installed(&RealFs, &fx.payload_dir, &target).unwrap();
    apply::verify_legacy_absent(&RealFs, &world.items).unwrap();
}

#[test]
fn apply_upgrade_replaces_old_files_and_is_idempotent() {
    let fx = Fixture::new("apply-upgrade");
    let world = create_legacy_world(&fx);
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"OLD-DLL");
    write_file(&target.join("LICENSE"), b"OLD-LICENSE");
    write_file(&target.join("README.txt"), b"OLD-README");
    // Unknown (non-owned) files inside the target folder are left alone.
    write_file(&target.join("keep.txt"), b"KEEP-IN-TARGET");

    apply::apply_install(
        &RealFs,
        &fx.payload_dir,
        &target,
        &fx.config_dir,
        &world.items,
        101,
    )
    .unwrap();
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "NEW-README");
    assert_eq!(read_file(&target.join("keep.txt")), "KEEP-IN-TARGET");
    assert!(backup_entries(&fx.config_dir).is_empty());
    assert_legacy_world(&fx, &world, false);
    assert!(!target.join("obs-music-manager.dll.tmp-101").exists());

    // Repeat (idempotent, safe retry).
    apply::apply_install(
        &RealFs,
        &fx.payload_dir,
        &target,
        &fx.config_dir,
        &world.items,
        102,
    )
    .unwrap();
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert!(backup_entries(&fx.config_dir).is_empty());
    assert_eq!(
        std::fs::read_dir(&target)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".tmp-")
            })
            .count(),
        0
    );
}

#[test]
fn apply_rollback_restores_old_files_on_move_failure() {
    let fx = Fixture::new("rollback-move");
    let world = create_legacy_world(&fx);
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"OLD-DLL");
    write_file(&target.join("LICENSE"), b"OLD-LICENSE");
    write_file(&target.join("README.txt"), b"OLD-README");

    // Fail the third temp -> final rename (README.txt.tmp-...), after the DLL and LICENSE were
    // already moved into place and all old files were backed up.
    let fs = FaultFs::new().with_rename_fail("readme.txt.tmp-");
    let err = apply::apply_install(
        &fs,
        &fx.payload_dir,
        &target,
        &fx.config_dir,
        &world.items,
        200,
    )
    .unwrap_err();
    assert!(!err.is_access_denied(), "{err:?}");
    assert!(
        err.message().contains("injected rename failure"),
        "{}",
        err.message()
    );

    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "OLD-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "OLD-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "OLD-README");
    let tmp_count = std::fs::read_dir(&target)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-")
        })
        .count();
    assert_eq!(tmp_count, 0, "temps removed: {:?}", list_names(&target));
    assert!(backup_entries(&fx.config_dir).is_empty());
    // Legend cleanup is not reached before rollback; legacy copies remain.
    assert_legacy_world(&fx, &world, true);
}

#[test]
fn apply_rollback_on_copy_failure_leaves_old_intact_or_removes_new_target() {
    let fx = Fixture::new("rollback-copy");
    let world = create_legacy_world(&fx);

    // Existing target: old files stay untouched.
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"OLD-DLL");
    write_file(&target.join("LICENSE"), b"OLD-LICENSE");
    write_file(&target.join("README.txt"), b"OLD-README");
    let fs = FaultFs::new().with_copy_fail("readme.txt.tmp-");
    let err = apply::apply_install(
        &fs,
        &fx.payload_dir,
        &target,
        &fx.config_dir,
        &world.items,
        201,
    )
    .unwrap_err();
    assert!(
        err.message().contains("injected copy failure"),
        "{}",
        err.message()
    );
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "OLD-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "OLD-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "OLD-README");
    assert_eq!(
        list_names(&target),
        vec!["LICENSE", "README.txt", "obs-music-manager.dll"]
    );

    // Fresh target: the newly created empty target directory is removed again.
    let fresh_fx = Fixture::new("rollback-copy-fresh");
    let fresh_target = fresh_fx.portable_target();
    let err = apply::apply_install(
        &fs,
        &fresh_fx.payload_dir,
        &fresh_target,
        &fresh_fx.config_dir,
        &[],
        202,
    )
    .unwrap_err();
    assert!(
        err.message().contains("injected copy failure"),
        "{}",
        err.message()
    );
    assert!(!fresh_target.exists());
}

#[test]
fn apply_rollback_failure_keeps_backup_path_in_error() {
    let fx = Fixture::new("rollback-incomplete");
    let world = create_legacy_world(&fx);
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"OLD-DLL");
    write_file(&target.join("LICENSE"), b"OLD-LICENSE");
    write_file(&target.join("README.txt"), b"OLD-README");

    let fs = FaultFs::new()
        .with_rename_fail("readme.txt.tmp-")
        .with_deny_remove("obs-music-manager.dll");
    let err = apply::apply_install(
        &fs,
        &fx.payload_dir,
        &target,
        &fx.config_dir,
        &world.items,
        203,
    )
    .unwrap_err();
    match &err {
        ApplyError::Io { message, backup } => {
            assert!(message.contains("rollback incomplete"), "{message}");
            let backup = backup.as_ref().expect("backup path kept");
            assert!(
                message.contains(&backup.to_string_lossy().to_string()),
                "{message}"
            );
            assert!(
                backup.exists(),
                "backup folder kept in {}",
                backup.display()
            );
        }
        other => panic!("unexpected error {other:?}"),
    }
}

#[test]
fn apply_uninstall_removes_only_owned_paths_and_is_idempotent() {
    let fx = Fixture::new("uninstall");
    let world = create_legacy_world(&fx);
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"NEW-DLL");
    write_file(&target.join("LICENSE"), b"NEW-LICENSE");
    write_file(&target.join("README.txt"), b"NEW-README");
    // Staging left over.
    make_payload(
        &staging_dir(&fx.config_dir),
        "STAGED",
        "STAGED-L",
        "STAGED-R",
    );

    let removed = apply::apply_uninstall(&RealFs, &target, &world.items, &fx.config_dir).unwrap();
    assert!(removed);
    assert!(!target.exists());
    assert_legacy_world(&fx, &world, false);
    assert!(!staging_root(&fx.config_dir).exists());
    // OBS config and other plugins untouched (preserved files verified above).

    // Second uninstall is a successful no-op.
    let removed_again =
        apply::apply_uninstall(&RealFs, &target, &world.items, &fx.config_dir).unwrap();
    assert!(!removed_again);
}

#[test]
fn apply_uninstall_access_denied_is_reported() {
    let fx = Fixture::new("uninstall-denied");
    let world = create_legacy_world(&fx);
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"NEW-DLL");

    let fs = FaultFs::new().with_deny_remove("obs-music-manager");
    // Fail closed: legacy removal already fails with access denied.
    let err = apply::apply_uninstall(&fs, &target, &world.items, &fx.config_dir).unwrap_err();
    assert!(err.is_access_denied(), "{err:?}");
    assert!(target.exists());
    assert_legacy_world(&fx, &world, true);

    // With no legacy items, removing the target itself is denied.
    let err = apply::apply_uninstall(&fs, &target, &[], &fx.config_dir).unwrap_err();
    assert!(err.is_access_denied(), "{err:?}");
    assert!(target.exists());
}

// ---------------------------------------------------------------------------
// Worker: guards, restart flow, staging, handshake policy, elevation
// ---------------------------------------------------------------------------

fn locks(fx: &Fixture) -> std::sync::MutexGuard<'_, MockState> {
    fx.state.lock().unwrap()
}

fn assert_success_notice(events: &[InstallEvent], needle: &str) {
    let notices = notice_events(events);
    assert!(
        notices
            .iter()
            .any(|(level, message)| *level == NoticeLevel::Success && message.contains(needle)),
        "expected Success notice containing {needle:?}, got {notices:?}"
    );
}

#[test]
fn worker_scan_context_and_set_path_never_write_plugin_files() {
    let fx = Fixture::new("w-readonly");
    let mut worker = fx.worker_user();
    let before = list_names(&fx.root);
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);

    let ev = worker.handle(InstallCommand::Scan);
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));
    let _ = worker.handle(InstallCommand::Scan);

    assert!(!fx.portable_target().exists());
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(!fx.obs_root.join("plugins").exists());
    assert_eq!(
        list_names(&fx.root),
        before,
        "read-only commands wrote files"
    );
    assert!(locks(&fx).close_calls.is_empty());
    assert!(locks(&fx).helper_calls.is_empty());
}

#[test]
fn worker_closed_obs_installs_directly() {
    let fx = Fixture::new("w-closed");
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);

    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let views = view_events(&ev);
    assert_eq!(views.first().unwrap().state, PluginInstallState::Working);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert_eq!(last.pending, None);
    assert_eq!(last.obs.len(), 1);
    assert_eq!(last.obs[0].kind, ObsKind::Portable);
    assert_eq!(last.obs[0].source, "user");
    assert_eq!(
        last.selected_obs_path.as_deref(),
        Some(fx.user_path_str().as_str())
    );

    let target = fx.portable_target();
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "NEW-README");
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");
    assert!(logs(&ev)
        .iter()
        .any(|(_, text)| text.contains("Installed OBS plugin")));
    assert!(locks(&fx).close_calls.is_empty());
    assert!(locks(&fx).launch_calls.is_empty());
    assert!(locks(&fx).helper_calls.is_empty());
}

fn logs(events: &[InstallEvent]) -> Vec<(String, String)> {
    log_events(events)
}

#[test]
fn worker_running_streaming_or_recording_defers_without_close() {
    let fx = Fixture::new("w-defer");
    fx.set_running(777, Some("\"obs64.exe\" --portable"));
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));

    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let views = view_events(&ev);
    assert_eq!(views.first().unwrap().state, PluginInstallState::Working);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::UpdateDeferred);
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("streaming or recording"));
    assert!(!fx.portable_target().exists());
    // Payload staged for later.
    let staged = staging_dir(&fx.config_dir);
    assert_eq!(read_file(&staged.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&staged.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&staged.join("README.txt")), "NEW-README");
    assert!(notice_events(&ev).iter().any(
        |(level, msg)| *level == NoticeLevel::Warning && msg.contains("streaming or recording")
    ));
    assert!(locks(&fx).close_calls.is_empty());
    assert!(locks(&fx).wait_calls.is_empty());
    assert!(locks(&fx).launch_calls.is_empty());
    assert!(locks(&fx).helper_calls.is_empty());

    // Recording also defers.
    let ev = worker.handle(InstallCommand::Context(fx.ctx(true, false, true)));
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::UpdateDeferred);
    assert!(locks(&fx).close_calls.is_empty());

    // Pending change never auto-closes OBS when the context becomes idle+connected.
    let ev = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::RestartRequired);
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    assert!(
        locks(&fx).close_calls.is_empty(),
        "no automatic restart without an explicit click"
    );
    assert!(!fx.portable_target().exists());
}

#[test]
fn worker_connected_idle_click_restarts_gracefully_applies_and_relaunches() {
    let fx = Fixture::new("w-restart");
    let cmd = format!("\"{}\" --portable --minimize-to-tray", fx.obs_exe.display());
    fx.set_running(888, Some(&cmd));
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));

    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let views = view_events(&ev);
    assert_eq!(views.first().unwrap().state, PluginInstallState::Working);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);

    let target = fx.portable_target();
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "NEW-README");
    assert_success_notice(&ev, "and restarted OBS");

    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![888]);
    assert_eq!(state.wait_calls, vec![(888, 15_000)]);
    assert_eq!(state.launch_calls, vec![(fx.obs_exe.clone(), Some(cmd))]);
    assert!(state.helper_calls.is_empty());
    drop(state);
    assert!(!staging_root(&fx.config_dir).exists());
}

#[test]
fn worker_running_not_connected_stages_restart_required_and_restart_obs_flow() {
    let fx = Fixture::new("w-not-connected");
    let cmd = format!("\"{}\" --portable", fx.obs_exe.display());
    fx.set_running(555, Some(&cmd));
    let mut worker = fx.worker_user();
    let _ = worker.startup();

    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::RestartRequired);
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("not connected"));
    assert!(!fx.portable_target().exists());
    assert!(staging_dir(&fx.config_dir)
        .join("obs-music-manager.dll")
        .exists());
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "not connected");
    assert!(locks(&fx).close_calls.is_empty());

    // RestartObs refused while not connected: no close.
    let ev = worker.handle(InstallCommand::RestartObs);
    assert_eq!(last_view(&ev).state, PluginInstallState::RestartRequired);
    assert!(locks(&fx).close_calls.is_empty());
    assert!(notice_events(&ev)
        .iter()
        .any(|(level, msg)| *level == NoticeLevel::Warning && msg.contains("not connected")));

    // RestartObs refused while streaming or recording: UpdateDeferred, no close.
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::RestartObs);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert!(locks(&fx).close_calls.is_empty());
    assert!(!fx.portable_target().exists());

    // Connected + idle: explicit RestartObs closes, applies the staged payload and relaunches.
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));
    let ev = worker.handle(InstallCommand::RestartObs);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![555]);
    assert_eq!(state.launch_calls.len(), 1);
    assert_eq!(state.launch_calls[0].0, fx.obs_exe);
    assert_eq!(state.launch_calls[0].1.as_deref(), Some(cmd.as_str()));
    drop(state);
    assert_success_notice(&ev, "and restarted OBS");

    // No pending action: RestartObs is a harmless informational no-op.
    let ev = worker.handle(InstallCommand::RestartObs);
    assert!(notice_events(&ev)
        .iter()
        .any(|(level, msg)| *level == NoticeLevel::Info && msg.contains("No plugin change")));
    assert_eq!(locks(&fx).close_calls, vec![555]);
}

fn assert_success_notice_exists(events: &[InstallEvent], level: NoticeLevel, needle: &str) {
    let notices = notice_events(events);
    assert!(
        notices
            .iter()
            .any(|(l, message)| *l == level && message.contains(needle)),
        "expected {level:?} notice containing {needle:?}, got {notices:?}"
    );
}

#[test]
fn worker_close_timeout_aborts_without_killing_and_keeps_pending() {
    let fx = Fixture::new("w-timeout");
    fx.set_running(999, Some("\"obs64.exe\""));
    {
        let mut state = locks(&fx);
        state.wait_exit = false;
        state.auto_exit_on_close = false;
        state.close_ok = false;
    }
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));

    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::RestartRequired);
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("did not close"));
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    assert!(!fx.portable_target().exists());
    assert!(staging_dir(&fx.config_dir)
        .join("obs-music-manager.dll")
        .exists());
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "OBS did not close");
    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![999]);
    assert_eq!(state.wait_calls, vec![(999, 15_000)]);
    assert!(state.launch_calls.is_empty());
    drop(state);
    // OBS is still running in the mock; a second RestartObs still refuses while idle? OBS is
    // still connected+idle, so an explicit retry may close it (we only check the first abort).
}

#[test]
fn worker_pending_applies_when_obs_exits_on_its_own() {
    let fx = Fixture::new("w-exit-apply");
    fx.set_running(4321, Some("\"obs64.exe\" --portable"));
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Install));

    // Still running: tick does nothing and does NOT run full discovery (cheap process check only).
    let disc_before = locks(&fx).discovery_calls;
    let cheap_before = locks(&fx).cheap_running_checks;
    assert!(worker.on_tick().is_empty());
    assert_eq!(
        locks(&fx).discovery_calls,
        disc_before,
        "pending poll must not run full discovery while OBS is still running"
    );
    assert!(locks(&fx).cheap_running_checks > cheap_before);

    // OBS exits on its own: running state changed, so full discovery refreshes once.
    locks(&fx).env.running.clear();
    let ev = worker.on_tick();
    assert!(
        locks(&fx).discovery_calls > disc_before,
        "full discovery runs when the running state changed"
    );
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    let target = fx.portable_target();
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(
        locks(&fx).launch_calls.is_empty(),
        "do not relaunch OBS the user closed"
    );
    assert_success_notice(&ev, "Installed OBS plugin");
}

#[test]
fn startup_applies_staged_payload_when_obs_closed_and_defers_when_running() {
    let fx = Fixture::new("w-startup-stage");
    make_payload(
        &staging_dir(&fx.config_dir),
        "STAGED-DLL",
        "STAGED-L",
        "STAGED-R",
    );
    write_marker(&fx, "install");
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    let target = fx.portable_target();
    assert_eq!(
        read_file(&target.join("obs-music-manager.dll")),
        "STAGED-DLL"
    );
    assert_eq!(read_file(&target.join("LICENSE")), "STAGED-L");
    assert_eq!(read_file(&target.join("README.txt")), "STAGED-R");
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(!marker_exists(&fx));
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");
    assert!(log_events(&ev)
        .iter()
        .any(|(_, text)| text.contains("previous session")));

    // With OBS running the staged payload is kept and reported as a pending restart.
    let fx2 = Fixture::new("w-startup-stage-running");
    make_payload(
        &staging_dir(&fx2.config_dir),
        "STAGED-DLL",
        "STAGED-L",
        "STAGED-R",
    );
    write_marker(&fx2, "upgrade");
    fx2.set_running(321, Some("\"obs64.exe\""));
    let mut worker2 = fx2.worker_user();
    let ev = worker2.startup();
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::RestartRequired);
    assert_eq!(last.pending, Some(PendingPluginAction::Upgrade));
    assert!(!fx2.portable_target().exists());
    assert!(staging_dir(&fx2.config_dir)
        .join("obs-music-manager.dll")
        .exists());
    assert!(marker_exists(&fx2));
    assert!(locks(&fx2).close_calls.is_empty());

    // Invalid/corrupt staging leftovers WITHOUT a marker are not auto-applied and left alone.
    let fx3 = Fixture::new("w-startup-bad-stage");
    write_file(
        &staging_dir(&fx3.config_dir).join("obs-music-manager.dll"),
        b"x",
    );
    let mut worker3 = fx3.worker_user();
    let ev = worker3.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert!(
        staging_root(&fx3.config_dir).exists(),
        "leftover staging ignored"
    );
    assert!(!fx3.portable_target().exists());

    // Marker with an invalid staged payload: incomplete pending change is discarded.
    let fx4 = Fixture::new("w-startup-marker-bad-stage");
    write_file(
        &staging_dir(&fx4.config_dir).join("obs-music-manager.dll"),
        b"x",
    );
    write_marker(&fx4, "install");
    let mut worker4 = fx4.worker_user();
    let ev = worker4.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert!(!staging_root(&fx4.config_dir).exists());
    assert!(!marker_exists(&fx4));
    assert!(log_events(&ev)
        .iter()
        .any(|(_, text)| text.contains("discarded")));
}

#[test]
fn worker_unsupported_obs_and_missing_payload_report_errors_without_writes() {
    // Unsupported OBS (< 33).
    let fx = Fixture::new("w-unsupported");
    let old_root = fx.root.join("OBS32");
    let old_exe = make_obs_installed(&old_root);
    {
        let mut state = locks(&fx);
        state.versions.insert(key(&old_exe), "32.0.1".to_string());
        state.env.registry_candidates = vec![old_root.clone()];
    }
    let mut worker = fx.worker(None);
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::UnsupportedObs);
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::UnsupportedObs);
    assert!(last.detail.as_deref().unwrap_or("").contains("32.0.1"));
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "not supported");
    assert!(!fx.regular_target().exists());
    assert!(!fx.root.join("OBS32").join("plugins").exists());
    assert!(locks(&fx).helper_calls.is_empty());

    // Missing payload file -> Error naming the file, zero writes.
    let fx2 = Fixture::new("w-missing-payload");
    std::fs::remove_file(fx2.payload_dir.join("LICENSE")).unwrap();
    let mut worker2 = fx2.worker_user();
    let _ = worker2.startup();
    let ev = worker2.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Error);
    let detail = last.detail.clone().unwrap_or_default();
    assert!(detail.contains("LICENSE"), "{detail}");
    assert!(detail.contains("payload"), "{detail}");
    assert_success_notice_exists(&ev, NoticeLevel::Error, "LICENSE");
    assert!(!fx2.portable_target().exists());
    assert!(!fx2.obs_root.join("plugins").exists());
    assert!(
        !fx2.config_dir.exists(),
        "nothing staged/written on a bad payload"
    );
}

#[test]
fn worker_handshake_policy_matrix() {
    // Current: no-op, no writes.
    let fx = Fixture::new("w-current");
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx_link(
        PluginLinkState::Connected,
        Some("0.1.0"),
        Some(1),
    )));
    assert_eq!(worker.test_view().state, PluginInstallState::Current);
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::Current);
    assert_success_notice_exists(&ev, NoticeLevel::Info, "already installed and up to date");
    assert!(!fx.portable_target().exists());
    assert!(!staging_root(&fx.config_dir).exists());

    // Newer compatible: kept, no downgrade.
    let fx = Fixture::new("w-newer");
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx_link(
        PluginLinkState::Connected,
        Some("0.2.0"),
        Some(1),
    )));
    assert_eq!(
        worker.test_view().state,
        PluginInstallState::NewerCompatible
    );
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::NewerCompatible);
    assert_success_notice_exists(&ev, NoticeLevel::Info, "newer than bundled");
    assert!(!fx.portable_target().exists());

    // Incompatible protocol: refused, never deleted.
    let fx = Fixture::new("w-incompatible");
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    write_file(
        &fx.portable_target().join("obs-music-manager.dll"),
        b"FUTURE",
    );
    let _ = worker.handle(InstallCommand::Context(fx.ctx_link(
        PluginLinkState::Incompatible,
        Some("2.0.0"),
        Some(2),
    )));
    assert_eq!(worker.test_view().state, PluginInstallState::Incompatible);
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::Incompatible);
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "incompatible");
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "FUTURE"
    );

    // Outdated (OBS closed): click performs the upgrade/overwrite.
    let fx = Fixture::new("w-outdated");
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx_link(
        PluginLinkState::Connected,
        Some("0.0.9"),
        Some(1),
    )));
    assert_eq!(worker.test_view().state, PluginInstallState::Outdated);
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_success_notice(&ev, "Upgraded OBS plugin to 0.1.0");
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    // Last spoken handshake is still the old one until OBS reconnects and reports the new one.
    assert_eq!(last_view(&ev).state, PluginInstallState::Outdated);
}

#[test]
fn worker_outdated_while_streaming_defers_upgrade() {
    let fx = Fixture::new("w-outdated-stream");
    fx.set_running(111, Some("\"obs64.exe\""));
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let mut ctx = fx.ctx_link(PluginLinkState::Connected, Some("0.0.9"), Some(1));
    ctx.obs_streaming = true;
    let _ = worker.handle(InstallCommand::Context(ctx));
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::UpdateDeferred);
    assert_eq!(last.pending, Some(PendingPluginAction::Upgrade));
    assert!(!fx.portable_target().exists());
    assert!(locks(&fx).close_calls.is_empty());
}

#[test]
fn worker_needs_elevation_helper_paths() {
    // Regular install under Program Files -> ProgramData target; direct create denied.
    let fx = Fixture::new("w-elevate");
    let reg_root = fx.program_files.join("obs-studio");
    let reg_exe = make_obs_installed(&reg_root);
    locks(&fx)
        .versions
        .insert(key(&reg_exe), "33.0.3".to_string());
    locks(&fx).env.default_exe = Some(reg_exe.clone());
    let target = fx.regular_target();
    let fs = Arc::new(FaultFs::new().with_deny_create(&key(&target)));

    // Helper succeeds and writes the payload (simulating the elevated process).
    let payload_dir = fx.payload_dir.clone();
    let target_for_action = target.clone();
    locks(&fx).helper_action = Some(Arc::new(move || {
        std::fs::create_dir_all(&target_for_action).unwrap();
        std::fs::write(target_for_action.join("obs-music-manager.dll"), b"NEW-DLL").unwrap();
        std::fs::write(target_for_action.join("LICENSE"), b"NEW-LICENSE").unwrap();
        std::fs::write(target_for_action.join("README.txt"), b"NEW-README").unwrap();
        let _ = &payload_dir;
    }));
    let mut worker = fx.worker_with_fs(fs.clone(), None);
    let ev = worker.startup();
    assert_eq!(last_view(&ev).obs[0].kind, ObsKind::Regular);
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "NEW-README");
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");
    {
        let state = locks(&fx);
        assert_eq!(state.helper_calls.len(), 1);
        assert_eq!(state.helper_calls[0].0, "install");
        assert_eq!(state.helper_calls[0].1, reg_root);
        assert_eq!(state.helper_calls[0].2, fx.payload_dir);
        assert_eq!(state.helper_calls[0].3, fx.config_dir);
    }

    // UAC cancelled -> NeedsElevation, no partial state.
    let fx2 = Fixture::new("w-elevate-cancel");
    let reg_root2 = fx2.program_files.join("obs-studio");
    let reg_exe2 = make_obs_installed(&reg_root2);
    locks(&fx2)
        .versions
        .insert(key(&reg_exe2), "33.0.3".to_string());
    locks(&fx2).env.default_exe = Some(reg_exe2);
    locks(&fx2).helper_result = Err(ElevateError::Cancelled);
    let target2 = fx2.regular_target();
    let fs2 = Arc::new(FaultFs::new().with_deny_create(&key(&target2)));
    let mut worker2 = fx2.worker_with_fs(fs2, None);
    let _ = worker2.startup();
    let ev = worker2.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NeedsElevation);
    assert_eq!(last.pending, None);
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("UAC prompt was cancelled"));
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "Administrator permission");
    assert!(!target2.exists());
    assert_eq!(locks(&fx2).helper_calls.len(), 1);

    // Helper returns 0 but did not write the files: verification fails -> Error.
    let fx3 = Fixture::new("w-elevate-lie");
    let reg_root3 = fx3.program_files.join("obs-studio");
    let reg_exe3 = make_obs_installed(&reg_root3);
    locks(&fx3)
        .versions
        .insert(key(&reg_exe3), "33.0.3".to_string());
    locks(&fx3).env.default_exe = Some(reg_exe3);
    let target3 = fx3.regular_target();
    let fs3 = Arc::new(FaultFs::new().with_deny_create(&key(&target3)));
    let mut worker3 = fx3.worker_with_fs(fs3, None);
    let _ = worker3.startup();
    let ev = worker3.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Error);
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("could not be verified"));
    assert_success_notice_exists(&ev, NoticeLevel::Error, "could not be verified");
    assert!(!target3.exists());
    assert_eq!(locks(&fx3).helper_calls.len(), 1);

    // Helper exit code 3 (IO) -> Error mentioning the helper log, never NeedsElevation.
    let fx4 = Fixture::new("w-elevate-nonzero");
    let reg_root4 = fx4.program_files.join("obs-studio");
    let reg_exe4 = make_obs_installed(&reg_root4);
    locks(&fx4)
        .versions
        .insert(key(&reg_exe4), "33.0.3".to_string());
    locks(&fx4).env.default_exe = Some(reg_exe4);
    locks(&fx4).helper_result = Ok(ElevateResult { code: 3 });
    let target4 = fx4.regular_target();
    let fs4 = Arc::new(FaultFs::new().with_deny_create(&key(&target4)));
    let mut worker4 = fx4.worker_with_fs(fs4, None);
    let _ = worker4.startup();
    let ev = worker4.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Error);
    assert_eq!(last.pending, None);
    let detail4 = last.detail.clone().unwrap_or_default();
    assert!(detail4.contains("could not modify"), "{detail4}");
    assert!(detail4.contains("exit code 3"), "{detail4}");
    assert!(detail4.contains("plugin-helper.log"), "{detail4}");
    assert_success_notice_exists(&ev, NoticeLevel::Error, "exit code 3");
    assert!(!target4.exists());

    // Helper exit code 2 (validation) -> Error mentioning rejected arguments + helper log.
    let fx5 = Fixture::new("w-elevate-rejected");
    let reg_root5 = fx5.program_files.join("obs-studio");
    let reg_exe5 = make_obs_installed(&reg_root5);
    locks(&fx5)
        .versions
        .insert(key(&reg_exe5), "33.0.3".to_string());
    locks(&fx5).env.default_exe = Some(reg_exe5);
    locks(&fx5).helper_result = Ok(ElevateResult { code: 2 });
    let target5 = fx5.regular_target();
    let fs5 = Arc::new(FaultFs::new().with_deny_create(&key(&target5)));
    let mut worker5 = fx5.worker_with_fs(fs5, None);
    let _ = worker5.startup();
    let ev = worker5.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Error);
    assert_eq!(last.pending, None);
    let detail5 = last.detail.clone().unwrap_or_default();
    assert!(
        detail5.contains("rejected the plugin install arguments"),
        "{detail5}"
    );
    assert!(detail5.contains("exit code 2"), "{detail5}");
    assert!(detail5.contains("plugin-helper.log"), "{detail5}");
    assert_success_notice_exists(&ev, NoticeLevel::Error, "exit code 2");
    assert!(!target5.exists());
}

#[test]
fn worker_restart_flow_helper_launch_failure_relaunches_obs_and_reports_error() {
    let fx = Fixture::new("w-restart-elevate");
    let cmd = format!("\"{}\" --portable", fx.obs_exe.display());
    fx.set_running(808, Some(&cmd));
    locks(&fx).launch_result = Ok(());
    locks(&fx).helper_result = Err(ElevateError::Failed("helper failed".into()));
    let target = fx.portable_target();
    let fs = Arc::new(FaultFs::new().with_deny_create(&key(&target)));
    let mut worker = fx.worker_with_fs(fs, Some(fx.user_path_str()));
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));

    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    // Helper launch failure (not UAC cancel) is a plain Error with a clear detail.
    assert_eq!(last.state, PluginInstallState::Error);
    assert_eq!(last.pending, None);
    let detail = last.detail.clone().unwrap_or_default();
    assert!(
        detail.contains("Could not start the elevated plugin helper"),
        "{detail}"
    );
    assert!(detail.contains("helper failed"), "{detail}");
    assert!(
        !detail.contains("Administrator permission is required"),
        "{detail}"
    );
    assert!(!target.exists());
    // Staged payload used for the helper call (helper payload arg is the staging folder).
    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![808]);
    assert_eq!(state.launch_calls.len(), 1);
    assert_eq!(state.launch_calls[0].0, fx.obs_exe);
    assert_eq!(state.launch_calls[0].1.as_deref(), Some(cmd.as_str()));
    assert_eq!(state.helper_calls.len(), 1);
    assert_eq!(state.helper_calls[0].0, "install");
    assert_eq!(state.helper_calls[0].2, staging_dir(&fx.config_dir));
    drop(state);
    assert!(
        !staging_root(&fx.config_dir).exists(),
        "staging cleared after helper failure"
    );
    assert!(!marker_exists(&fx));
    assert_success_notice_exists(
        &ev,
        NoticeLevel::Error,
        "Could not start the elevated plugin helper",
    );
    assert_success_notice_exists(&ev, NoticeLevel::Error, "helper failed");
}

#[test]
fn worker_restart_flow_uac_cancel_reports_needs_elevation() {
    let fx = Fixture::new("w-restart-uac-cancel");
    let cmd = format!("\"{}\" --portable", fx.obs_exe.display());
    fx.set_running(809, Some(&cmd));
    locks(&fx).helper_result = Err(ElevateError::Cancelled);
    let target = fx.portable_target();
    let fs = Arc::new(FaultFs::new().with_deny_create(&key(&target)));
    let mut worker = fx.worker_with_fs(fs, Some(fx.user_path_str()));
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));

    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NeedsElevation);
    assert_eq!(last.pending, None);
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("UAC prompt was cancelled"));
    assert_eq!(locks(&fx).launch_calls.len(), 1);
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "UAC prompt was cancelled");
}

#[test]
fn worker_set_obs_path_validation_keeps_previous_and_emits_events() {
    let fx = Fixture::new("w-set-path");
    let mut worker = fx.worker(None);
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);

    // Valid portable folder.
    let ev = worker.handle(InstallCommand::SetObsPath(Some(format!(
        "  {}  ",
        fx.user_path_str()
    ))));
    let accepted: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            InstallEvent::PathAccepted(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(accepted, vec![Some(fx.user_path_str())]);
    let last = last_view(&ev);
    assert_eq!(
        last.selected_obs_path.as_deref(),
        Some(fx.user_path_str().as_str())
    );
    assert_eq!(last.obs.len(), 1);
    assert_eq!(last.obs[0].source, "user");
    assert!(
        !fx.obs_root.join("plugins").exists(),
        "SetObsPath never writes plugin files"
    );
    assert!(!fx.portable_target().exists());

    // Invalid path: rejected raw path shown with Error + prefixed detail; previous validated
    // path is kept internally and the override persists across Context/Scan until changed.
    let invalid = fx.root.join("not-obs");
    let invalid_str = invalid.to_string_lossy().into_owned();
    let ev = worker.handle(InstallCommand::SetObsPath(Some(invalid_str.clone())));
    let rejected = user_error_events(&ev);
    assert_eq!(rejected.len(), 1);
    assert!(
        rejected[0].0.contains("No obs64.exe found in"),
        "{}",
        rejected[0].0
    );
    assert_eq!(rejected[0].1.state, PluginInstallState::Error);
    assert_eq!(
        rejected[0].1.detail.as_deref(),
        Some(format!("Invalid OBS folder: {invalid_str} — {}", rejected[0].0).as_str())
    );
    assert_eq!(
        rejected[0].1.selected_obs_path.as_deref(),
        Some(invalid_str.as_str())
    );
    assert_eq!(
        worker.test_view().selected_obs_path.as_deref(),
        Some(invalid_str.as_str())
    );
    assert_eq!(worker.test_view().state, PluginInstallState::Error);

    // Context and Scan pushes keep the invalid-path Error view until changed/cleared.
    let ev = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));
    assert_eq!(last_view(&ev).state, PluginInstallState::Error);
    assert_eq!(
        last_view(&ev).selected_obs_path.as_deref(),
        Some(invalid_str.as_str())
    );
    assert!(last_view(&ev)
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with(&format!("Invalid OBS folder: {invalid_str} — ")));
    let ev = worker.handle(InstallCommand::Scan);
    assert_eq!(last_view(&ev).state, PluginInstallState::Error);
    assert_eq!(
        last_view(&ev).selected_obs_path.as_deref(),
        Some(invalid_str.as_str())
    );

    // Unsupported OBS version for a chosen path is rejected the same way (raw path shown).
    let old_root = fx.root.join("OldOBS");
    let old_exe = make_obs_portable(&old_root);
    let old_root_str = old_root.to_string_lossy().into_owned();
    locks(&fx)
        .versions
        .insert(key(&old_exe), "32.0.0".to_string());
    let ev = worker.handle(InstallCommand::SetObsPath(Some(old_root_str.clone())));
    let rejected = user_error_events(&ev);
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].0.contains("not supported"), "{}", rejected[0].0);
    assert_eq!(
        rejected[0].1.selected_obs_path.as_deref(),
        Some(old_root_str.as_str())
    );
    assert!(rejected[0]
        .1
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with(&format!("Invalid OBS folder: {old_root_str} — ")));
    assert_eq!(
        worker.test_view().selected_obs_path.as_deref(),
        Some(old_root_str.as_str())
    );

    // A valid pick clears the override and returns to the normal status view.
    let ev = worker.handle(InstallCommand::SetObsPath(Some(fx.user_path_str())));
    assert!(ev
        .iter()
        .any(|e| matches!(e, InstallEvent::PathAccepted(Some(p)) if p == &fx.user_path_str())));
    let last = last_view(&ev);
    assert_eq!(
        last.selected_obs_path.as_deref(),
        Some(fx.user_path_str().as_str())
    );
    assert_eq!(last.state, PluginInstallState::Missing);
    assert!(!last
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with("Invalid OBS folder:"));

    // Clear with None and with blank text.
    let ev = worker.handle(InstallCommand::SetObsPath(None));
    assert!(ev
        .iter()
        .any(|e| matches!(e, InstallEvent::PathAccepted(None))));
    assert_eq!(last_view(&ev).selected_obs_path, None);
    assert_eq!(last_view(&ev).obs.len(), 0);
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);

    let ev = worker.handle(InstallCommand::SetObsPath(Some("   ".into())));
    assert!(ev
        .iter()
        .any(|e| matches!(e, InstallEvent::PathAccepted(None))));
}

#[test]
fn worker_uninstall_guards_and_paths() {
    // Install while OBS closed first.
    let fx = Fixture::new("w-uninstall");
    let target = fx.portable_target();
    write_file(
        &fx.obs_root
            .join("config")
            .join("obs-studio")
            .join("scenes.json"),
        b"SCENES",
    );
    write_file(
        &fx.obs_root
            .join("plugins")
            .join("other-plugin")
            .join("x.dll"),
        b"OTHER",
    );
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::InstallOrUpdate);
    assert!(target.join("obs-music-manager.dll").exists());

    // Streaming: uninstall deferred, no close.
    fx.set_running(700, Some("\"obs64.exe\" --portable"));
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::Uninstall);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::UpdateDeferred);
    assert_eq!(last.pending, Some(PendingPluginAction::Uninstall));
    assert!(target.exists());
    assert!(locks(&fx).close_calls.is_empty());

    // RestartObs while streaming refuses.
    let ev = worker.handle(InstallCommand::RestartObs);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert!(locks(&fx).close_calls.is_empty());

    // Connected + idle: explicit RestartObs removes the plugin and relaunches OBS.
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));
    let ev = worker.handle(InstallCommand::RestartObs);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::Missing);
    assert!(!target.exists());
    assert_success_notice(&ev, "Removed the OBS plugin");
    assert_eq!(
        read_file(
            &fx.obs_root
                .join("config")
                .join("obs-studio")
                .join("scenes.json")
        ),
        "SCENES"
    );
    assert_eq!(
        read_file(
            &fx.obs_root
                .join("plugins")
                .join("other-plugin")
                .join("x.dll")
        ),
        "OTHER"
    );
    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![700]);
    assert_eq!(state.launch_calls.len(), 1);
    drop(state);

    // Absent: explicit uninstall while OBS closed is an idempotent Info success.
    let ev = worker.handle(InstallCommand::Uninstall);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Missing);
    assert_eq!(last.pending, None);
    assert_success_notice_exists(&ev, NoticeLevel::Info, "nothing to remove");

    // Not connected while running: deferred, then OBS exits on its own and RestartObs applies.
    let _ = worker.handle(InstallCommand::InstallOrUpdate);
    assert!(target.exists());
    fx.set_running(701, Some("\"obs64.exe\""));
    let _ = worker.handle(InstallCommand::Context(fx.ctx(false, false, false)));
    let ev = worker.handle(InstallCommand::Uninstall);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::RestartRequired);
    assert_eq!(last.pending, Some(PendingPluginAction::Uninstall));
    assert!(target.exists());
    assert!(
        locks(&fx).close_calls.len() == 1,
        "no new close while not connected"
    );
    locks(&fx).env.running.clear();
    let ev = worker.handle(InstallCommand::RestartObs);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert!(!target.exists());
    assert_success_notice(&ev, "Removed the OBS plugin");
    assert_eq!(locks(&fx).close_calls.len(), 1);
}

#[test]
fn worker_uninstall_elevation_cancel_keeps_files() {
    let fx = Fixture::new("w-uninstall-elevate");
    let reg_root = fx.program_files.join("obs-studio");
    let reg_exe = make_obs_installed(&reg_root);
    locks(&fx)
        .versions
        .insert(key(&reg_exe), "33.0.3".to_string());
    locks(&fx).env.default_exe = Some(reg_exe);
    locks(&fx).helper_result = Err(ElevateError::Cancelled);
    let target = fx.regular_target();
    write_file(&target.join("obs-music-manager.dll"), b"NEW-DLL");
    write_file(&target.join("LICENSE"), b"NEW-LICENSE");
    write_file(&target.join("README.txt"), b"NEW-README");
    let fs = Arc::new(FaultFs::new().with_deny_remove(&key(&target)));
    let mut worker = fx.worker_with_fs(fs, None);
    let _ = worker.startup();

    let ev = worker.handle(InstallCommand::Uninstall);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NeedsElevation);
    assert_eq!(last.pending, None);
    assert!(target.join("obs-music-manager.dll").exists());
    assert_eq!(locks(&fx).helper_calls.len(), 1);
    assert_eq!(locks(&fx).helper_calls[0].0, "uninstall");
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "UAC prompt was cancelled");
}

#[test]
fn coalesce_commands_keeps_last_context_and_preserves_order() {
    let fx = Fixture::new("coalesce");
    let a = InstallContext {
        obs_streaming: true,
        ..Default::default()
    };
    let b = InstallContext {
        obs_connected: true,
        ..Default::default()
    };
    let c = InstallContext {
        obs_recording: true,
        ..Default::default()
    };
    let d = InstallContext {
        obs_connected: true,
        obs_streaming: true,
        ..Default::default()
    };
    let cmds = coalesce_commands(vec![
        InstallCommand::Context(a),
        InstallCommand::Context(b),
        InstallCommand::Scan,
        InstallCommand::Context(c),
        InstallCommand::Context(d),
    ]);
    assert_eq!(cmds.len(), 3);
    match &cmds[0] {
        InstallCommand::Context(ctx) => assert!(ctx.obs_connected && !ctx.obs_streaming),
        other => panic!("expected Context, got {other:?}"),
    }
    assert!(matches!(cmds[1], InstallCommand::Scan));
    match &cmds[2] {
        InstallCommand::Context(ctx) => {
            assert!(ctx.obs_connected && ctx.obs_streaming && !ctx.obs_recording)
        }
        other => panic!("expected Context, got {other:?}"),
    }
    let _ = fx;
}

// ---------------------------------------------------------------------------
// Pure view classification matrix
// ---------------------------------------------------------------------------

fn view_obs(
    kind: ObsKind,
    root: &Path,
    exe: &Path,
    supported: bool,
    running: bool,
) -> discover::ResolvedObs {
    discover::ResolvedObs {
        root: root.to_path_buf(),
        exe_path: exe.to_path_buf(),
        version: if supported { "33.0.3" } else { "32.0.1" }.to_string(),
        supported,
        kind,
        source: "running",
        running,
        pid: if running { Some(42) } else { None },
        command_line: None,
    }
}

fn view_discovery(
    fx: &Fixture,
    obs: Vec<discover::ResolvedObs>,
    running: Vec<RunningObs>,
) -> discover::Discovery {
    discover::Discovery {
        obs,
        user: None,
        user_error: None,
        layout: LayoutEnv {
            program_data: fx.program_data.clone(),
            program_files: vec![fx.program_files.clone()],
            installed_exes: Vec::new(),
        },
        running,
    }
}

fn link_view(
    state: PluginLinkState,
    version: Option<&str>,
    protocol: Option<u16>,
) -> PluginLinkView {
    PluginLinkView {
        state,
        plugin_version: version.map(str::to_string),
        protocol,
        obs_version: None,
        detail: None,
        stats: if state == PluginLinkState::Connected {
            Some(PluginStats::default())
        } else {
            None
        },
    }
}

#[test]
fn view_state_classification_matrix() {
    let fx = Fixture::new("view-matrix");
    let obs = view_obs(ObsKind::Portable, &fx.obs_root, &fx.obs_exe, true, true);
    let running = vec![RunningObs {
        pid: 42,
        exe_path: Some(fx.obs_exe.clone()),
        command_line: None,
    }];
    let disc = view_discovery(&fx, vec![obs.clone()], running.clone());
    let default_ctx = InstallContext::default();

    let make = |discovery: &discover::Discovery,
                ctx: &InstallContext,
                pending: Option<PendingPluginAction>,
                override_state: Option<(PluginInstallState, Option<String>)>,
                present: bool,
                scanned: bool| {
        let target_present = move |_p: &Path| present;
        build_view(ViewInputs {
            scanned,
            discovery,
            context: ctx,
            pending,
            override_state,
            target_present: &target_present,
            invalid_path: None,
        })
    };

    // Before first scan -> Idle.
    let v = make(&disc, &default_ctx, None, None, false, false);
    assert_eq!(v.state, PluginInstallState::Idle);
    assert_eq!(v.bundled_plugin_version, "0.1.0");

    // No OBS at all -> Missing; the regular ProgramData plugin store is still a managed target.
    let empty = view_discovery(&fx, vec![], vec![]);
    let v = make(&empty, &default_ctx, None, None, false, true);
    assert_eq!(v.state, PluginInstallState::Missing);
    assert_eq!(v.targets.len(), 1);
    assert_eq!(v.targets[0].path, fx.regular_target());
    assert!(!v.targets[0].present);
    assert_eq!(v.targets[0].spoken_version, None);
    // Same regular target is reported present when its plugin DLL exists (UI can enable
    // Uninstall/cleanup even with no discovered OBS install).
    let v = make(&empty, &default_ctx, None, None, true, true);
    assert_eq!(v.targets.len(), 1);
    assert_eq!(v.targets[0].path, fx.regular_target());
    assert!(v.targets[0].present);

    // Unsupported OBS -> UnsupportedObs.
    let old_root = fx.root.join("OBS32");
    let old_exe = old_root.join("bin").join("64bit").join("obs64.exe");
    let old_disc = view_discovery(
        &fx,
        vec![view_obs(
            ObsKind::Regular,
            &old_root,
            &old_exe,
            false,
            false,
        )],
        vec![],
    );
    let v = make(&old_disc, &default_ctx, None, None, false, true);
    assert_eq!(v.state, PluginInstallState::UnsupportedObs);
    assert!(v.detail.as_deref().unwrap_or("").contains("32.0.1"));

    // Target absent, no handshake -> Missing; target present -> NoHandshake.
    let v = make(&disc, &default_ctx, None, None, false, true);
    assert_eq!(v.state, PluginInstallState::Missing);
    assert!(v
        .detail
        .as_deref()
        .unwrap_or("")
        .contains(&fx.obs_root.display().to_string()));
    let v = make(&disc, &default_ctx, None, None, true, true);
    assert_eq!(v.state, PluginInstallState::NoHandshake);
    assert_eq!(
        v.detail.as_deref(),
        Some("Plugin files are installed — click Set up OBS source to add it (or restart OBS to load the plugin).")
    );
    // Targets: active portable target first, then the always-managed regular ProgramData
    // store; spoken version only on the active target when connected.
    assert_eq!(v.targets.len(), 2);
    assert_eq!(v.targets[0].path, fx.portable_target());
    assert!(v.targets[0].present);
    assert_eq!(v.targets[0].spoken_version, None);
    assert_eq!(v.targets[1].path, fx.regular_target());
    assert!(v.targets[1].present);
    assert_eq!(v.targets[1].spoken_version, None);

    // Connected handshake matrix.
    let connected = |version: &str, protocol: u16| InstallContext {
        link: link_view(PluginLinkState::Connected, Some(version), Some(protocol)),
        obs_connected: true,
        obs_streaming: false,
        obs_recording: false,
    };
    let v = make(&disc, &connected("0.1.0", 1), None, None, true, true);
    assert_eq!(v.state, PluginInstallState::Current);
    assert_eq!(v.targets[0].spoken_version.as_deref(), Some("0.1.0"));

    let v = make(&disc, &connected("0.0.9", 1), None, None, true, true);
    assert_eq!(v.state, PluginInstallState::Outdated);
    assert!(v.detail.as_deref().unwrap_or("").contains("0.0.9"));

    let v = make(&disc, &connected("0.2.0", 1), None, None, true, true);
    assert_eq!(v.state, PluginInstallState::NewerCompatible);

    let v = make(&disc, &connected("0.1.0", 2), None, None, true, true);
    assert_eq!(v.state, PluginInstallState::Incompatible);
    assert_eq!(
        v.detail.as_deref(),
        Some("Plugin protocol 2 is incompatible — update Obs Music Manager.")
    );

    // Protocol 1 with an unrecognised / empty spoken version is an unrecognised-version error,
    // not an "update the app" protocol message.
    for bad_version in ["not-a-version", "", "   ", "v.1"] {
        let v = make(&disc, &connected(bad_version, 1), None, None, true, true);
        assert_eq!(v.state, PluginInstallState::Incompatible, "{bad_version:?}");
        assert_eq!(
            v.detail.as_deref(),
            Some("Plugin reports an unrecognised version — reinstall or update the plugin."),
            "{bad_version:?}"
        );
    }

    let incompatible_ctx = InstallContext {
        link: link_view(PluginLinkState::Incompatible, Some("2.0.0"), Some(2)),
        obs_connected: true,
        obs_streaming: false,
        obs_recording: false,
    };
    let v = make(&disc, &incompatible_ctx, None, None, true, true);
    assert_eq!(v.state, PluginInstallState::Incompatible);
    assert_eq!(
        v.detail.as_deref(),
        Some("Plugin protocol 2 is incompatible — update Obs Music Manager.")
    );

    // Incompatible state with protocol 1 and an unrecognised/empty version.
    let bad_hello_ctx = InstallContext {
        link: link_view(PluginLinkState::Incompatible, Some(""), Some(1)),
        obs_connected: true,
        obs_streaming: false,
        obs_recording: false,
    };
    let v = make(&disc, &bad_hello_ctx, None, None, true, true);
    assert_eq!(v.state, PluginInstallState::Incompatible);
    assert_eq!(
        v.detail.as_deref(),
        Some("Plugin reports an unrecognised version — reinstall or update the plugin.")
    );

    // Missing protocol number -> protocol-unknown incompatible message.
    let missing_protocol_ctx = InstallContext {
        link: link_view(PluginLinkState::Incompatible, Some("0.1.0"), None),
        obs_connected: true,
        obs_streaming: false,
        obs_recording: false,
    };
    let v = make(&disc, &missing_protocol_ctx, None, None, true, true);
    assert_eq!(v.state, PluginInstallState::Incompatible);
    assert_eq!(
        v.detail.as_deref(),
        Some("Plugin protocol unknown is incompatible — update Obs Music Manager.")
    );
    let connected_missing_protocol = InstallContext {
        link: link_view(PluginLinkState::Connected, Some("0.1.0"), None),
        obs_connected: true,
        obs_streaming: false,
        obs_recording: false,
    };
    let v = make(&disc, &connected_missing_protocol, None, None, true, true);
    assert_eq!(v.state, PluginInstallState::Incompatible);
    assert_eq!(
        v.detail.as_deref(),
        Some("Plugin protocol unknown is incompatible — update Obs Music Manager.")
    );

    // Connected but without version/protocol falls back to files.
    let partial_ctx = InstallContext {
        link: link_view(PluginLinkState::Connected, None, None),
        obs_connected: true,
        obs_streaming: false,
        obs_recording: false,
    };
    let v = make(&disc, &partial_ctx, None, None, true, true);
    assert_eq!(v.state, PluginInstallState::NoHandshake);

    // Pending + streaming/recording -> UpdateDeferred; pending + running -> RestartRequired.
    let streaming_ctx = InstallContext {
        obs_connected: true,
        obs_streaming: true,
        obs_recording: false,
        ..Default::default()
    };
    let v = make(
        &disc,
        &streaming_ctx,
        Some(PendingPluginAction::Upgrade),
        None,
        false,
        true,
    );
    assert_eq!(v.state, PluginInstallState::UpdateDeferred);
    assert_eq!(v.pending, Some(PendingPluginAction::Upgrade));

    let recording_ctx = InstallContext {
        obs_connected: true,
        obs_streaming: false,
        obs_recording: true,
        ..Default::default()
    };
    let v = make(
        &disc,
        &recording_ctx,
        Some(PendingPluginAction::Install),
        None,
        false,
        true,
    );
    assert_eq!(v.state, PluginInstallState::UpdateDeferred);

    let idle_connected = InstallContext {
        obs_connected: true,
        ..Default::default()
    };
    let v = make(
        &disc,
        &idle_connected,
        Some(PendingPluginAction::Install),
        None,
        false,
        true,
    );
    assert_eq!(v.state, PluginInstallState::RestartRequired);
    assert_eq!(v.pending, Some(PendingPluginAction::Install));

    let v = make(
        &disc,
        &default_ctx,
        Some(PendingPluginAction::Install),
        None,
        false,
        true,
    );
    assert_eq!(v.state, PluginInstallState::RestartRequired);
    assert!(v.detail.as_deref().unwrap_or("").contains("not connected"));

    // Custom RestartRequired detail (e.g. close timeout) is kept while pending + running.
    let custom = Some((
        PluginInstallState::RestartRequired,
        Some("OBS did not close; restart manually".to_string()),
    ));
    let v = make(
        &disc,
        &idle_connected,
        Some(PendingPluginAction::Install),
        custom,
        false,
        true,
    );
    assert_eq!(v.state, PluginInstallState::RestartRequired);
    assert_eq!(
        v.detail.as_deref(),
        Some("OBS did not close; restart manually")
    );

    // Pending but OBS not running falls through to link/target classification.
    let disc_closed = view_discovery(&fx, vec![obs.clone()], vec![]);
    let v = make(
        &disc_closed,
        &default_ctx,
        Some(PendingPluginAction::Install),
        None,
        true,
        true,
    );
    assert_eq!(v.state, PluginInstallState::NoHandshake);
    assert_eq!(v.pending, Some(PendingPluginAction::Install));

    // Operation overrides.
    for (state, detail) in [
        (PluginInstallState::Error, "boom"),
        (PluginInstallState::NeedsElevation, "admin required"),
        (PluginInstallState::Working, "working"),
        (PluginInstallState::UnsupportedObs, "unsupported"),
    ] {
        let v = make(
            &disc,
            &default_ctx,
            None,
            Some((state, Some(detail.to_string()))),
            true,
            true,
        );
        assert_eq!(v.state, state);
        assert_eq!(v.detail.as_deref(), Some(detail));
    }
}

// ---------------------------------------------------------------------------
// Helper validation and execution (temp dirs, never real UAC)
// ---------------------------------------------------------------------------

fn helper_env_for(fx: &Fixture, versions: &HashMap<String, String>) -> HelperEnv {
    let versions = versions.clone();
    HelperEnv {
        app_exe: fx.app_exe.clone(),
        config_dir: fx.config_dir.clone(),
        layout: LayoutEnv {
            program_data: fx.program_data.clone(),
            program_files: vec![fx.program_files.clone()],
            installed_exes: Vec::new(),
        },
        legacy_roots: Vec::new(),
        version_of: Arc::new(move |p: &Path| versions.get(&key(p)).cloned()),
    }
}

fn helper_args(op: &str, obs: &Path, payload: &Path) -> Vec<String> {
    vec![
        op.to_string(),
        obs.to_string_lossy().into_owned(),
        payload.to_string_lossy().into_owned(),
    ]
}

#[test]
fn helper_accepts_owned_portable_payload_and_installs() {
    let fx = Fixture::new("helper-portable");
    let world = create_legacy_world(&fx);
    let env = helper_env_for(&fx, &fx.versions);
    let args = helper_args("install", &fx.obs_root, &fx.payload_dir);

    let plan = plan_helper(&args, &env, &RealFs).unwrap();
    assert_eq!(plan.op, PendingPluginAction::Install);
    assert_eq!(plan.op_arg, "install");
    assert_eq!(plan.obs_root, fx.obs_root);
    assert_eq!(plan.target, fx.portable_target());
    assert_eq!(plan.payload_dir, fx.payload_dir);
    assert!(plan
        .legacy
        .iter()
        .any(|item| item.path().ends_with("obs-music-manager.dll")));

    // End-to-end helper execution (no elevation in tests).
    let code = helper_main(&args, &env, &RealFs, 500, true);
    assert_eq!(code, HELPER_EXIT_OK);
    let target = fx.portable_target();
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "NEW-README");
    assert_legacy_world(&fx, &world, false);
    // Helper log written best-effort.
    let log_text = read_file(&fx.config_dir.join("plugin-helper.log"));
    assert!(log_text.contains("ok: install"), "{log_text}");
    let _ = world.layout;
}

#[test]
fn helper_accepts_staging_payload_for_exact_version_and_regular_target() {
    // Staging payload (exact PLUGIN_VERSION folder).
    let fx = Fixture::new("helper-staging");
    let staged = staging_dir(&fx.config_dir);
    make_payload(&staged, "STAGED-DLL", "STAGED-L", "STAGED-R");
    let env = helper_env_for(&fx, &fx.versions);
    let args = helper_args("upgrade", &fx.obs_root, &staged);
    let plan = plan_helper(&args, &env, &RealFs).unwrap();
    assert_eq!(plan.op, PendingPluginAction::Upgrade);
    assert_eq!(plan.payload_dir, staged);
    assert_eq!(plan.target, fx.portable_target());
    let code = helper_main(&args, &env, &RealFs, 501, false);
    assert_eq!(code, HELPER_EXIT_OK);
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "STAGED-DLL"
    );
    assert!(
        !staging_root(&fx.config_dir).exists(),
        "helper clears staging after success"
    );

    // Regular install (installed OBS layout under Program Files) -> ProgramData store.
    let fx2 = Fixture::new("helper-regular");
    let reg_root = fx2.program_files.join("obs-studio");
    let reg_exe = make_obs_installed(&reg_root);
    let mut versions = fx2.versions.clone();
    versions.insert(key(&reg_exe), "33.0.3".to_string());
    let env2 = helper_env_for(&fx2, &versions);
    let args2 = helper_args("install", &reg_root, &fx2.payload_dir);
    let plan2 = plan_helper(&args2, &env2, &RealFs).unwrap();
    assert_eq!(plan2.target, fx2.regular_target());
    let code = helper_main(&args2, &env2, &RealFs, 502, false);
    assert_eq!(code, HELPER_EXIT_OK);
    assert_eq!(
        read_file(&fx2.regular_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    assert!(!fx2.obs_root.join("plugins").exists());

    // Uninstall removes only the owned target.
    let ev_payload = fx2.payload_dir.clone();
    let code = helper_main(
        &helper_args("uninstall", &reg_root, &ev_payload),
        &env2,
        &RealFs,
        503,
        false,
    );
    assert_eq!(code, HELPER_EXIT_OK);
    assert!(!fx2.regular_target().exists());
}

#[test]
fn helper_rejects_invalid_arguments_payloads_and_roots() {
    let fx = Fixture::new("helper-reject");
    let good_env = helper_env_for(&fx, &fx.versions);
    let fs = RealFs;
    let obs = &fx.obs_root;
    let payload = &fx.payload_dir;

    let assert_invalid = |args: Vec<String>, env: &HelperEnv, fs: &dyn FileSystem, needle: &str| {
        let err = plan_helper(&args, env, fs).expect_err("expected rejection");
        assert_eq!(err.code, HELPER_EXIT_INVALID, "{}", err.message);
        assert!(
            err.message
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase()),
            "message {:?} should contain {:?}",
            err.message,
            needle
        );
        assert_eq!(
            helper_main(&args, env, fs, 1, false),
            HELPER_EXIT_INVALID,
            "helper_main must return validation exit code"
        );
    };

    // Wrong argument count.
    assert_invalid(
        vec!["install".into(), obs.to_string_lossy().into_owned()],
        &good_env,
        &fs,
        "expected exactly",
    );
    assert_invalid(
        vec![
            "install".into(),
            obs.to_string_lossy().into_owned(),
            payload.to_string_lossy().into_owned(),
            "extra".into(),
        ],
        &good_env,
        &fs,
        "config-dir",
    );
    assert_invalid(
        vec![
            "install".into(),
            obs.to_string_lossy().into_owned(),
            payload.to_string_lossy().into_owned(),
            fx.config_dir.to_string_lossy().into_owned(),
            "extra".into(),
        ],
        &good_env,
        &fs,
        "expected exactly",
    );

    // Unknown operation.
    assert_invalid(
        helper_args("delete", obs, payload),
        &good_env,
        &fs,
        "unknown helper operation",
    );

    // Relative OBS folder and `..` traversal.
    assert_invalid(
        vec![
            "install".into(),
            r"relative\obs".into(),
            payload.to_string_lossy().into_owned(),
        ],
        &good_env,
        &fs,
        "absolute",
    );
    let parent_obs = format!("{}\\..\\obs-portable", obs.display());
    assert_invalid(
        vec![
            "install".into(),
            parent_obs,
            payload.to_string_lossy().into_owned(),
        ],
        &good_env,
        &fs,
        "..",
    );

    // OBS folder without obs64.exe and folder that is not OBS.
    let empty = fx.root.join("empty-folder");
    std::fs::create_dir_all(&empty).unwrap();
    assert_invalid(
        helper_args("install", &empty, payload),
        &good_env,
        &fs,
        "No obs64.exe found",
    );

    // Non-obs64 file path.
    let fake_exe = fx.root.join("fake.exe");
    write_file(&fake_exe, b"x");
    assert_invalid(
        helper_args("install", &fake_exe, payload),
        &good_env,
        &fs,
        "No obs64.exe found",
    );

    // Unsupported OBS version.
    let old_root = fx.root.join("OBS32");
    let old_exe = make_obs_portable(&old_root);
    let mut old_versions = fx.versions.clone();
    old_versions.insert(key(&old_exe), "32.0.0".to_string());
    let old_env = helper_env_for(&fx, &old_versions);
    assert_invalid(
        helper_args("install", &old_root, payload),
        &old_env,
        &fs,
        "not supported",
    );

    // OBS folder through a reparse point.
    let reparse_fs = FaultFs::new().with_reparse("obs-portable");
    assert_invalid(
        helper_args("install", obs, payload),
        &good_env,
        &reparse_fs,
        "reparse",
    );

    // Payload outside the app-owned plugin/staging folders, even with valid files.
    let evil_payload = fx.root.join("evil").join("plugin");
    make_payload(&evil_payload, "E", "E", "E");
    assert_invalid(
        helper_args("install", obs, &evil_payload),
        &good_env,
        &fs,
        "not the app-owned",
    );

    // Staging folder for a different plugin version is rejected.
    let wrong_stage = fx.config_dir.join("plugin-staging").join("9.9.9");
    make_payload(&wrong_stage, "E", "E", "E");
    assert_invalid(
        helper_args("install", obs, &wrong_stage),
        &good_env,
        &fs,
        "not the app-owned",
    );

    // Payload path with `..` or relative.
    let parent_payload = format!("{}\\..\\plugin", payload.display());
    assert_invalid(
        vec![
            "install".into(),
            obs.to_string_lossy().into_owned(),
            parent_payload,
        ],
        &good_env,
        &fs,
        "normalized",
    );
    assert_invalid(
        vec![
            "install".into(),
            obs.to_string_lossy().into_owned(),
            r"plugin".into(),
        ],
        &good_env,
        &fs,
        "absolute",
    );

    // Missing / extra / reparse payload files.
    let fx2 = Fixture::new("helper-reject-payload");
    let env2 = helper_env_for(&fx2, &fx2.versions);
    std::fs::remove_file(fx2.payload_dir.join("LICENSE")).unwrap();
    assert_invalid(
        helper_args("install", &fx2.obs_root, &fx2.payload_dir),
        &env2,
        &fs,
        "LICENSE",
    );

    let fx3 = Fixture::new("helper-reject-extra");
    let env3 = helper_env_for(&fx3, &fx3.versions);
    write_file(&fx3.payload_dir.join("extra.txt"), b"extra");
    assert_invalid(
        helper_args("install", &fx3.obs_root, &fx3.payload_dir),
        &env3,
        &fs,
        "Unexpected file",
    );

    let fx4 = Fixture::new("helper-reject-reparse-payload");
    let env4 = helper_env_for(&fx4, &fx4.versions);
    let payload_reparse_fs = FaultFs::new().with_reparse(&key(&fx4.payload_dir));
    assert_invalid(
        helper_args("install", &fx4.obs_root, &fx4.payload_dir),
        &env4,
        &payload_reparse_fs,
        "reparse",
    );

    // Payload which is a symlink/reparse staging folder.
    let fx5 = Fixture::new("helper-reject-reparse-staging");
    let staged5 = staging_dir(&fx5.config_dir);
    make_payload(&staged5, "S", "S", "S");
    let env5 = helper_env_for(&fx5, &fx5.versions);
    let staged_reparse_fs = FaultFs::new().with_reparse(&key(&staged5));
    assert_invalid(
        helper_args("install", &fx5.obs_root, &staged5),
        &env5,
        &staged_reparse_fs,
        "reparse",
    );
}

#[test]
fn helper_io_failure_returns_exit_code_3() {
    let fx = Fixture::new("helper-io-fail");
    let env = helper_env_for(&fx, &fx.versions);
    let target = fx.portable_target();
    let fs = FaultFs::new().with_deny_create(&key(&target));
    let args = helper_args("install", &fx.obs_root, &fx.payload_dir);
    // Plan validation succeeds (no writes yet); execution fails with access denied.
    assert!(plan_helper(&args, &env, &fs).is_ok());
    assert_eq!(helper_main(&args, &env, &fs, 7, false), HELPER_EXIT_IO);
    assert!(!target.exists());
}

// ---------------------------------------------------------------------------
// Worker thread / channel integration
// ---------------------------------------------------------------------------

fn recv_events_until<F>(
    rx: &crossbeam_channel::Receiver<InstallEvent>,
    mut done: F,
) -> Vec<InstallEvent>
where
    F: FnMut(&[InstallEvent]) -> bool,
{
    let mut all = Vec::new();
    for _ in 0..200 {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(ev) => {
                all.push(ev);
                if done(&all) {
                    return all;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
    panic!("timed out waiting for installer events; got {all:?}");
}

#[test]
fn worker_thread_spawns_handles_commands_and_shuts_down() {
    let fx = Fixture::new("spawn");
    let (handle, events): (InstallHandle, _) = spawn_with(
        fx.config_dir.clone(),
        fx.app_exe.clone(),
        Some(fx.user_path_str()),
        fx.mock.clone(),
        fx.fs.clone(),
    );

    // Initial startup scan view.
    let init = recv_events_until(&events, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });
    let v = last_view(&init);
    assert_eq!(v.state, PluginInstallState::Missing);
    assert_eq!(
        v.selected_obs_path.as_deref(),
        Some(fx.user_path_str().as_str())
    );

    // Invalid path -> PathRejected + Error view showing the rejected path; it persists
    // across Context/Scan until changed or cleared.
    let invalid = fx.root.join("missing-obs").to_string_lossy().into_owned();
    handle.send(InstallCommand::SetObsPath(Some(invalid.clone())));
    let rejected_ev = recv_events_until(&events, |all| {
        all.iter()
            .any(|e| matches!(e, InstallEvent::PathRejected { .. }))
    });
    let rejected = user_error_events(&rejected_ev);
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].0.contains("No obs64.exe found in"));
    assert_eq!(rejected[0].1.state, PluginInstallState::Error);
    assert_eq!(
        rejected[0].1.selected_obs_path.as_deref(),
        Some(invalid.as_str())
    );
    assert!(rejected[0]
        .1
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with(&format!("Invalid OBS folder: {invalid} — ")));

    // Clear the invalid path -> back to automatic discovery (previous valid path was kept
    // internally; None clears it entirely).
    handle.send(InstallCommand::SetObsPath(None));
    let cleared = recv_events_until(&events, |all| {
        all.iter()
            .any(|e| matches!(e, InstallEvent::PathAccepted(None)))
            && all
                .iter()
                .any(|e| matches!(e, InstallEvent::View(v) if v.selected_obs_path.is_none()))
    });
    let cleared_view = last_view(&cleared);
    assert_eq!(cleared_view.selected_obs_path, None);
    assert_eq!(cleared_view.state, PluginInstallState::Missing);

    // Install while OBS closed (with the valid user path selected again first), plus some
    // coalesced context spam before the click.
    handle.send(InstallCommand::SetObsPath(Some(fx.user_path_str())));
    let accepted = recv_events_until(&events, |all| {
        all.iter()
            .any(|e| matches!(e, InstallEvent::PathAccepted(Some(_))))
            && all.iter().any(|e| {
                matches!(e, InstallEvent::View(v) if v.selected_obs_path.as_deref() == Some(fx.user_path_str().as_str()))
            })
    });
    assert_eq!(last_view(&accepted).state, PluginInstallState::Missing);
    handle.update_context(fx.ctx(true, false, false));
    handle.update_context(fx.ctx(false, false, false));
    handle.send(InstallCommand::InstallOrUpdate);
    let install_ev = recv_events_until(&events, |all| {
        all.iter().any(
            |e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::NoHandshake),
        )
    });
    assert!(notice_events(&install_ev)
        .iter()
        .any(|(level, message)| *level == NoticeLevel::Success
            && message.contains("Installed OBS plugin")));
    let views = view_events(&install_ev);
    assert!(views.iter().any(|v| v.state == PluginInstallState::Working));
    let final_view = views.last().unwrap();
    assert_eq!(final_view.state, PluginInstallState::NoHandshake);
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );

    // Shutdown terminates the worker thread and drops the event channel.
    handle.send(InstallCommand::Shutdown);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match events.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(_) => {
                if std::time::Instant::now() > deadline {
                    panic!("worker did not shut down");
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if std::time::Instant::now() > deadline {
                    panic!("worker did not shut down");
                }
            }
        }
    }
    // Sending after shutdown is a harmless no-op.
    handle.send(InstallCommand::Scan);
}

#[test]
fn worker_thread_applies_pending_change_after_obs_exits() {
    let fx = Fixture::new("spawn-exit");
    fx.set_running(2468, Some("\"obs64.exe\" --portable"));
    let (handle, events) = spawn_with(
        fx.config_dir.clone(),
        fx.app_exe.clone(),
        Some(fx.user_path_str()),
        fx.mock.clone(),
        fx.fs.clone(),
    );
    let _ = recv_events_until(&events, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });
    handle.update_context(fx.ctx(true, true, false));
    handle.send(InstallCommand::InstallOrUpdate);
    let deferred = recv_events_until(&events, |all| {
        all.iter().any(
            |e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::UpdateDeferred),
        )
    });
    assert!(view_events(&deferred)
        .iter()
        .any(|v| v.pending == Some(PendingPluginAction::Install)));
    assert!(!fx.portable_target().exists());

    // User closes OBS while streaming was reported: the worker notices on its pending poll and
    // applies the staged payload without any additional command.
    locks(&fx).env.running.clear();
    let applied = recv_events_until(&events, |all| {
        all.iter().any(
            |e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::NoHandshake),
        )
    });
    assert!(
        notice_events(&applied)
            .iter()
            .any(|(level, msg)| *level == NoticeLevel::Success
                && msg.contains("Installed OBS plugin"))
    );
    let last = view_events(&applied).last().cloned().unwrap();
    assert_eq!(last.pending, None);
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(locks(&fx).launch_calls.is_empty());

    handle.send(InstallCommand::Shutdown);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match events.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if std::time::Instant::now() > deadline {
                    panic!("worker did not shut down");
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Critic round 1 fixes: helper exit codes, helper uninstall payload, no auto-UAC,
// cheap pending poll, joinable shutdown
// ---------------------------------------------------------------------------

#[test]
fn helper_uninstall_accepts_missing_payload_folder() {
    let fx = Fixture::new("helper-uninstall-missing-payload");
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"NEW-DLL");
    write_file(&target.join("LICENSE"), b"NEW-LICENSE");
    write_file(&target.join("README.txt"), b"NEW-README");
    let env = helper_env_for(&fx, &fx.versions);
    let missing_payload = fx.root.join("broken-distributable").join("plugin");
    assert!(!missing_payload.exists());

    let args = helper_args("uninstall", &fx.obs_root, &missing_payload);
    let plan = plan_helper(&args, &env, &RealFs).expect("uninstall accepts missing payload");
    assert_eq!(plan.op, PendingPluginAction::Uninstall);
    assert_eq!(plan.target, target);

    assert_eq!(
        helper_main(&args, &env, &RealFs, 701, false),
        HELPER_EXIT_OK
    );
    assert!(!target.exists());

    // Also accepting an empty payload argument (ignored for uninstall).
    let target2 = fx.portable_target();
    write_file(&target2.join("obs-music-manager.dll"), b"NEW-DLL");
    let args_empty = vec!["uninstall".to_string(), fx.user_path_str(), String::new()];
    let plan_empty = plan_helper(&args_empty, &env, &RealFs).unwrap();
    assert_eq!(plan_empty.op, PendingPluginAction::Uninstall);
    assert_eq!(
        helper_main(&args_empty, &env, &RealFs, 702, false),
        HELPER_EXIT_OK
    );
    assert!(!target2.exists());
}

#[test]
fn worker_elevated_uninstall_skips_payload_requirement_and_succeeds() {
    let fx = Fixture::new("w-uninstall-elevate-ok");
    let reg_root = fx.program_files.join("obs-studio");
    let reg_exe = make_obs_installed(&reg_root);
    locks(&fx)
        .versions
        .insert(key(&reg_exe), "33.0.3".to_string());
    locks(&fx).env.default_exe = Some(reg_exe);
    let target = fx.regular_target();
    write_file(&target.join("obs-music-manager.dll"), b"NEW-DLL");
    write_file(&target.join("LICENSE"), b"NEW-LICENSE");
    write_file(&target.join("README.txt"), b"NEW-README");
    // Broken app distribution: the bundled payload folder is missing entirely.
    std::fs::remove_dir_all(&fx.payload_dir).unwrap();
    assert!(!fx.payload_dir.exists());

    let target_for_action = target.clone();
    locks(&fx).helper_action = Some(Arc::new(move || {
        std::fs::remove_dir_all(&target_for_action).unwrap();
    }));
    let fs = Arc::new(FaultFs::new().with_deny_remove(&key(&target)));
    let mut worker = fx.worker_with_fs(fs, None);
    let _ = worker.startup();

    let ev = worker.handle(InstallCommand::Uninstall);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Missing);
    assert_eq!(last.pending, None);
    assert!(!target.exists(), "elevated uninstall removed the target");
    assert_success_notice(&ev, "Removed the OBS plugin");
    let state = locks(&fx);
    assert_eq!(state.helper_calls.len(), 1);
    assert_eq!(state.helper_calls[0].0, "uninstall");
    assert_eq!(state.helper_calls[0].1, reg_root);
    assert_eq!(state.helper_calls[0].3, fx.config_dir);
    drop(state);
}

#[test]
fn worker_automatic_pending_apply_never_prompts_for_elevation() {
    // --- on_tick path (OBS exits while an install is pending) --------------------------
    let fx = Fixture::new("w-auto-no-uac-tick");
    let reg_root = fx.program_files.join("obs-studio");
    let reg_exe = make_obs_installed(&reg_root);
    locks(&fx)
        .versions
        .insert(key(&reg_exe), "33.0.3".to_string());
    locks(&fx).env.default_exe = Some(reg_exe);
    let target = fx.regular_target();
    // Simulate the elevated helper writing the files when the explicit retry runs.
    let target_for_action = target.clone();
    locks(&fx).helper_action = Some(Arc::new(move || {
        std::fs::create_dir_all(&target_for_action).unwrap();
        std::fs::write(target_for_action.join("obs-music-manager.dll"), b"NEW-DLL").unwrap();
        std::fs::write(target_for_action.join("LICENSE"), b"NEW-LICENSE").unwrap();
        std::fs::write(target_for_action.join("README.txt"), b"NEW-README").unwrap();
    }));
    let fs = Arc::new(FaultFs::new().with_deny_create(&key(&target)));
    let mut worker = fx.worker_with_fs(fs, None);
    let _ = worker.startup();

    fx.set_running(600, Some("\"obs64.exe\""));
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Install));
    assert!(staging_dir(&fx.config_dir)
        .join("obs-music-manager.dll")
        .exists());

    // OBS exits: the automatic path tries a direct apply, is denied, and must NOT call the
    // elevated helper; pending and staging are kept.
    locks(&fx).env.running.clear();
    let ev = worker.on_tick();
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NeedsElevation);
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    let detail = last.detail.clone().unwrap_or_default();
    assert!(
        detail.contains("No elevation prompt was shown automatically"),
        "{detail}"
    );
    assert!(
        detail.contains("click Install / Upgrade plugin for OBS"),
        "{detail}"
    );
    assert!(detail.contains("Restart OBS now"), "{detail}");
    assert_success_notice_exists(&ev, NoticeLevel::Warning, "No elevation prompt");
    assert!(!target.exists());
    assert!(staging_dir(&fx.config_dir)
        .join("obs-music-manager.dll")
        .exists());
    assert_eq!(
        locks(&fx).helper_calls.len(),
        0,
        "automatic pending apply must not launch the UAC helper"
    );

    // The blocked pending action does not spin the pending poll or re-run discovery.
    let disc_before = locks(&fx).discovery_calls;
    let cheap_before = locks(&fx).cheap_running_checks;
    assert!(worker.on_tick().is_empty());
    assert_eq!(locks(&fx).discovery_calls, disc_before);
    assert_eq!(locks(&fx).cheap_running_checks, cheap_before);

    // An explicit click may elevate: RestartObs with OBS closed applies the pending action
    // and invokes the helper.
    let ev = worker.handle(InstallCommand::RestartObs);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(read_file(&target.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&target.join("README.txt")), "NEW-README");
    assert_eq!(locks(&fx).helper_calls.len(), 1);
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");

    // --- startup path (staged payload from a previous session, OBS closed) -------------
    let fx2 = Fixture::new("w-auto-no-uac-startup");
    let reg_root2 = fx2.program_files.join("obs-studio");
    let reg_exe2 = make_obs_installed(&reg_root2);
    locks(&fx2)
        .versions
        .insert(key(&reg_exe2), "33.0.3".to_string());
    locks(&fx2).env.default_exe = Some(reg_exe2);
    make_payload(
        &staging_dir(&fx2.config_dir),
        "STAGED-DLL",
        "STAGED-L",
        "STAGED-R",
    );
    write_marker(&fx2, "install");
    let target2 = fx2.regular_target();
    let target_for_action2 = target2.clone();
    locks(&fx2).helper_action = Some(Arc::new(move || {
        std::fs::create_dir_all(&target_for_action2).unwrap();
        std::fs::write(target_for_action2.join("obs-music-manager.dll"), b"NEW-DLL").unwrap();
        std::fs::write(target_for_action2.join("LICENSE"), b"NEW-LICENSE").unwrap();
        std::fs::write(target_for_action2.join("README.txt"), b"NEW-README").unwrap();
    }));
    let fs2 = Arc::new(FaultFs::new().with_deny_create(&key(&target2)));
    let mut worker2 = fx2.worker_with_fs(fs2, None);
    let ev = worker2.startup();
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NeedsElevation);
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("No elevation prompt was shown automatically"));
    assert!(!target2.exists());
    assert!(staging_dir(&fx2.config_dir)
        .join("obs-music-manager.dll")
        .exists());
    assert_eq!(locks(&fx2).helper_calls.len(), 0);

    // Explicit manual click retries with elevation.
    let ev = worker2.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert_eq!(read_file(&target2.join("obs-music-manager.dll")), "NEW-DLL");
    assert_eq!(locks(&fx2).helper_calls.len(), 1);
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");
    assert!(!staging_root(&fx2.config_dir).exists());
}

#[test]
fn health_tick_refreshes_view_while_pending_is_blocked_on_elevation() {
    let fx = Fixture::new("w-health-blocked-pending");
    let target = fx.portable_target();
    let fs = Arc::new(FaultFs::new().with_deny_create(&key(&target)));
    let mut worker = fx.worker_with_fs(fs, Some(fx.user_path_str()));
    let _ = worker.startup();
    fx.set_running(601, Some("\"obs64.exe\" --portable"));
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Install));

    // OBS exits: automatic apply is denied, remaining pending + NeedsElevation blocked.
    locks(&fx).env.running.clear();
    let ev = worker.on_tick();
    assert_eq!(last_view(&ev).state, PluginInstallState::NeedsElevation);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Install));
    assert!(
        !worker.has_pending(),
        "blocked pending uses the health poll, not the pending poll"
    );
    assert_eq!(locks(&fx).helper_calls.len(), 0);

    // OBS opens again while the pending action is blocked: health tick detects the
    // running transition and emits a fresh view without clearing pending/override.
    let disc_before = locks(&fx).discovery_calls;
    fx.set_running(602, Some("\"obs64.exe\" --portable"));
    let ev = worker.on_health_tick();
    assert!(locks(&fx).discovery_calls > disc_before);
    let views = view_events(&ev);
    assert_eq!(
        views.len(),
        1,
        "blocked pending must not suppress health views"
    );
    let v = last_view(&ev);
    assert_eq!(v.pending, Some(PendingPluginAction::Install));
    assert_eq!(v.state, PluginInstallState::NeedsElevation);
    assert!(v.obs.iter().any(|o| o.running));
    assert!(log_events(&ev).is_empty());
    assert!(notice_events(&ev).is_empty());

    // An external file change while OBS stays running is reflected too.
    write_file(&target.join(OBS_DLL), b"EXTERNAL-DLL");
    let ev = worker.on_health_tick();
    assert_eq!(view_events(&ev).len(), 1);
    let v = last_view(&ev);
    assert_eq!(v.pending, Some(PendingPluginAction::Install));
    assert_eq!(v.state, PluginInstallState::NeedsElevation);
    assert!(v.targets.iter().any(|t| t.path == target && t.present));

    // Read-only: no apply/elevation/UAC, marker and staging remain untouched.
    assert_eq!(read_file(&target.join(OBS_DLL)), "EXTERNAL-DLL");
    assert_eq!(locks(&fx).helper_calls.len(), 0);
    assert!(marker_exists(&fx));
    assert!(staging_dir(&fx.config_dir).join(OBS_DLL).exists());
    assert!(!worker.has_pending());
}

#[test]
fn worker_handle_shutdown_joins_idle_and_pending_workers_quickly() {
    // Idle worker.
    let fx = Fixture::new("w-shutdown-idle");
    let (handle, events) = spawn_with(
        fx.config_dir.clone(),
        fx.app_exe.clone(),
        Some(fx.user_path_str()),
        fx.mock.clone(),
        fx.fs.clone(),
    );
    let _ = recv_events_until(&events, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });
    let started = std::time::Instant::now();
    assert!(handle.shutdown(std::time::Duration::from_secs(2)));
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1500),
        "idle worker shutdown was slow: {:?}",
        started.elapsed()
    );
    assert!(handle.is_stopped());
    // Repeated shutdown is immediate and still true.
    let started = std::time::Instant::now();
    assert!(handle.shutdown(std::time::Duration::from_secs(2)));
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
    // The event channel is disconnected once the worker thread exited.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match events.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "events not disconnected"
                );
            }
        }
    }
    // Sending after shutdown is a harmless no-op.
    handle.send(InstallCommand::Scan);

    // Worker in the pending poll loop (OBS running + streaming).
    let fx2 = Fixture::new("w-shutdown-pending");
    fx2.set_running(909, Some("\"obs64.exe\""));
    let (handle2, events2) = spawn_with(
        fx2.config_dir.clone(),
        fx2.app_exe.clone(),
        Some(fx2.user_path_str()),
        fx2.mock.clone(),
        fx2.fs.clone(),
    );
    let _ = recv_events_until(&events2, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });
    handle2.update_context(fx2.ctx(true, true, false));
    handle2.send(InstallCommand::InstallOrUpdate);
    let _ = recv_events_until(&events2, |all| {
        all.iter().any(
            |e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::UpdateDeferred),
        )
    });
    let started = std::time::Instant::now();
    assert!(handle2.shutdown(std::time::Duration::from_secs(2)));
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1500),
        "pending worker shutdown was slow: {:?}",
        started.elapsed()
    );
    assert!(handle2.is_stopped());
    // The staged payload is left in place for the next session; no partial target writes.
    assert!(staging_dir(&fx2.config_dir)
        .join("obs-music-manager.dll")
        .exists());
    assert!(!fx2.portable_target().exists());
}

// ---------------------------------------------------------------------------
// Critic round 2 fixes: pending marker, directory forms, unreadable PID tracking,
// invalid-path view override, close-wait shutdown, helper launch failure
// ---------------------------------------------------------------------------

#[test]
fn resolve_directory_forms_ascend_to_obs_root_and_map_portable_target() {
    let tmp = TempDir::new("resolve-dir-forms");
    let fs = RealFs;
    let root = tmp.join("OBS-Portable");
    let exe = make_obs_installed(&root);
    let versions = HashMap::from([(key(&exe), "33.0.3".to_string())]);
    let version_of = |p: &Path| versions.get(&key(p)).cloned();

    let bit64_dir = root.join("bin").join("64bit");
    let bin_dir = root.join("bin");
    for input in [&root, &bin_dir, &bit64_dir, &exe] {
        let resolved = resolve_obs_location(input, &fs, &version_of)
            .unwrap_or_else(|e| panic!("input {} failed: {}", input.display(), e.message()));
        assert_eq!(
            resolved.root,
            root,
            "input {} must resolve root to <OBS>",
            input.display()
        );
        assert_eq!(resolved.exe_path, exe);
        assert_eq!(resolved.version, "33.0.3");
    }

    // <OBS>\bin\64bit selection is classified Portable and maps to <OBS>\plugins\...
    let layout = LayoutEnv {
        program_data: tmp.join("ProgramData"),
        program_files: vec![tmp.join("ProgramFiles")],
        installed_exes: Vec::new(),
    };
    let resolved = resolve_obs_location(&bit64_dir, &fs, &version_of).unwrap();
    let kind = classify_obs(&resolved.exe_path, &layout);
    assert_eq!(kind, ObsKind::Portable);
    assert_eq!(
        plugin_target_dir(kind, &resolved.root, &layout.program_data),
        root.join("plugins").join("obs-music-manager")
    );
    assert_eq!(obs_root_from_exe_for_test(&exe), root);
}

fn obs_root_from_exe_for_test(exe: &Path) -> PathBuf {
    discover::obs_root_from_exe(exe)
}

#[test]
fn unreadable_obs_process_pids_stay_in_running_checks_and_exit_waits() {
    let unreadable = RunningObs {
        pid: 77,
        exe_path: None,
        command_line: None,
    };
    assert!(process_pid_present(std::slice::from_ref(&unreadable), 77));
    assert!(!process_pid_present(std::slice::from_ref(&unreadable), 78));

    // Discovery keeps the PID as "running" even though no install entry can be built from it.
    let tmp = TempDir::new("unreadable-running");
    let input = DiscoveryInput {
        running: vec![unreadable.clone()],
        registry_candidates: vec![],
        default_exe: None,
        layout: LayoutEnv {
            program_data: tmp.join("ProgramData"),
            program_files: vec![tmp.join("ProgramFiles")],
            installed_exes: vec![],
        },
        user_path: None,
    };
    let versions: HashMap<String, String> = HashMap::new();
    let version_of = |p: &Path| versions.get(&key(p)).cloned();
    let disc = discover(&input, &RealFs, &version_of);
    assert!(
        disc.obs.is_empty(),
        "unreadable path makes no install entry"
    );
    assert!(
        disc.any_running(),
        "unreadable obs64.exe still counts as running"
    );
    assert_eq!(disc.running.len(), 1);
    assert_eq!(disc.running[0].exe_path, None);
    assert_eq!(disc.primary_running(None).unwrap().pid, 77);
}

#[test]
fn startup_invalid_saved_path_shows_error_view_and_persists_until_cleared() {
    let fx = Fixture::new("w-invalid-saved-path");
    let raw = fx
        .root
        .join("missing-saved-obs")
        .to_string_lossy()
        .into_owned();
    let mut worker = fx.worker(Some(raw.clone()));
    let ev = worker.startup();
    let last = last_view(&ev);
    let reason = format!("No obs64.exe found in {raw}");
    let expected_detail = format!("Invalid OBS folder: {raw} — {reason}");
    assert_eq!(last.state, PluginInstallState::Error);
    assert_eq!(last.selected_obs_path.as_deref(), Some(raw.as_str()));
    assert_eq!(last.detail.as_deref(), Some(expected_detail.as_str()));

    // Context pushes and Scan must not wipe the invalid-path Error view.
    let ev = worker.handle(InstallCommand::Context(fx.ctx(true, false, false)));
    assert_eq!(last_view(&ev).state, PluginInstallState::Error);
    assert_eq!(
        last_view(&ev).selected_obs_path.as_deref(),
        Some(raw.as_str())
    );
    assert_eq!(
        last_view(&ev).detail.as_deref(),
        Some(expected_detail.as_str())
    );
    let ev = worker.handle(InstallCommand::Scan);
    assert_eq!(last_view(&ev).state, PluginInstallState::Error);
    assert_eq!(
        last_view(&ev).selected_obs_path.as_deref(),
        Some(raw.as_str())
    );
    assert!(last_view(&ev)
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with(&format!("Invalid OBS folder: {raw} — ")));

    // Clearing the path clears the override and returns to automatic discovery.
    let ev = worker.handle(InstallCommand::SetObsPath(None));
    assert!(ev
        .iter()
        .any(|e| matches!(e, InstallEvent::PathAccepted(None))));
    let last = last_view(&ev);
    assert_eq!(last.selected_obs_path, None);
    assert_eq!(last.state, PluginInstallState::Missing);
    assert!(!last
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with("Invalid OBS folder:"));
}

#[test]
fn valid_set_obs_path_clears_path_error_and_unblocks_pending_action() {
    let fx = Fixture::new("w-path-unblock");
    let reg_root = fx.program_files.join("obs-studio");
    let reg_exe = make_obs_installed(&reg_root);
    locks(&fx)
        .versions
        .insert(key(&reg_exe), "33.0.3".to_string());
    locks(&fx).env.default_exe = Some(reg_exe);
    let denied_target = fx.regular_target();
    let fs = Arc::new(FaultFs::new().with_deny_create(&key(&denied_target)));
    let mut worker = fx.worker_with_fs(fs, None);
    let _ = worker.startup();
    assert_eq!(worker.test_view().obs[0].kind, ObsKind::Regular);

    // Stage a pending install while OBS is running + streaming, then OBS exits.
    fx.set_running(640, Some("\"obs64.exe\""));
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Install));
    assert!(marker_exists(&fx));
    locks(&fx).env.running.clear();
    let ev = worker.on_tick();
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NeedsElevation);
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    assert_eq!(locks(&fx).helper_calls.len(), 0);
    assert!(!denied_target.exists());
    assert!(marker_exists(&fx));

    // Invalid pick keeps the override and does not unblock.
    let invalid = fx.root.join("nope").to_string_lossy().into_owned();
    let ev = worker.handle(InstallCommand::SetObsPath(Some(invalid.clone())));
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Error);
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with(&format!("Invalid OBS folder: {invalid} — ")));

    // Choosing a valid writable portable folder clears the path error, resets the auto-apply
    // blocking and lets the staged pending action apply there without elevation.
    let ev = worker.handle(InstallCommand::SetObsPath(Some(fx.user_path_str())));
    assert!(ev
        .iter()
        .any(|e| matches!(e, InstallEvent::PathAccepted(Some(_)))));
    let last = last_view(&ev);
    assert_eq!(
        last.selected_obs_path.as_deref(),
        Some(fx.user_path_str().as_str())
    );
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    let ev = worker.on_tick();
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    let portable_target = fx.portable_target();
    assert_eq!(
        read_file(&portable_target.join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    assert!(!marker_exists(&fx));
    assert!(!staging_root(&fx.config_dir).exists());
    assert_eq!(locks(&fx).helper_calls.len(), 0);
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");
}

#[test]
fn superseded_install_staging_is_not_auto_applied_after_uninstall_request() {
    let fx = Fixture::new("w-pending-supersede");
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    // Install normally while OBS is closed so there is a target to remove later.
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::NoHandshake);
    let target = fx.portable_target();
    assert_eq!(read_file(&target.join("obs-music-manager.dll")), "NEW-DLL");

    // OBS running + streaming: schedule an install/upgrade (staging + marker written).
    fx.set_running(777, Some("\"obs64.exe\" --portable"));
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Upgrade));
    assert!(marker_exists(&fx));
    let marker_text = read_file(&pending_marker_path(&fx.config_dir));
    assert!(marker_text.contains("\"upgrade\""), "{marker_text}");
    assert!(staging_dir(&fx.config_dir)
        .join("obs-music-manager.dll")
        .exists());

    // While OBS is still running, the user requests Uninstall: supersedes staging + marker.
    let ev = worker.handle(InstallCommand::Uninstall);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::UpdateDeferred);
    assert_eq!(last.pending, Some(PendingPluginAction::Uninstall));
    assert!(
        !staging_root(&fx.config_dir).exists(),
        "superseded install staging is cleared when uninstall is scheduled"
    );
    assert!(marker_exists(&fx));
    let marker_text = read_file(&pending_marker_path(&fx.config_dir));
    assert!(marker_text.contains("\"uninstall\""), "{marker_text}");
    assert!(target.exists());

    // Simulate an app restart (new worker, same config dir) while OBS is still running:
    // the uninstall marker is honored, no auto-install of any old staging happens.
    let mut restarted = fx.worker_user();
    let ev = restarted.startup();
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::RestartRequired);
    assert_eq!(last.pending, Some(PendingPluginAction::Uninstall));
    assert!(target.exists());
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(marker_exists(&fx));
    assert!(locks(&fx).close_calls.is_empty());

    // OBS exits on its own: the pending uninstall applies (no elevation), target removed.
    locks(&fx).env.running.clear();
    let ev = restarted.on_tick();
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert!(!target.exists());
    assert!(!marker_exists(&fx));
    assert_success_notice(&ev, "Removed the OBS plugin");
    assert_eq!(locks(&fx).helper_calls.len(), 0);
}

#[test]
fn startup_uninstall_marker_applies_when_obs_closed_and_clears_old_staging() {
    let fx = Fixture::new("w-startup-uninstall-marker");
    let target = fx.portable_target();
    write_file(&target.join("obs-music-manager.dll"), b"NEW-DLL");
    write_file(&target.join("LICENSE"), b"NEW-LICENSE");
    write_file(&target.join("README.txt"), b"NEW-README");
    // Leftover staging from an older install must be cleared, not applied.
    make_payload(
        &staging_dir(&fx.config_dir),
        "STAGED-DLL",
        "STAGED-L",
        "STAGED-R",
    );
    write_marker(&fx, "uninstall");
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::Missing);
    assert!(!target.exists(), "pending uninstall removes the target");
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(!marker_exists(&fx));
    assert_success_notice(&ev, "Removed the OBS plugin");
    assert!(locks(&fx).helper_calls.is_empty());
}

#[test]
fn pending_install_marker_still_auto_applies_when_obs_exits() {
    let fx = Fixture::new("w-marker-install-exit");
    fx.set_running(811, Some("\"obs64.exe\" --portable"));
    let mut worker = fx.worker_user();
    let _ = worker.startup();
    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    assert_eq!(last_view(&ev).state, PluginInstallState::UpdateDeferred);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Install));
    assert!(marker_exists(&fx));
    let marker_text = read_file(&pending_marker_path(&fx.config_dir));
    assert!(marker_text.contains("\"install\""), "{marker_text}");
    assert!(
        marker_text.contains("\"version\":\"0.1.0\""),
        "{marker_text}"
    );

    // Simulated restart with marker + valid staging while OBS still runs.
    let mut restarted = fx.worker_user();
    let ev = restarted.startup();
    let last = last_view(&ev);
    assert_eq!(last.pending, Some(PendingPluginAction::Install));
    assert_eq!(last.state, PluginInstallState::RestartRequired);
    assert!(!fx.portable_target().exists());

    locks(&fx).env.running.clear();
    let ev = restarted.on_tick();
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(!marker_exists(&fx));
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");
}

#[test]
fn startup_ignores_unknown_marker_version_or_corrupt_marker() {
    // Corrupt marker -> ignored, removed once with a warning log, staging not auto-applied.
    let fx = Fixture::new("w-marker-corrupt");
    make_payload(
        &staging_dir(&fx.config_dir),
        "STAGED-DLL",
        "STAGED-L",
        "STAGED-R",
    );
    write_file(&pending_marker_path(&fx.config_dir), b"{not json");
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert!(!fx.portable_target().exists());
    assert!(staging_root(&fx.config_dir).exists());
    assert!(!marker_exists(&fx), "corrupt marker removed once");
    assert!(log_events(&ev).iter().any(|(level, text)| level == "warn"
        && text.contains("Ignored and removed invalid plugin pending marker")));

    // Marker for another plugin version is ignored, removed and logged too.
    let fx2 = Fixture::new("w-marker-version");
    make_payload(
        &staging_dir(&fx2.config_dir),
        "STAGED-DLL",
        "STAGED-L",
        "STAGED-R",
    );
    write_file(
        &pending_marker_path(&fx2.config_dir),
        b"{\"action\":\"install\",\"version\":\"9.9.9\"}",
    );
    let mut worker2 = fx2.worker_user();
    let ev = worker2.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert!(!fx2.portable_target().exists());
    assert!(!marker_exists(&fx2));
    assert!(log_events(&ev).iter().any(|(level, text)| {
        level == "warn"
            && text.contains("Ignored and removed invalid plugin pending marker")
            && text.contains("9.9.9")
    }));

    // Missing version is rejected (version == PLUGIN_VERSION is required), removed + logged.
    let fx3 = Fixture::new("w-marker-missing-version");
    make_payload(
        &staging_dir(&fx3.config_dir),
        "STAGED-DLL",
        "STAGED-L",
        "STAGED-R",
    );
    write_file(
        &pending_marker_path(&fx3.config_dir),
        b"{\"action\":\"install\"}",
    );
    let mut worker3 = fx3.worker_user();
    let ev = worker3.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert!(!fx3.portable_target().exists());
    assert!(!marker_exists(&fx3));
    assert!(log_events(&ev).iter().any(|(level, text)| {
        level == "warn"
            && text.contains("Ignored and removed invalid plugin pending marker")
            && text.contains("missing its version")
    }));

    // Unknown action is rejected, removed + logged.
    let fx4 = Fixture::new("w-marker-unknown-action");
    write_file(
        &pending_marker_path(&fx4.config_dir),
        b"{\"action\":\"explode\",\"version\":\"0.1.0\"}",
    );
    let mut worker4 = fx4.worker_user();
    let ev = worker4.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert!(!marker_exists(&fx4));
    assert!(log_events(&ev)
        .iter()
        .any(|(_, text)| text.contains("unknown pending marker action")));
}

#[test]
fn shutdown_during_close_wait_keeps_pending_staging_and_marker_without_apply_or_relaunch() {
    let fx = Fixture::new("shutdown-close-wait");
    let cmd = format!("\"{}\" --portable", fx.obs_exe.display());
    fx.set_running(606, Some(&cmd));
    {
        let mut state = locks(&fx);
        state.wait_blocks_on_stop = true;
        state.auto_exit_on_close = false;
    }
    let (handle, events) = spawn_with(
        fx.config_dir.clone(),
        fx.app_exe.clone(),
        Some(fx.user_path_str()),
        fx.mock.clone(),
        fx.fs.clone(),
    );
    let _ = recv_events_until(&events, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });
    handle.update_context(fx.ctx(true, false, false));
    handle.send(InstallCommand::InstallOrUpdate);

    // Wait until the worker posted WM_CLOSE and is blocked in the graceful-close wait.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if locks(&fx).close_calls.contains(&606) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "worker never reached the close wait"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::thread::sleep(std::time::Duration::from_millis(40));

    let started = std::time::Instant::now();
    assert!(handle.shutdown(std::time::Duration::from_secs(2)));
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1500),
        "shutdown during close wait was slow: {:?}",
        started.elapsed()
    );
    // WM_CLOSE was posted, but apply/relaunch were skipped and pending state is intact.
    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![606]);
    assert_eq!(state.wait_calls.len(), 1);
    assert!(state.launch_calls.is_empty());
    assert!(state.helper_calls.is_empty());
    drop(state);
    assert!(!fx.portable_target().exists());
    assert!(staging_dir(&fx.config_dir)
        .join("obs-music-manager.dll")
        .exists());
    assert!(marker_exists(&fx));
    let marker_text = read_file(&pending_marker_path(&fx.config_dir));
    assert!(marker_text.contains("\"install\""), "{marker_text}");
}

// ---------------------------------------------------------------------------
// Critic round 3 fixes: explicit install clears path error, exact NoHandshake detail,
// marker version validation/cleanup, RestartObs uninstall without OBS, helper config dir arg
// ---------------------------------------------------------------------------

#[test]
fn explicit_install_clears_rejected_invalid_path_error() {
    let fx = Fixture::new("w-install-clears-path-error");
    let mut worker = fx.worker_user();
    let _ = worker.startup();

    let invalid = fx.root.join("not-obs").to_string_lossy().into_owned();
    let _ = worker.handle(InstallCommand::SetObsPath(Some(invalid.clone())));
    let rejected_view = worker.test_view();
    assert_eq!(rejected_view.state, PluginInstallState::Error);
    assert_eq!(
        rejected_view.selected_obs_path.as_deref(),
        Some(invalid.as_str())
    );
    assert!(rejected_view
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with(&format!("Invalid OBS folder: {invalid} — ")));

    // Explicit Install / Upgrade clears the stale invalid-folder error and proceeds with the
    // previous valid discovered target; the view reflects the actual install result.
    let ev = worker.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert_eq!(
        last.selected_obs_path.as_deref(),
        Some(fx.user_path_str().as_str())
    );
    assert!(!last
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with("Invalid OBS folder:"));
    assert_eq!(
        last.detail.as_deref(),
        Some("Plugin files are installed — click Set up OBS source to add it (or restart OBS to load the plugin).")
    );
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    assert_success_notice(&ev, "Installed OBS plugin 0.1.0");

    // A following Scan keeps the normal status (no resurrected invalid-path override).
    let ev = worker.handle(InstallCommand::Scan);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NoHandshake);
    assert!(!last
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with("Invalid OBS folder:"));

    // Persisted invalid saved path: explicit Install clears it and reports the real outcome
    // (here: no OBS installation found) instead of a stale invalid-folder error.
    let fx2 = Fixture::new("w-install-clears-saved-path-error");
    let raw_invalid = fx2
        .root
        .join("missing-saved-obs")
        .to_string_lossy()
        .into_owned();
    let mut worker2 = fx2.worker(Some(raw_invalid.clone()));
    let ev = worker2.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Error);
    let ev = worker2.handle(InstallCommand::InstallOrUpdate);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::Error);
    assert!(!last
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with("Invalid OBS folder:"));
    assert!(!last.detail.as_deref().unwrap_or("").contains(&raw_invalid));
    let ev = worker2.handle(InstallCommand::Scan);
    assert!(!last_view(&ev)
        .detail
        .as_deref()
        .unwrap_or("")
        .starts_with("Invalid OBS folder:"));
}

#[test]
fn restart_obs_pending_uninstall_without_supported_obs_cleans_programdata_target() {
    let fx = Fixture::new("w-restart-uninstall-no-obs");
    // Running obs64.exe with an unreadable image path: counts as running, but no
    // ObsInstallView entry can be built and no registry/default/user OBS exists.
    locks(&fx).env.running = vec![RunningObs {
        pid: 900,
        exe_path: None,
        command_line: None,
    }];
    let target = fx.regular_target();
    write_file(&target.join("obs-music-manager.dll"), b"NEW-DLL");
    write_file(&target.join("LICENSE"), b"NEW-LICENSE");
    write_file(&target.join("README.txt"), b"NEW-README");
    let mut worker = fx.worker(None);
    let ev = worker.startup();
    assert!(last_view(&ev).obs.is_empty());

    let _ = worker.handle(InstallCommand::Context(fx.ctx(true, true, false)));
    let ev = worker.handle(InstallCommand::Uninstall);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::UpdateDeferred);
    assert_eq!(last.pending, Some(PendingPluginAction::Uninstall));
    assert!(target.exists());
    assert!(marker_exists(&fx));

    // OBS exits: explicit RestartObs applies the ProgramData uninstall even without a
    // supported OBS installation (no UnsupportedObs/Error clearing pending+marker).
    locks(&fx).env.running.clear();
    let ev = worker.handle(InstallCommand::RestartObs);
    let last = last_view(&ev);
    assert_eq!(last.pending, None);
    assert_eq!(last.state, PluginInstallState::Missing);
    assert!(!target.exists());
    assert!(!marker_exists(&fx));
    assert_success_notice(&ev, "Removed the OBS plugin");
    assert!(locks(&fx).helper_calls.is_empty());

    // Access denied without any OBS folder: keeps pending + marker in NeedsElevation.
    let fx2 = Fixture::new("w-restart-uninstall-no-obs-denied");
    locks(&fx2).env.running = vec![RunningObs {
        pid: 901,
        exe_path: None,
        command_line: None,
    }];
    let target2 = fx2.regular_target();
    write_file(&target2.join("obs-music-manager.dll"), b"NEW-DLL");
    let fs = Arc::new(FaultFs::new().with_deny_remove("obs-music-manager"));
    let mut worker2 = fx2.worker_with_fs(fs, None);
    let _ = worker2.startup();
    let _ = worker2.handle(InstallCommand::Context(fx2.ctx(true, true, false)));
    let ev = worker2.handle(InstallCommand::Uninstall);
    assert_eq!(last_view(&ev).pending, Some(PendingPluginAction::Uninstall));
    locks(&fx2).env.running.clear();
    let ev = worker2.handle(InstallCommand::RestartObs);
    let last = last_view(&ev);
    assert_eq!(last.state, PluginInstallState::NeedsElevation);
    assert_eq!(last.pending, Some(PendingPluginAction::Uninstall));
    assert!(target2.exists());
    assert!(marker_exists(&fx2));
    assert!(last
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("Administrator permission is required"));
    assert!(locks(&fx2).helper_calls.is_empty());
}

#[test]
fn helper_optional_config_dir_argument_is_validated_and_used() {
    // 4th arg points at a different config dir than the helper's default env; staging under
    // that passed config dir is accepted, cleared there, and the helper log is written there.
    let fx = Fixture::new("helper-config-arg");
    let passed_config = fx.root.join("passed-config");
    std::fs::create_dir_all(&passed_config).unwrap();
    let passed_staging = staging_dir(&passed_config);
    make_payload(&passed_staging, "PASSED-DLL", "PASSED-L", "PASSED-R");
    let env = helper_env_for(&fx, &fx.versions);
    assert_ne!(env.config_dir, passed_config);

    let args = vec![
        "upgrade".to_string(),
        fx.user_path_str(),
        passed_staging.to_string_lossy().into_owned(),
        passed_config.to_string_lossy().into_owned(),
    ];
    let plan = plan_helper(&args, &env, &RealFs).expect("4-arg helper accepted");
    assert_eq!(plan.op, PendingPluginAction::Upgrade);
    assert_eq!(plan.payload_dir, passed_staging);
    assert_eq!(plan.config_dir, passed_config);
    assert_eq!(helper_main(&args, &env, &RealFs, 801, true), HELPER_EXIT_OK);
    let target = fx.portable_target();
    assert_eq!(
        read_file(&target.join("obs-music-manager.dll")),
        "PASSED-DLL"
    );
    assert!(!staging_root(&passed_config).exists());
    let log_text = read_file(&passed_config.join("plugin-helper.log"));
    assert!(log_text.contains("ok: upgrade"), "{log_text}");
    assert!(!fx.config_dir.join("plugin-helper.log").exists());

    // 3-arg form still works with the helper's default config dir.
    let fx3 = Fixture::new("helper-config-arg-3");
    let env3 = helper_env_for(&fx3, &fx3.versions);
    let args3 = helper_args("install", &fx3.obs_root, &fx3.payload_dir);
    let plan3 = plan_helper(&args3, &env3, &RealFs).unwrap();
    assert_eq!(plan3.config_dir, env3.config_dir);
    assert_eq!(
        helper_main(&args3, &env3, &RealFs, 802, false),
        HELPER_EXIT_OK
    );

    // Not-yet-existing absolute config dir is allowed (log dir gets created).
    let fx4 = Fixture::new("helper-config-arg-new");
    let env4 = helper_env_for(&fx4, &fx4.versions);
    let new_config = fx4.root.join("new-config-dir");
    assert!(!new_config.exists());
    let args4 = vec![
        "install".to_string(),
        fx4.user_path_str(),
        fx4.payload_dir.to_string_lossy().into_owned(),
        new_config.to_string_lossy().into_owned(),
    ];
    let plan4 = plan_helper(&args4, &env4, &RealFs).unwrap();
    assert_eq!(plan4.config_dir, new_config);
    assert_eq!(
        helper_main(&args4, &env4, &RealFs, 803, true),
        HELPER_EXIT_OK
    );
    assert!(new_config.join("plugin-helper.log").exists());

    // Staging for a different plugin version under the passed config dir is rejected.
    let fx5 = Fixture::new("helper-config-arg-wrong-stage");
    let passed_config5 = fx5.root.join("passed-config-5");
    let wrong_stage = passed_config5.join("plugin-staging").join("9.9.9");
    make_payload(&wrong_stage, "E", "E", "E");
    let env5 = helper_env_for(&fx5, &fx5.versions);
    let bad_args = vec![
        "install".to_string(),
        fx5.user_path_str(),
        wrong_stage.to_string_lossy().into_owned(),
        passed_config5.to_string_lossy().into_owned(),
    ];
    let err = plan_helper(&bad_args, &env5, &RealFs).unwrap_err();
    assert_eq!(err.code, HELPER_EXIT_INVALID);
    assert!(err.message.contains("not the app-owned"), "{}", err.message);

    // Bad config-dir arguments: relative, contains '..', reparse, not a folder.
    let fx6 = Fixture::new("helper-config-arg-bad");
    let env6 = helper_env_for(&fx6, &fx6.versions);
    let base_args = helper_args("install", &fx6.obs_root, &fx6.payload_dir);
    for (bad_cfg, needle) in [
        ("relative-config".to_string(), "absolute normalized"),
        (
            format!("{}\\..\\config", fx6.config_dir.display()),
            "absolute normalized",
        ),
    ] {
        let mut args = base_args.clone();
        args.push(bad_cfg);
        let err = plan_helper(&args, &env6, &RealFs).unwrap_err();
        assert_eq!(err.code, HELPER_EXIT_INVALID);
        assert!(
            err.message.contains(needle) && err.message.contains("config-dir"),
            "{}",
            err.message
        );
    }
    let reparse_fs = FaultFs::new().with_reparse("\\config-dir-reparse");
    let reparse_cfg = fx6.root.join("config-dir-reparse");
    std::fs::create_dir_all(&reparse_cfg).unwrap();
    let mut args_reparse = base_args.clone();
    args_reparse.push(reparse_cfg.to_string_lossy().into_owned());
    let err = plan_helper(&args_reparse, &env6, &reparse_fs).unwrap_err();
    assert_eq!(err.code, HELPER_EXIT_INVALID);
    assert!(err.message.contains("reparse"), "{}", err.message);

    let cfg_file = fx6.root.join("config-it-is-a-file");
    write_file(&cfg_file, b"x");
    let mut args_file = base_args;
    args_file.push(cfg_file.to_string_lossy().into_owned());
    let err = plan_helper(&args_file, &env6, &RealFs).unwrap_err();
    assert_eq!(err.code, HELPER_EXIT_INVALID);
    assert!(err.message.contains("not a folder"), "{}", err.message);
}

#[test]
fn format_helper_params_builds_four_quoted_arguments() {
    let params = format_helper_params(
        "uninstall",
        Path::new(r"C:\Program Files\obs studio"),
        Path::new(r"C:\app dir\plugin"),
        Path::new(r"C:\app dir\config"),
    );
    assert_eq!(
        params,
        r#"--plugin-helper uninstall "C:\Program Files\obs studio" "C:\app dir\plugin" "C:\app dir\config""#
    );
}

#[test]
fn format_helper_params_escapes_trailing_backslashes() {
    let params = format_helper_params(
        "install",
        Path::new(r"C:\Program Files\obs studio\"),
        Path::new(r"C:\app\plugin"),
        Path::new(r"C:\cfg\"),
    );
    assert_eq!(
        params,
        r#"--plugin-helper install "C:\Program Files\obs studio\\" "C:\app\plugin" "C:\cfg\\""#
    );

    let root_and_spaces = format_helper_params(
        "uninstall",
        Path::new(r"C:\"),
        Path::new(r"C:\app\plugin\"),
        Path::new(r"C:\foo bar\"),
    );
    assert_eq!(
        root_and_spaces,
        r#"--plugin-helper uninstall "C:\\" "C:\app\plugin\\" "C:\foo bar\\""#
    );
}

#[test]
fn duplicate_install_commands_queued_during_operation_are_dropped() {
    let fx = Fixture::new("dedupe-install");
    let cmd = format!("\"{}\" --portable", fx.obs_exe.display());
    fx.set_running(505, Some(&cmd));
    let gate = Arc::new(AtomicBool::new(false));
    locks(&fx).wait_gate = Some(gate.clone());
    let (handle, events) = spawn_with(
        fx.config_dir.clone(),
        fx.app_exe.clone(),
        Some(fx.user_path_str()),
        fx.mock.clone(),
        fx.fs.clone(),
    );
    let _ = recv_events_until(&events, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });
    handle.update_context(fx.ctx(true, false, false));
    handle.send(InstallCommand::InstallOrUpdate);

    // Wait until the first explicit action is blocked in the graceful-close wait.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if !locks(&fx).wait_calls.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "worker never reached the close wait"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // Queue a duplicate InstallOrUpdate plus a Context update while the first is in flight.
    handle.send(InstallCommand::InstallOrUpdate);
    handle.update_context(fx.ctx_link(PluginLinkState::Connected, Some("0.1.0"), Some(1)));
    gate.store(true, Ordering::SeqCst);

    // The duplicate is dropped; the Context update is applied after the first action.
    let ev = recv_events_until(&events, |all| {
        all.iter()
            .any(|e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::Current))
    });
    let install_notices = notice_events(&ev)
        .into_iter()
        .filter(|(level, msg)| {
            *level == NoticeLevel::Success && msg.contains("Installed OBS plugin")
        })
        .count();
    assert_eq!(install_notices, 1, "duplicate install must not run twice");
    assert!(
        !notice_events(&ev)
            .iter()
            .any(|(_, msg)| msg.contains("already installed and up to date")),
        "no spurious second-action toast"
    );
    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![505], "OBS closed only once");
    assert_eq!(state.launch_calls.len(), 1, "OBS relaunched only once");
    assert!(state.helper_calls.is_empty());
    drop(state);
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    assert!(!marker_exists(&fx));
    assert_eq!(last_view(&ev).pending, None);
    assert_eq!(last_view(&ev).state, PluginInstallState::Current);
    assert!(handle.shutdown(std::time::Duration::from_secs(2)));
}

#[test]
fn duplicate_restart_commands_queued_during_operation_are_dropped() {
    let fx = Fixture::new("dedupe-restart");
    let cmd = format!("\"{}\" --portable", fx.obs_exe.display());
    fx.set_running(707, Some(&cmd));
    let gate = Arc::new(AtomicBool::new(false));
    locks(&fx).wait_gate = Some(gate.clone());
    let (handle, events) = spawn_with(
        fx.config_dir.clone(),
        fx.app_exe.clone(),
        Some(fx.user_path_str()),
        fx.mock.clone(),
        fx.fs.clone(),
    );
    let _ = recv_events_until(&events, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });

    // Stage a pending install while OBS is streaming, then make it idle + connected.
    handle.update_context(fx.ctx(true, true, false));
    handle.send(InstallCommand::InstallOrUpdate);
    let _ = recv_events_until(&events, |all| {
        all.iter().any(
            |e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::UpdateDeferred),
        )
    });
    handle.update_context(fx.ctx(true, false, false));
    handle.send(InstallCommand::RestartObs);

    // Wait until the explicit restart is blocked in the graceful-close wait.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if locks(&fx).wait_calls.iter().any(|(pid, _)| *pid == 707) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "worker never reached the close wait"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // Queue a duplicate RestartObs plus a Context update while the restart is in flight.
    handle.send(InstallCommand::RestartObs);
    handle.update_context(fx.ctx_link(PluginLinkState::Connected, Some("0.1.0"), Some(1)));
    gate.store(true, Ordering::SeqCst);

    let ev = recv_events_until(&events, |all| {
        all.iter()
            .any(|e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::Current))
    });
    let notices = notice_events(&ev);
    assert_eq!(
        notices
            .iter()
            .filter(|(level, msg)| {
                *level == NoticeLevel::Success && msg.contains("and restarted OBS")
            })
            .count(),
        1,
        "restart must complete once"
    );
    assert!(
        !notices
            .iter()
            .any(|(_, msg)| msg.contains("No plugin change is pending")),
        "duplicate RestartObs must not emit the no-pending toast: {notices:?}"
    );
    let state = locks(&fx);
    assert_eq!(state.close_calls, vec![707], "OBS closed only once");
    assert_eq!(state.launch_calls.len(), 1, "OBS relaunched only once");
    assert!(state.helper_calls.is_empty());
    drop(state);
    assert_eq!(
        read_file(&fx.portable_target().join("obs-music-manager.dll")),
        "NEW-DLL"
    );
    assert!(!marker_exists(&fx));
    assert_eq!(last_view(&ev).pending, None);
    assert_eq!(last_view(&ev).state, PluginInstallState::Current);
    assert!(handle.shutdown(std::time::Duration::from_secs(2)));
}

#[test]
fn view_targets_always_include_regular_programdata_store() {
    let fx = Fixture::new("view-regular-target");
    // No OBS discovered at all (no user path, no registry/default/running).
    let mut worker = fx.worker(None);
    let ev = worker.startup();
    let v = last_view(&ev);
    assert!(v.obs.is_empty());
    assert_eq!(v.targets.len(), 1);
    assert_eq!(v.targets[0].path, fx.regular_target());
    assert!(!v.targets[0].present);
    assert_eq!(v.targets[0].spoken_version, None);

    // Leftover files in the ProgramData store make it present even without discovered OBS.
    write_file(
        &fx.regular_target().join("obs-music-manager.dll"),
        b"LEFTOVER",
    );
    let ev = worker.handle(InstallCommand::Scan);
    let v = last_view(&ev);
    assert_eq!(v.targets.len(), 1);
    assert_eq!(v.targets[0].path, fx.regular_target());
    assert!(v.targets[0].present);
    assert_eq!(v.targets[0].spoken_version, None);

    // Removing the DLL flips present back to false on the next scan.
    std::fs::remove_file(fx.regular_target().join("obs-music-manager.dll")).unwrap();
    let ev = worker.handle(InstallCommand::Scan);
    let v = last_view(&ev);
    assert_eq!(v.targets.len(), 1);
    assert_eq!(v.targets[0].path, fx.regular_target());
    assert!(!v.targets[0].present);

    // A regular discovered OBS dedupes with the always-present regular target (not duplicated).
    let fx2 = Fixture::new("view-regular-dedupe");
    let reg_root = fx2.program_files.join("obs-studio");
    let reg_exe = make_obs_installed(&reg_root);
    locks(&fx2)
        .versions
        .insert(key(&reg_exe), "33.0.3".to_string());
    locks(&fx2).env.default_exe = Some(reg_exe);
    let mut worker2 = fx2.worker(None);
    let ev = worker2.startup();
    let v = last_view(&ev);
    assert_eq!(v.obs.len(), 1);
    assert_eq!(v.targets.len(), 1);
    assert_eq!(v.targets[0].path, fx2.regular_target());
}

#[test]
fn absolutize_config_dir_normalizes_relative_and_parent_paths() {
    let cwd = std::env::current_dir().unwrap();
    let relative = absolutize_config_dir(PathBuf::from("relative-cfg"));
    assert!(relative.is_absolute());
    assert_eq!(relative, absolutize_config_dir(cwd.join("relative-cfg")));

    let with_parent = absolutize_config_dir(cwd.join("a").join("..").join("cfg"));
    assert_eq!(with_parent, absolutize_config_dir(cwd.join("cfg")));
    assert!(!with_parent
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir)));
    assert!(!with_parent
        .components()
        .any(|c| matches!(c, std::path::Component::CurDir)));

    let fixed = cwd.join("fixed-config");
    assert_eq!(absolutize_config_dir(fixed.clone()), fixed);

    // Relative with parent components resolves against the current directory cleanly.
    let rel_parent = absolutize_config_dir(PathBuf::from(r"rel-a\..\rel-cfg"));
    assert!(rel_parent.is_absolute());
    assert_eq!(rel_parent, cwd.join("rel-cfg"));
}

#[test]
fn health_tick_while_obs_closed_runs_only_the_cheap_process_check() {
    let fx = Fixture::new("w-health-closed");
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    let root_before = list_names(&fx.root);

    let disc_before = locks(&fx).discovery_calls;
    let cheap_before = locks(&fx).cheap_running_checks;
    let is_file_before = fx.fs.is_file_calls();
    for _ in 0..4 {
        let ev = worker.on_health_tick();
        assert!(ev.is_empty(), "closed OBS must emit no events");
    }
    let state = locks(&fx);
    assert_eq!(
        state.discovery_calls, disc_before,
        "closed OBS must not trigger discovery"
    );
    assert_eq!(
        state.cheap_running_checks,
        cheap_before + 4,
        "each closed tick must use the cheap OBS-running check"
    );
    drop(state);
    assert_eq!(
        fx.fs.is_file_calls(),
        is_file_before,
        "closed OBS must not probe plugin view files"
    );
    assert_eq!(list_names(&fx.root), root_before);
    assert!(!fx.portable_target().exists());
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(!marker_exists(&fx));

    // A plugin file appearing while OBS is closed is not probed/emitted until OBS opens.
    write_file(&fx.portable_target().join(OBS_DLL), b"USER-DLL");
    let is_file_after_manual = fx.fs.is_file_calls();
    assert!(worker.on_health_tick().is_empty());
    assert_eq!(locks(&fx).discovery_calls, disc_before);
    assert_eq!(fx.fs.is_file_calls(), is_file_after_manual);
}

#[test]
fn health_tick_detects_obs_start_and_plugin_dll_changes_without_repeats() {
    let fx = Fixture::new("w-health-running");
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert_eq!(last_view(&ev).obs.len(), 1);
    assert!(!last_view(&ev).obs[0].running);

    // OBS starts: first running tick refreshes discovery and emits the updated view.
    fx.set_running(555, Some("\"obs64.exe\" --portable"));
    let disc_before = locks(&fx).discovery_calls;
    let cheap_before = locks(&fx).cheap_running_checks;
    let ev = worker.on_health_tick();
    assert!(locks(&fx).discovery_calls > disc_before);
    assert!(locks(&fx).cheap_running_checks > cheap_before);
    let views = view_events(&ev);
    assert_eq!(views.len(), 1, "OBS start must emit one updated view");
    let v = &views[0];
    assert_eq!(v.state, PluginInstallState::Missing);
    assert_eq!(v.obs.len(), 1);
    assert!(v.obs[0].running);
    assert_eq!(v.obs[0].source, "running");

    // Plugin DLL appears in the target while OBS keeps running: no rescan, view refreshed
    // from target file presence -> NoHandshake.
    write_file(&fx.portable_target().join(OBS_DLL), b"USER-DLL");
    let disc_before = locks(&fx).discovery_calls;
    let is_file_before = fx.fs.is_file_calls();
    let ev = worker.on_health_tick();
    assert_eq!(
        locks(&fx).discovery_calls,
        disc_before,
        "continuous running uses target file presence, not discovery"
    );
    assert!(fx.fs.is_file_calls() > is_file_before);
    assert_eq!(view_events(&ev).len(), 1);
    let v = last_view(&ev);
    assert_eq!(v.state, PluginInstallState::NoHandshake);
    let active = v
        .targets
        .iter()
        .find(|t| t.path == fx.portable_target())
        .expect("portable target listed");
    assert!(active.present);

    // Unchanged state produces no repeated View events (3 idle ticks).
    let disc_before = locks(&fx).discovery_calls;
    let cheap_before = locks(&fx).cheap_running_checks;
    for _ in 0..3 {
        let ev = worker.on_health_tick();
        assert!(
            view_events(&ev).is_empty(),
            "unchanged state must not re-emit a View"
        );
        assert!(log_events(&ev).is_empty());
        assert!(notice_events(&ev).is_empty());
    }
    assert_eq!(locks(&fx).discovery_calls, disc_before);
    assert_eq!(locks(&fx).cheap_running_checks, cheap_before + 3);

    // Plugin DLL removed while OBS is running: view flips back to Missing once.
    std::fs::remove_file(fx.portable_target().join(OBS_DLL)).unwrap();
    let ev = worker.on_health_tick();
    assert_eq!(view_events(&ev).len(), 1);
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);
    assert!(worker.on_health_tick().is_empty());

    // OBS closes: one transition tick clears running flags and emits the changed view, then
    // further closed ticks are silent and do no discovery/file probes.
    locks(&fx).env.running.clear();
    let disc_before = locks(&fx).discovery_calls;
    let ev = worker.on_health_tick();
    assert!(locks(&fx).discovery_calls > disc_before);
    let views = view_events(&ev);
    assert_eq!(views.len(), 1);
    assert!(!views[0].obs[0].running);

    let disc_after = locks(&fx).discovery_calls;
    let is_file_after = fx.fs.is_file_calls();
    assert!(worker.on_health_tick().is_empty());
    assert_eq!(locks(&fx).discovery_calls, disc_after);
    assert_eq!(fx.fs.is_file_calls(), is_file_after);
}

#[test]
fn health_tick_is_read_only_and_never_installs_restarts_or_elevates() {
    let fx = Fixture::new("w-health-readonly");
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);

    fx.set_running(321, Some("\"obs64.exe\" --portable"));
    let ev = worker.on_health_tick();
    assert_eq!(view_events(&ev).len(), 1);
    assert_eq!(last_view(&ev).state, PluginInstallState::Missing);

    // Simulate the plugin file appearing externally while OBS is open (e.g. manual copy).
    let target = fx.portable_target();
    write_file(&target.join(OBS_DLL), b"USER-DLL");
    let ev = worker.on_health_tick();
    assert_eq!(last_view(&ev).state, PluginInstallState::NoHandshake);
    assert!(notice_events(&ev).is_empty());
    assert!(log_events(&ev).is_empty());
    for _ in 0..3 {
        let _ = worker.on_health_tick();
    }

    // No staged payload, pending marker, backup, helper/UAC, close or relaunch happened.
    assert!(!staging_root(&fx.config_dir).exists());
    assert!(
        !fx.config_dir.exists(),
        "health ticks must not write config"
    );
    assert!(!marker_exists(&fx));
    let state = locks(&fx);
    assert!(state.helper_calls.is_empty());
    assert!(state.close_calls.is_empty());
    assert!(state.wait_calls.is_empty());
    assert!(state.launch_calls.is_empty());
    drop(state);

    // The user's plugin file and the bundled payload were not modified.
    assert_eq!(read_file(&target.join(OBS_DLL)), "USER-DLL");
    assert_eq!(
        list_names(&target),
        vec![OBS_DLL],
        "health ticks must not copy LICENSE/README into the target"
    );
    assert_eq!(read_file(&fx.payload_dir.join(OBS_DLL)), "NEW-DLL");
    assert_eq!(read_file(&fx.payload_dir.join("LICENSE")), "NEW-LICENSE");
    assert_eq!(read_file(&fx.payload_dir.join("README.txt")), "NEW-README");
}

#[test]
fn scan_updates_obs_running_tracking_so_next_health_tick_skips_discovery() {
    let fx = Fixture::new("w-scan-health-tracking");
    let mut worker = fx.worker_user();
    let _ = worker.startup();

    fx.set_running(731, Some("\"obs64.exe\" --portable"));
    let disc_before = locks(&fx).discovery_calls;
    let ev = worker.handle(InstallCommand::Scan);
    assert!(locks(&fx).discovery_calls > disc_before);
    assert!(last_view(&ev).obs.iter().any(|o| o.running));
    let disc_after_scan = locks(&fx).discovery_calls;

    // OBS kept running: the scan already updated health tracking, so the next tick
    // performs no redundant discovery and emits nothing.
    let ev = worker.on_health_tick();
    assert_eq!(
        locks(&fx).discovery_calls,
        disc_after_scan,
        "health tick should reuse the scan's discovery state"
    );
    assert!(view_events(&ev).is_empty());

    // The closed transition still refreshes once and clears running flags.
    locks(&fx).env.running.clear();
    let ev = worker.on_health_tick();
    assert!(locks(&fx).discovery_calls > disc_after_scan);
    let views = view_events(&ev);
    assert_eq!(views.len(), 1);
    assert!(!views[0].obs[0].running);
}

#[test]
fn health_tick_keeps_link_context_updates_immediate_and_unclobbered() {
    let fx = Fixture::new("w-health-context");
    // Plugin files present so the handshake state drives the view.
    write_file(&fx.portable_target().join(OBS_DLL), b"USER-DLL");
    fx.set_running(444, Some("\"obs64.exe\" --portable"));
    let mut worker = fx.worker_user();
    let ev = worker.startup();
    assert_eq!(last_view(&ev).state, PluginInstallState::NoHandshake);

    // Startup seeded health tracking from discovery: the first running tick needs no rescan.
    let disc_before = locks(&fx).discovery_calls;
    assert!(worker.on_health_tick().is_empty());
    assert_eq!(locks(&fx).discovery_calls, disc_before);

    // Link context updates push their view immediately.
    let ev = worker.handle(InstallCommand::Context(fx.ctx_link(
        PluginLinkState::Connected,
        Some("0.1.0"),
        Some(1),
    )));
    let views = view_events(&ev);
    assert_eq!(views.len(), 1, "Context must emit a View immediately");
    assert_eq!(last_view(&ev).state, PluginInstallState::Current);

    // The periodic tick after the context update does not re-emit or clobber it.
    let ev = worker.on_health_tick();
    assert!(view_events(&ev).is_empty());
    assert_eq!(worker.test_view().state, PluginInstallState::Current);

    // Incompatible/protocol-mismatch context stays visible across health ticks.
    let ev = worker.handle(InstallCommand::Context(fx.ctx_link(
        PluginLinkState::Incompatible,
        Some("0.1.0"),
        Some(2),
    )));
    assert_eq!(view_events(&ev).len(), 1);
    assert_eq!(last_view(&ev).state, PluginInstallState::Incompatible);
    assert!(worker.on_health_tick().is_empty());
    assert_eq!(worker.test_view().state, PluginInstallState::Incompatible);

    // Dropping the link back to Listening pushes immediately and returns to NoHandshake.
    let ev = worker.handle(InstallCommand::Context(fx.ctx_link(
        PluginLinkState::Listening,
        None,
        None,
    )));
    let views = view_events(&ev);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].state, PluginInstallState::NoHandshake);
    assert!(worker.on_health_tick().is_empty());
}

#[test]
fn spawn_with_absolutizes_config_dir_for_staging_and_marker() {
    let fx = Fixture::new("abs-spawn-config");
    let normalized = fx.root.join("normalized-config");
    let raw_with_parent = fx
        .root
        .join("placeholder")
        .join("..")
        .join("normalized-config");
    assert!(raw_with_parent.to_string_lossy().contains(".."));
    fx.set_running(812, Some("\"obs64.exe\" --portable"));
    let (handle, events) = spawn_with(
        raw_with_parent,
        fx.app_exe.clone(),
        Some(fx.user_path_str()),
        fx.mock.clone(),
        fx.fs.clone(),
    );
    let _ = recv_events_until(&events, |all| {
        all.iter().any(|e| matches!(e, InstallEvent::View(_)))
    });
    handle.update_context(fx.ctx(true, true, false));
    handle.send(InstallCommand::InstallOrUpdate);
    let _ = recv_events_until(&events, |all| {
        all.iter().any(
            |e| matches!(e, InstallEvent::View(v) if v.state == PluginInstallState::UpdateDeferred),
        )
    });
    // Staging and marker were written under the normalized absolute config dir.
    assert!(staging_dir(&normalized)
        .join("obs-music-manager.dll")
        .exists());
    assert!(pending_marker_path(&normalized).exists());
    assert!(!fx.root.join("placeholder").exists());
    assert!(handle.shutdown(std::time::Duration::from_secs(2)));
}
