//! Early `--plugin-helper <install|upgrade|uninstall> <obs-folder> <payload-dir>` dispatch.
//!
//! The helper runs elevated (UAC) and re-validates every argument itself: fixed operation
//! enum, validated OBS folder with OBS 33+, payload folder restricted to the app-owned
//! `plugin\` folder beside the exe or the app staging folder for this exact version, and
//! targets strictly inside the allowed ProgramData plugin store or `<obs folder>\plugins`.
//! No hash checks are performed.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::api::PendingPluginAction;
use crate::plugin::install::apply::{self, ApplyError};
use crate::plugin::install::discover::{
    classify_obs, discover, has_reparse_component, legacy_items, payload_dir_for_app,
    plugin_target_dir, resolve_obs_location, staging_dir, DiscoveryInput, LegacyItem,
};
use crate::plugin::install::payload;
use crate::plugin::install::platform::{
    self, default_config_dir, FileSystem, LayoutEnv, Platform, RealFs,
};
use crate::plugin::PLUGIN_VERSION;

pub(crate) const HELPER_EXIT_OK: i32 = 0;
pub(crate) const HELPER_EXIT_INVALID: i32 = 2;
pub(crate) const HELPER_EXIT_IO: i32 = 3;

pub(crate) type VersionFn = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

pub(crate) struct HelperEnv {
    pub app_exe: PathBuf,
    pub config_dir: PathBuf,
    pub layout: LayoutEnv,
    pub legacy_roots: Vec<PathBuf>,
    pub version_of: VersionFn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HelperError {
    pub code: i32,
    pub message: String,
}

impl HelperError {
    fn invalid(message: impl Into<String>) -> Self {
        HelperError {
            code: HELPER_EXIT_INVALID,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HelperPlan {
    pub op: PendingPluginAction,
    pub op_arg: &'static str,
    pub obs_root: PathBuf,
    pub target: PathBuf,
    pub legacy: Vec<LegacyItem>,
    pub payload_dir: PathBuf,
    /// Effective config directory (optional 4th CLI argument, or the helper's default).
    pub config_dir: PathBuf,
}

/// Validates an optional explicit config directory argument (`--plugin-helper ... [config-dir]`):
/// absolute, no `..`, no symlink/reparse components. A not-yet-existing directory is allowed
/// (the helper creates its log there); an existing path must be a folder and is canonicalized.
fn validate_config_dir_arg(raw: &str, fs: &dyn FileSystem) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("missing config-dir argument".to_string());
    }
    let path = Path::new(raw);
    if !path.is_absolute() || reject_parent_components(path) {
        return Err(format!(
            "config-dir must be an absolute normalized path: {raw}"
        ));
    }
    if has_reparse_component(fs, path) {
        return Err(format!(
            "config-dir must not go through a symlink or reparse point: {raw}"
        ));
    }
    if fs.exists(path) {
        if !fs.is_dir(path) {
            return Err(format!("config-dir is not a folder: {raw}"));
        }
        fs.canonicalize(path)
            .map_err(|_| format!("config-dir could not be resolved: {raw}"))
    } else {
        Ok(path.to_path_buf())
    }
}

fn reject_parent_components(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn path_inside(child: &Path, root: &Path) -> bool {
    let child_key = crate::plugin::install::discover::path_key(child);
    let root_key = crate::plugin::install::discover::path_key(root);
    child_key == root_key || child_key.starts_with(&format!("{root_key}\\"))
}

/// Validates helper arguments and computes the exact target, legacy cleanup paths and payload
/// folder. Never performs any filesystem writes.
pub(crate) fn plan_helper(
    args: &[String],
    env: &HelperEnv,
    fs: &dyn FileSystem,
) -> Result<HelperPlan, HelperError> {
    if args.len() != 3 && args.len() != 4 {
        return Err(HelperError::invalid(
            "expected exactly: --plugin-helper <install|upgrade|uninstall> <obs-folder> <payload-dir> [config-dir]",
        ));
    }
    let (op_arg, op) = match args[0].as_str() {
        "install" => ("install", PendingPluginAction::Install),
        "upgrade" => ("upgrade", PendingPluginAction::Upgrade),
        "uninstall" => ("uninstall", PendingPluginAction::Uninstall),
        other => {
            return Err(HelperError::invalid(format!(
                "unknown helper operation \"{other}\" (expected install, upgrade or uninstall)"
            )))
        }
    };

    // --- OBS folder -----------------------------------------------------
    let obs_arg = args[1].trim();
    if obs_arg.is_empty() {
        return Err(HelperError::invalid("missing OBS folder argument"));
    }
    let obs_path = Path::new(obs_arg);
    if !obs_path.is_absolute() || reject_parent_components(obs_path) {
        return Err(HelperError::invalid(format!(
            "OBS folder must be an absolute normalized path: {obs_arg}"
        )));
    }
    let version_of = &*env.version_of;
    let resolved = resolve_obs_location(obs_path, fs, version_of)
        .map_err(|e| HelperError::invalid(e.message()))?;
    if !resolved.supported {
        return Err(HelperError::invalid(format!(
            "OBS {} is not supported; the plugin requires OBS {} or newer",
            resolved.version,
            crate::plugin::install::discover::OBS_MIN_MAJOR
        )));
    }

    // --- Target + allowed root -----------------------------------------
    let kind = classify_obs(&resolved.exe_path, &env.layout);
    let target = plugin_target_dir(kind, &resolved.root, &env.layout.program_data);
    let allowed_root = match kind {
        crate::api::ObsKind::Regular => env.layout.program_data.join("obs-studio").join("plugins"),
        crate::api::ObsKind::Portable => resolved.root.join("plugins"),
    };
    if !path_inside(&target, &allowed_root) {
        return Err(HelperError::invalid(format!(
            "resolved plugin target {} is outside the allowed root {}",
            target.display(),
            allowed_root.display()
        )));
    }
    if has_reparse_component(fs, &allowed_root) || has_reparse_component(fs, &target) {
        return Err(HelperError::invalid(format!(
            "plugin target path must not go through a symlink or reparse point: {}",
            target.display()
        )));
    }

    // --- Optional explicit config directory -----------------------------
    // The elevated helper may not inherit OMM_CONFIG_DIR, so the app passes its config
    // directory explicitly as an optional 4th argument; the 3-argument form keeps the
    // helper's default (`OMM_CONFIG_DIR` or `<exe dir>/config`).
    let config_dir = match args.get(3) {
        Some(raw) => validate_config_dir_arg(raw.trim(), fs).map_err(HelperError::invalid)?,
        None => env.config_dir.clone(),
    };

    // --- Payload folder -------------------------------------------------
    let payload_arg = args[2].trim();
    let canonical_payload = if op == PendingPluginAction::Uninstall {
        // Uninstall never uses the payload: the payload folder may be missing or broken in a
        // damaged app distribution. The CLI contract still carries the argument; ignore it and
        // keep only the root/target validation above.
        if payload_arg.is_empty() {
            PathBuf::new()
        } else {
            let payload_path = Path::new(payload_arg);
            if payload_path.is_absolute()
                && !reject_parent_components(payload_path)
                && !has_reparse_component(fs, payload_path)
            {
                fs.canonicalize(payload_path)
                    .unwrap_or_else(|_| payload_path.to_path_buf())
            } else {
                PathBuf::new()
            }
        }
    } else {
        if payload_arg.is_empty() {
            return Err(HelperError::invalid("missing payload folder argument"));
        }
        let payload_path = Path::new(payload_arg);
        if !payload_path.is_absolute() || reject_parent_components(payload_path) {
            return Err(HelperError::invalid(format!(
                "payload folder must be an absolute normalized path: {payload_arg}"
            )));
        }
        if has_reparse_component(fs, payload_path) {
            return Err(HelperError::invalid(format!(
                "payload folder must not go through a symlink or reparse point: {payload_arg}"
            )));
        }
        let canonical_payload = fs.canonicalize(payload_path).map_err(|_| {
            HelperError::invalid(format!("payload folder does not exist: {payload_arg}"))
        })?;

        let app_payload = payload_dir_for_app(&env.app_exe);
        let allowed_app_payload = fs.canonicalize(&app_payload).ok();
        let staging = staging_dir(&config_dir);
        let allowed_staging = fs.canonicalize(&staging).ok();
        let matches = |allowed: &Option<PathBuf>| -> bool {
            allowed
                .as_ref()
                .map(|a| {
                    crate::plugin::install::discover::path_key(a)
                        == crate::plugin::install::discover::path_key(&canonical_payload)
                })
                .unwrap_or(false)
        };
        if !matches(&allowed_app_payload) && !matches(&allowed_staging) {
            return Err(HelperError::invalid(format!(
                "payload folder {} is not the app-owned plugin payload or staging copy for version {PLUGIN_VERSION}",
                canonical_payload.display()
            )));
        }
        payload::validate_payload_dir(fs, &canonical_payload).map_err(HelperError::invalid)?;
        canonical_payload
    };

    let mut roots = env.legacy_roots.clone();
    roots.push(resolved.root.clone());
    let legacy = legacy_items(&env.layout, &roots);

    Ok(HelperPlan {
        op,
        op_arg,
        obs_root: resolved.root,
        target,
        legacy,
        payload_dir: canonical_payload,
        config_dir,
    })
}

pub(crate) fn execute_plan(
    plan: &HelperPlan,
    fs: &dyn FileSystem,
    now_ms: u64,
) -> Result<(), ApplyError> {
    match plan.op {
        PendingPluginAction::Install | PendingPluginAction::Upgrade => {
            apply::apply_install(
                fs,
                &plan.payload_dir,
                &plan.target,
                &plan.config_dir,
                &plan.legacy,
                now_ms,
            )?;
            apply::verify_installed(fs, &plan.payload_dir, &plan.target).map_err(|message| {
                ApplyError::Io {
                    message,
                    backup: None,
                }
            })?;
            apply::verify_legacy_absent(fs, &plan.legacy).map_err(|message| ApplyError::Io {
                message,
                backup: None,
            })?;
            // Staging is cleared only after the installed files were verified.
            let staging = crate::plugin::install::discover::staging_root(&plan.config_dir);
            if fs.exists(&staging) {
                let _ = fs.remove_dir_all(&staging);
            }
            Ok(())
        }
        PendingPluginAction::Uninstall => {
            apply::apply_uninstall(fs, &plan.target, &plan.legacy, &plan.config_dir)?;
            apply::verify_uninstalled(fs, &plan.target, &plan.legacy).map_err(|message| {
                ApplyError::Io {
                    message,
                    backup: None,
                }
            })?;
            Ok(())
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Testable helper driver: returns the process exit code (0 ok, 2 validation, 3 IO).
pub(crate) fn helper_main(
    args: &[String],
    env: &HelperEnv,
    fs: &dyn FileSystem,
    now_ms: u64,
    log: bool,
) -> i32 {
    let joined = args.join(" ");
    // Log into the passed config dir when a valid 4th argument was supplied, else the default.
    let log_dir = match args.get(3) {
        Some(raw) => {
            validate_config_dir_arg(raw.trim(), fs).unwrap_or_else(|_| env.config_dir.clone())
        }
        None => env.config_dir.clone(),
    };
    let log_line = |line: String| {
        if log {
            platform::append_helper_log(&log_dir, &line);
        }
    };
    log_line(format!("start: {joined}"));
    let plan = match plan_helper(args, env, fs) {
        Ok(plan) => plan,
        Err(err) => {
            log_line(format!("validation failed ({}): {}", err.code, err.message));
            return err.code;
        }
    };
    match execute_plan(&plan, fs, now_ms) {
        Ok(()) => {
            let payload_text = if plan.payload_dir.as_os_str().is_empty() {
                "<none>".to_string()
            } else {
                plan.payload_dir.display().to_string()
            };
            log_line(format!(
                "ok: {} {} -> {} (OBS {})",
                plan.op_arg,
                payload_text,
                plan.target.display(),
                plan.obs_root.display()
            ));
            HELPER_EXIT_OK
        }
        Err(err) => {
            log_line(format!("io error: {}", err.message()));
            HELPER_EXIT_IO
        }
    }
}

fn real_helper_env() -> HelperEnv {
    let exe = std::env::current_exe().unwrap_or_default();
    let config_dir = default_config_dir(&exe);
    let platform = platform::RealPlatform::new(exe.clone());
    let env = platform.discovery_env();
    let input = DiscoveryInput {
        running: Vec::new(),
        registry_candidates: env.registry_candidates.clone(),
        default_exe: env.default_exe.clone(),
        layout: env.layout.clone(),
        user_path: None,
    };
    let fs = RealFs;
    let discovery = discover(&input, &fs, &|p: &Path| platform::read_exe_version(p));
    let legacy_roots = discovery.obs_roots();
    HelperEnv {
        app_exe: exe,
        config_dir,
        layout: discovery.layout,
        legacy_roots,
        version_of: Arc::new(|exe: &Path| platform::read_exe_version(exe)),
    }
}

/// Dispatches `--plugin-helper <op> <obs-folder> <payload-dir> [config-dir]` from the real
/// process arguments. Returns `Some(exit_code)` only when argv[1] is `--plugin-helper`.
pub(crate) fn helper_dispatch() -> Option<i32> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).map(|a| a == "--plugin-helper") != Some(true) {
        return None;
    }
    let helper_args: Vec<String> = args[2..]
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let env = real_helper_env();
    Some(helper_main(&helper_args, &env, &RealFs, now_millis(), true))
}
