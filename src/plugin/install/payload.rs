//! Bundled plugin payload validation and staging.
//!
//! The payload folder contains exactly three regular files (`obs-music-manager.dll`,
//! `LICENSE`, `README.txt`). No hashes or manifests are checked: the spoken HELLO version is the
//! source of truth; file presence/regularity is verified for safe copying.

use std::path::{Path, PathBuf};

use crate::plugin::install::discover::{staging_dir, staging_root, PLUGIN_FILES};
use crate::plugin::install::platform::FileSystem;

/// Validated payload file lengths, in `PLUGIN_FILES` order.
pub(crate) type PayloadSizes = Vec<(&'static str, u64)>;

/// Strictly validates a payload folder: exact fixed files, regular files, no extras, no reparse
/// points/symlinks. Returns the file sizes on success.
pub(crate) fn validate_payload_dir(
    fs: &dyn FileSystem,
    dir: &Path,
) -> Result<PayloadSizes, String> {
    if fs.is_reparse(dir) {
        return Err(format!(
            "Plugin payload folder must not be a symlink or reparse point: {}",
            dir.display()
        ));
    }
    if !fs.is_dir(dir) {
        return Err(format!(
            "Plugin payload folder is missing or not a folder: {}",
            dir.display()
        ));
    }
    let entries = fs.read_dir(dir).map_err(|e| {
        format!(
            "Could not read plugin payload folder {}: {e}",
            dir.display()
        )
    })?;

    for entry in &entries {
        let name = entry
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !PLUGIN_FILES.iter().any(|expected| *expected == name) {
            return Err(format!(
                "Unexpected file in plugin payload folder: {}",
                entry.display()
            ));
        }
    }

    let mut sizes = Vec::with_capacity(PLUGIN_FILES.len());
    for name in PLUGIN_FILES {
        let path = dir.join(name);
        if !fs.exists(&path) {
            return Err(format!("Missing plugin payload file: {}", path.display()));
        }
        if fs.is_reparse(&path) || !fs.is_file(&path) {
            return Err(format!(
                "Plugin payload file is not a regular file: {}",
                path.display()
            ));
        }
        let len = fs
            .file_len(&path)
            .map_err(|e| format!("Could not read plugin payload file {}: {e}", path.display()))?;
        if len == 0 {
            return Err(format!("Plugin payload file is empty: {}", path.display()));
        }
        sizes.push((name, len));
    }
    Ok(sizes)
}

/// Copies the validated app payload to `config/plugin-staging/<PLUGIN_VERSION>/` (safe to
/// delete/recreate) and validates the copy.
pub(crate) fn stage_payload(
    fs: &dyn FileSystem,
    payload_dir: &Path,
    config_dir: &Path,
) -> Result<PathBuf, String> {
    validate_payload_dir(fs, payload_dir)?;
    let root = staging_root(config_dir);
    if fs.exists(&root) {
        fs.remove_dir_all(&root).map_err(|e| {
            format!(
                "Could not clear plugin staging folder {}: {e}",
                root.display()
            )
        })?;
    }
    let staging = staging_dir(config_dir);
    if let Err(err) = fs.create_dir_all(&staging) {
        return Err(format!(
            "Could not create plugin staging folder {}: {err}",
            staging.display()
        ));
    }
    for name in PLUGIN_FILES {
        let src = payload_dir.join(name);
        let dst = staging.join(name);
        if let Err(err) = fs.copy_file(&src, &dst) {
            let _ = fs.remove_dir_all(&root);
            return Err(format!(
                "Could not stage plugin payload file {} to {}: {err}",
                src.display(),
                dst.display()
            ));
        }
    }
    if let Err(err) = validate_payload_dir(fs, &staging) {
        let _ = fs.remove_dir_all(&root);
        return Err(format!("Staged plugin payload is invalid: {err}"));
    }
    Ok(staging)
}

/// Removes the staging folder tree (all versions), best-effort.
pub(crate) fn clear_staging(fs: &dyn FileSystem, config_dir: &Path) {
    let root = staging_root(config_dir);
    if fs.exists(&root) {
        let _ = fs.remove_dir_all(&root);
    }
}
