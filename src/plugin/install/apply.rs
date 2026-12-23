//! Transactional plugin apply/upgrade/uninstall with per-operation backup and rollback.
//!
//! Ownership is by exact app-owned names only (`obs-music-manager.dll`, `LICENSE`,
//! `README.txt`, `obs-music-manager` folder, `obs-music-manager.dll` in legacy locations).
//! No other plugin files, OBS config or scenes are ever touched.

use std::io;
use std::path::{Path, PathBuf};

use crate::plugin::install::discover::{
    backup_root, staging_root, target_id, LegacyItem, OBS_DLL, PLUGIN_FILES,
};
use crate::plugin::install::payload;
use crate::plugin::install::platform::FileSystem;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ApplyError {
    /// Permission denied on an operation that the elevated helper may be able to perform.
    AccessDenied {
        path: PathBuf,
        message: String,
    },
    Io {
        message: String,
        backup: Option<PathBuf>,
    },
    Payload(String),
}

impl ApplyError {
    pub(crate) fn message(&self) -> String {
        match self {
            ApplyError::AccessDenied { message, .. }
            | ApplyError::Io { message, .. }
            | ApplyError::Payload(message) => message.clone(),
        }
    }

    pub(crate) fn is_access_denied(&self) -> bool {
        matches!(self, ApplyError::AccessDenied { .. })
    }
}

fn is_denied(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5)
}

fn map_io(action: &str, path: &Path, err: io::Error) -> ApplyError {
    let message = format!("{action} {}: {err}", path.display());
    if is_denied(&err) {
        ApplyError::AccessDenied {
            path: path.to_path_buf(),
            message,
        }
    } else {
        ApplyError::Io {
            message,
            backup: None,
        }
    }
}

fn is_cross_device(err: &io::Error) -> bool {
    err.raw_os_error() == Some(17)
}

/// Moves a regular file to the backup folder, falling back to copy+delete when the backup
/// folder lives on another volume (rename fails with ERROR_NOT_SAME_DEVICE).
fn move_to_backup(fs: &dyn FileSystem, src: &Path, dst: &Path) -> io::Result<()> {
    match fs.rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device(&err) => {
            fs.copy_file(src, dst)?;
            fs.remove_file(src)
        }
        Err(err) => Err(err),
    }
}

fn move_from_backup(fs: &dyn FileSystem, src: &Path, dst: &Path) -> io::Result<()> {
    match fs.rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device(&err) => {
            fs.copy_file(src, dst)?;
            fs.remove_file(src)
        }
        Err(err) => Err(err),
    }
}

fn unique_backup_dir(fs: &dyn FileSystem, config_dir: &Path, target: &Path, ts: u64) -> PathBuf {
    let root = backup_root(config_dir);
    let base = root.join(format!("backup-{}-{ts}", target_id(target)));
    if !fs.exists(&base) {
        return base;
    }
    for n in 1..1000u32 {
        let candidate = root.join(format!("backup-{}-{ts}-{n}", target_id(target)));
        if !fs.exists(&candidate) {
            return candidate;
        }
    }
    base
}

fn cleanup_created_target(fs: &dyn FileSystem, target: &Path, target_existed: bool) {
    if target_existed {
        return;
    }
    if let Ok(entries) = fs.read_dir(target) {
        if entries.is_empty() {
            let _ = fs.remove_dir_all(target);
        }
    }
}

fn remove_legacy_item(fs: &dyn FileSystem, item: &LegacyItem) -> Result<bool, ApplyError> {
    match item {
        LegacyItem::File(path) => {
            if !fs.exists(path) {
                return Ok(false);
            }
            if fs.is_dir(path) {
                fs.remove_dir_all(path)
                    .map_err(|e| map_io("remove legacy plugin folder", path, e))?;
            } else if fs.is_reparse(path) {
                fs.remove_dir_all(path)
                    .map_err(|e| map_io("remove legacy plugin link", path, e))?;
            } else {
                fs.remove_file(path)
                    .map_err(|e| map_io("remove legacy plugin file", path, e))?;
            }
            Ok(true)
        }
        LegacyItem::Dir(path) => {
            if !fs.exists(path) {
                return Ok(false);
            }
            fs.remove_dir_all(path)
                .map_err(|e| map_io("remove legacy plugin folder", path, e))?;
            Ok(true)
        }
    }
}

struct RollbackState<'a> {
    target: &'a Path,
    backup_dir: &'a Path,
    backed: &'a [&'static str],
    installed: &'a [&'static str],
    temps: &'a [PathBuf],
    target_existed: bool,
}

/// Restores the previous owned files from the backup, removes newly installed files and temps.
/// Returns `Some(backup_dir)` when rollback could not fully restore the previous state (the
/// backup folder is kept for manual recovery).
fn rollback(fs: &dyn FileSystem, state: &RollbackState<'_>) -> Option<PathBuf> {
    let mut failed = false;
    for name in state.installed.iter().rev() {
        let p = state.target.join(name);
        if fs.exists(&p) && fs.remove_file(&p).is_err() {
            failed = true;
        }
    }
    for name in state.backed.iter().rev() {
        let bak = state.backup_dir.join(name);
        if fs.exists(&bak) {
            let dst = state.target.join(name);
            if fs.exists(&dst) {
                let _ = fs.remove_file(&dst);
            }
            if move_from_backup(fs, &bak, &dst).is_err() {
                failed = true;
            }
        }
    }
    for tmp in state.temps {
        if fs.exists(tmp) {
            let _ = fs.remove_file(tmp);
        }
    }
    if failed {
        return Some(state.backup_dir.to_path_buf());
    }
    if fs.exists(state.backup_dir) && fs.remove_dir_all(state.backup_dir).is_err() {
        return Some(state.backup_dir.to_path_buf());
    }
    cleanup_created_target(fs, state.target, state.target_existed);
    None
}

fn attach_rollback(mut err: ApplyError, backup_kept: Option<PathBuf>) -> ApplyError {
    if let Some(backup) = backup_kept {
        let message = format!(
            "{} (rollback incomplete; previous plugin files are kept in {})",
            err.message(),
            backup.display()
        );
        err = match err {
            ApplyError::AccessDenied { path, .. } => ApplyError::AccessDenied { path, message },
            ApplyError::Io { .. } => ApplyError::Io {
                message,
                backup: Some(backup),
            },
            ApplyError::Payload(_) => ApplyError::Io {
                message,
                backup: Some(backup),
            },
        };
    }
    err
}

/// Installs or upgrades the plugin into `target` from a validated payload folder.
///
/// Steps: validate payload -> create target -> copy payload files to `*.tmp-<ts>` inside the
/// target (flushed/closed) -> move existing owned files to a backup folder -> move temps to
/// final names -> remove legacy owned duplicates -> delete the backup and staging folder.
/// Any failure restores the backup, removes temps/new partial files and reports an error.
pub(crate) fn apply_install(
    fs: &dyn FileSystem,
    payload_dir: &Path,
    target: &Path,
    config_dir: &Path,
    legacy: &[LegacyItem],
    ts: u64,
) -> Result<(), ApplyError> {
    payload::validate_payload_dir(fs, payload_dir).map_err(ApplyError::Payload)?;

    if fs.is_reparse(target) {
        return Err(ApplyError::Io {
            message: format!(
                "Refusing to modify a plugin target through a symlink or reparse point: {}",
                target.display()
            ),
            backup: None,
        });
    }
    if let Some(parent) = target.parent() {
        if !fs.exists(parent) {
            fs.create_dir_all(parent)
                .map_err(|e| map_io("create plugin folder", parent, e))?;
        }
    }
    let target_existed = fs.exists(target);
    if !target_existed {
        fs.create_dir_all(target)
            .map_err(|e| map_io("create plugin folder", target, e))?;
    } else if !fs.is_dir(target) {
        return Err(ApplyError::Io {
            message: format!("Plugin target is not a folder: {}", target.display()),
            backup: None,
        });
    }

    // 1. Copy payload files to temporary names inside the target.
    let mut temps: Vec<PathBuf> = Vec::with_capacity(PLUGIN_FILES.len());
    for name in PLUGIN_FILES {
        let tmp = target.join(format!("{name}.tmp-{ts}"));
        if let Err(err) = fs.copy_file(&payload_dir.join(name), &tmp) {
            let _ = fs.remove_file(&tmp);
            for created in &temps {
                let _ = fs.remove_file(created);
            }
            cleanup_created_target(fs, target, target_existed);
            return Err(map_io("copy plugin payload file", &tmp, err));
        }
        temps.push(tmp);
    }

    let backup_dir = unique_backup_dir(fs, config_dir, target, ts);
    let mut backed: Vec<&'static str> = Vec::new();
    let mut installed: Vec<&'static str> = Vec::new();

    // 2. Move existing owned files to the backup folder.
    for name in PLUGIN_FILES {
        let existing = target.join(name);
        if !fs.exists(&existing) {
            continue;
        }
        if let Err(err) = fs.create_dir_all(&backup_dir) {
            let err = map_io("create plugin backup folder", &backup_dir, err);
            let kept = rollback(
                fs,
                &RollbackState {
                    target,
                    backup_dir: &backup_dir,
                    backed: &backed,
                    installed: &installed,
                    temps: &temps,
                    target_existed,
                },
            );
            return Err(attach_rollback(err, kept));
        }
        let dst = backup_dir.join(name);
        if let Err(err) = move_to_backup(fs, &existing, &dst) {
            let err = map_io("back up existing plugin file", &existing, err);
            let kept = rollback(
                fs,
                &RollbackState {
                    target,
                    backup_dir: &backup_dir,
                    backed: &backed,
                    installed: &installed,
                    temps: &temps,
                    target_existed,
                },
            );
            return Err(attach_rollback(err, kept));
        }
        backed.push(name);
    }

    // 3. Move the new files into their final names.
    for (name, tmp) in PLUGIN_FILES.iter().zip(temps.iter()) {
        let final_path = target.join(name);
        if let Err(err) = fs.rename(tmp, &final_path) {
            let err = map_io("install plugin file", &final_path, err);
            let kept = rollback(
                fs,
                &RollbackState {
                    target,
                    backup_dir: &backup_dir,
                    backed: &backed,
                    installed: &installed,
                    temps: &temps,
                    target_existed,
                },
            );
            return Err(attach_rollback(err, kept));
        }
        installed.push(name);
    }

    // 4. Remove legacy owned duplicates (exact app-owned names only).
    for item in legacy {
        if let Err(err) = remove_legacy_item(fs, item) {
            let kept = rollback(
                fs,
                &RollbackState {
                    target,
                    backup_dir: &backup_dir,
                    backed: &backed,
                    installed: &installed,
                    temps: &temps,
                    target_existed,
                },
            );
            return Err(attach_rollback(err, kept));
        }
    }

    // 5. Success: remove the backup (best-effort cleanup of our own data). Callers clear the
    // staging folder after verifying the installed files against the staged copy.
    if fs.exists(&backup_dir) {
        let _ = fs.remove_dir_all(&backup_dir);
    }
    Ok(())
}

/// Removes only the owned plugin files across the target folder and legacy duplicates plus the
/// staging folder. Returns true when anything owned was present/removed.
pub(crate) fn apply_uninstall(
    fs: &dyn FileSystem,
    target: &Path,
    legacy: &[LegacyItem],
    config_dir: &Path,
) -> Result<bool, ApplyError> {
    let mut removed = false;
    // Remove legacy duplicates first so a locked legacy copy fails before the active target.
    for item in legacy {
        if remove_legacy_item(fs, item)? {
            removed = true;
        }
    }
    if fs.exists(target) {
        if fs.is_reparse(target) {
            fs.remove_dir_all(target)
                .map_err(|e| map_io("remove plugin folder", target, e))?;
        } else if fs.is_dir(target) {
            fs.remove_dir_all(target)
                .map_err(|e| map_io("remove plugin folder", target, e))?;
        } else {
            fs.remove_file(target)
                .map_err(|e| map_io("remove plugin file", target, e))?;
        }
        removed = true;
    }
    let staging = staging_root(config_dir);
    if fs.exists(&staging) {
        let _ = fs.remove_dir_all(&staging);
        removed = true;
    }
    Ok(removed)
}

/// Re-scans the target after an install: all three files present as regular files with the
/// payload's sizes.
pub(crate) fn verify_installed(
    fs: &dyn FileSystem,
    payload_dir: &Path,
    target: &Path,
) -> Result<(), String> {
    let sizes = payload::validate_payload_dir(fs, payload_dir)?;
    if fs.is_reparse(target) || !fs.is_dir(target) {
        return Err(format!(
            "Plugin folder {} is missing after installation.",
            target.display()
        ));
    }
    for (name, expected_len) in sizes {
        let path = target.join(name);
        if !fs.exists(&path) {
            return Err(format!(
                "Plugin file {} is missing after installation.",
                path.display()
            ));
        }
        if fs.is_reparse(&path) || !fs.is_file(&path) {
            return Err(format!(
                "Plugin file {} is not a regular file after installation.",
                path.display()
            ));
        }
        let len = fs
            .file_len(&path)
            .map_err(|e| format!("Could not verify plugin file {}: {e}", path.display()))?;
        if len != expected_len {
            return Err(format!(
                "Plugin file {} has an unexpected size after installation.",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Re-scans after apply/uninstall to confirm legacy owned duplicates are gone.
pub(crate) fn verify_legacy_absent(
    fs: &dyn FileSystem,
    legacy: &[LegacyItem],
) -> Result<(), String> {
    for item in legacy {
        if fs.exists(item.path()) {
            return Err(format!(
                "Legacy plugin copy is still present: {}",
                item.path().display()
            ));
        }
    }
    Ok(())
}

/// Re-scans after uninstall: the owned folder and legacy duplicates must be gone.
pub(crate) fn verify_uninstalled(
    fs: &dyn FileSystem,
    target: &Path,
    legacy: &[LegacyItem],
) -> Result<(), String> {
    if fs.exists(target) {
        return Err(format!(
            "Plugin folder is still present after uninstall: {}",
            target.display()
        ));
    }
    verify_legacy_absent(fs, legacy)
}

#[allow(dead_code)]
fn _dll_name_is_used() -> &'static str {
    OBS_DLL
}
