//! Read-only OBS discovery, path validation, regular/portable classification and owned-path
//! mapping for the plugin installer.

use std::path::{Component, Path, PathBuf};

use crate::api::{ObsInstallView, ObsKind, PluginTargetView};
use crate::plugin::install::platform::{
    same_path, DiscoveryEnv, FileSystem, LayoutEnv, RunningObs,
};

pub(crate) const OBS_DLL: &str = "obs-music-manager.dll";
pub(crate) const PLUGIN_FILES: [&str; 3] = ["obs-music-manager.dll", "LICENSE", "README.txt"];
pub(crate) const PLUGIN_FOLDER_NAME: &str = "obs-music-manager";
pub(crate) const OBS_MIN_MAJOR: u32 = 33;

/// Lowercased key for case-insensitive path dedupe / comparison on Windows.
pub(crate) fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let mut key = text.to_ascii_lowercase();
    while key.len() > 3 && key.ends_with('\\') && !key.ends_with(":\\") {
        key.pop();
    }
    key
}

pub(crate) fn payload_dir_for_app(app_exe: &Path) -> PathBuf {
    app_exe
        .parent()
        .map(|p| p.join("plugin"))
        .unwrap_or_else(|| PathBuf::from("plugin"))
}

pub(crate) fn staging_root(config_dir: &Path) -> PathBuf {
    config_dir.join("plugin-staging")
}

pub(crate) fn staging_dir(config_dir: &Path) -> PathBuf {
    staging_root(config_dir).join(crate::plugin::PLUGIN_VERSION)
}

/// Pending-action marker kept alongside (not inside) the staging folder so helper payload
/// validation stays unaffected: `{ "action": "install"|"upgrade"|"uninstall", "version": "0.1.0" }`.
pub(crate) fn pending_marker_path(config_dir: &Path) -> PathBuf {
    config_dir.join("plugin-pending.json")
}

pub(crate) fn backup_root(config_dir: &Path) -> PathBuf {
    config_dir.join("plugin-backup")
}

pub(crate) fn plugin_target_dir(kind: ObsKind, obs_root: &Path, program_data: &Path) -> PathBuf {
    match kind {
        ObsKind::Regular => program_data
            .join("obs-studio")
            .join("plugins")
            .join(PLUGIN_FOLDER_NAME),
        ObsKind::Portable => obs_root.join("plugins").join(PLUGIN_FOLDER_NAME),
    }
}

fn fnv1a64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// Stable short id for a target path, used in backup folder names.
pub(crate) fn target_id(target: &Path) -> String {
    format!("{:016x}", fnv1a64(&path_key(target)))
}

// ---------------------------------------------------------------------------
// Path validation / resolution
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolveError {
    PathInvalid(String),
    NotFound(String),
    VersionUnreadable(String),
}

impl ResolveError {
    pub(crate) fn message(&self) -> String {
        match self {
            ResolveError::PathInvalid(m)
            | ResolveError::NotFound(m)
            | ResolveError::VersionUnreadable(m) => m.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedInstall {
    pub root: PathBuf,
    pub exe_path: PathBuf,
    pub version: String,
    pub major: u32,
    pub supported: bool,
}

pub(crate) fn version_major(version: &str) -> Option<u32> {
    version.trim().split('.').next()?.parse::<u32>().ok()
}

/// True when any existing component of the absolute `path` (from the root down) is a reparse
/// point / symlink.
pub(crate) fn has_reparse_component(fs: &dyn FileSystem, path: &Path) -> bool {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp.as_os_str());
        match comp {
            Component::Prefix(_) | Component::RootDir => continue,
            _ => {}
        }
        if fs.exists(&cur) && fs.is_reparse(&cur) {
            return true;
        }
    }
    false
}

/// Derives the OBS root folder from an `obs64.exe` path: `<root>\bin\64bit\obs64.exe` maps
/// to `<root>` (installed layout) and `<folder>\obs64.exe` maps to `<folder>` (portable).
pub(crate) fn obs_root_from_exe(exe: &Path) -> PathBuf {
    let Some(parent) = exe.parent() else {
        return exe.to_path_buf();
    };
    let parent_name = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let grandparent = parent.parent();
    let grandparent_name = grandparent
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if parent_name.eq_ignore_ascii_case("64bit") && grandparent_name.eq_ignore_ascii_case("bin") {
        if let Some(root) = grandparent.and_then(|p| p.parent()) {
            return root.to_path_buf();
        }
    }
    parent.to_path_buf()
}

/// Resolves a user/registry/discovery candidate to a validated OBS installation. `input` may be
/// the OBS root folder (`<OBS>`), `<OBS>\bin`, `<OBS>\bin\64bit`, or the `obs64.exe` file.
pub(crate) fn resolve_obs_location(
    input: &Path,
    fs: &dyn FileSystem,
    version_of: &dyn Fn(&Path) -> Option<String>,
) -> Result<ResolvedInstall, ResolveError> {
    let display = input.display();
    let text = input.as_os_str().to_string_lossy();
    if text.trim().is_empty() {
        return Err(ResolveError::PathInvalid(
            "No OBS folder was selected.".into(),
        ));
    }
    if !input.is_absolute() {
        return Err(ResolveError::PathInvalid(format!(
            "OBS path must be an absolute path: {display}"
        )));
    }
    if input
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(ResolveError::PathInvalid(format!(
            "OBS path must not contain '..': {display}"
        )));
    }
    if has_reparse_component(fs, input) {
        return Err(ResolveError::PathInvalid(format!(
            "OBS path must not go through a symlink or reparse point: {display}"
        )));
    }

    let not_found = || ResolveError::NotFound(format!("No obs64.exe found in {display}"));

    let exe_candidate: PathBuf = if fs.is_file(input) {
        let file_name = input.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !file_name.eq_ignore_ascii_case("obs64.exe") {
            return Err(not_found());
        }
        input.to_path_buf()
    } else if fs.is_dir(input) {
        // Directory forms: <OBS>, <OBS>\bin, <OBS>\bin\64bit (and <folder> portable).
        let direct = input.join("obs64.exe");
        let bin_nested = input.join("bin").join("64bit").join("obs64.exe");
        let bit64_nested = input.join("64bit").join("obs64.exe");
        if fs.is_file(&direct) {
            direct
        } else if fs.is_file(&bit64_nested) {
            bit64_nested
        } else if fs.is_file(&bin_nested) {
            bin_nested
        } else {
            return Err(not_found());
        }
    } else {
        return Err(not_found());
    };
    if has_reparse_component(fs, &exe_candidate) {
        return Err(ResolveError::PathInvalid(format!(
            "OBS executable must not be a symlink or reparse point: {}",
            exe_candidate.display()
        )));
    }

    let exe = fs.canonicalize(&exe_candidate).map_err(|_| not_found())?;
    if !fs.is_file(&exe) {
        return Err(not_found());
    }
    let root = obs_root_from_exe(&exe);
    let root = fs.canonicalize(&root).map_err(|_| not_found())?;
    if !fs.is_dir(&root) {
        return Err(not_found());
    }

    let version = version_of(&exe).ok_or_else(|| {
        ResolveError::VersionUnreadable(format!(
            "Could not read OBS version information from {}",
            exe.display()
        ))
    })?;
    let major = version_major(&version).ok_or_else(|| {
        ResolveError::VersionUnreadable(format!(
            "Could not parse the OBS version \"{version}\" from {}",
            exe.display()
        ))
    })?;
    Ok(ResolvedInstall {
        root,
        exe_path: exe,
        version,
        major,
        supported: major >= OBS_MIN_MAJOR,
    })
}

/// Validates a user-chosen OBS folder/exe for `SetObsPath`, requiring OBS 33+.
pub(crate) fn validate_user_obs(
    raw: &str,
    fs: &dyn FileSystem,
    version_of: &dyn Fn(&Path) -> Option<String>,
) -> Result<ResolvedInstall, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("No OBS folder was selected.".into());
    }
    let resolved =
        resolve_obs_location(Path::new(trimmed), fs, version_of).map_err(|e| e.message())?;
    if !resolved.supported {
        return Err(format!(
            "OBS {} at {} is not supported; the audio plugin requires OBS {OBS_MIN_MAJOR} or newer.",
            resolved.version,
            resolved.root.display()
        ));
    }
    Ok(resolved)
}

// ---------------------------------------------------------------------------
// Classification
// ---------------------------------------------------------------------------

/// Regular (installed) when the exe is a known installed discovery (registry/default) or lives
/// under `%ProgramFiles%` / `%ProgramFiles(x86)%`; portable otherwise.
pub(crate) fn classify_obs(exe: &Path, layout: &LayoutEnv) -> ObsKind {
    let key = path_key(exe);
    if layout.installed_exes.iter().any(|p| path_key(p) == key) {
        return ObsKind::Regular;
    }
    for dir in &layout.program_files {
        let dir_key = path_key(dir);
        if !dir_key.is_empty() && key.starts_with(&format!("{dir_key}\\")) {
            return ObsKind::Regular;
        }
    }
    ObsKind::Portable
}

// ---------------------------------------------------------------------------
// Discovered installs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedObs {
    pub root: PathBuf,
    pub exe_path: PathBuf,
    pub version: String,
    pub supported: bool,
    pub kind: ObsKind,
    pub source: &'static str,
    pub running: bool,
    pub pid: Option<u32>,
    pub command_line: Option<String>,
}

impl ResolvedObs {
    pub(crate) fn view(&self) -> ObsInstallView {
        ObsInstallView {
            path: self.root.clone(),
            exe_path: self.exe_path.clone(),
            version: self.version.clone(),
            kind: self.kind,
            source: self.source.to_string(),
            running: self.running,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DiscoveryInput {
    pub running: Vec<RunningObs>,
    pub registry_candidates: Vec<PathBuf>,
    pub default_exe: Option<PathBuf>,
    pub layout: LayoutEnv,
    pub user_path: Option<String>,
}

impl DiscoveryInput {
    pub(crate) fn from_env(env: DiscoveryEnv, user_path: Option<String>) -> Self {
        DiscoveryInput {
            running: env.running,
            registry_candidates: env.registry_candidates,
            default_exe: env.default_exe,
            layout: env.layout,
            user_path,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Discovery {
    pub obs: Vec<ResolvedObs>,
    pub user: Option<ResolvedObs>,
    pub user_error: Option<String>,
    pub layout: LayoutEnv,
    pub running: Vec<RunningObs>,
}

impl Discovery {
    /// Active OBS install for status/apply: validated user choice first, then a running OBS,
    /// then the first supported discovered install.
    pub(crate) fn primary_obs(&self) -> Option<&ResolvedObs> {
        if let Some(user) = &self.user {
            return Some(user);
        }
        if let Some(running) = self.obs.iter().find(|o| o.supported && o.running) {
            return Some(running);
        }
        self.obs.iter().find(|o| o.supported)
    }

    /// First discovered install when none are supported (OBS < 33).
    pub(crate) fn unsupported_primary(&self) -> Option<&ResolvedObs> {
        if self.primary_obs().is_some() {
            return None;
        }
        self.obs.iter().find(|o| !o.supported)
    }

    /// True when any `obs64.exe` process is running (any discovered path).
    pub(crate) fn any_running(&self) -> bool {
        !self.running.is_empty()
    }

    /// Running process that should be gracefully closed/relaunched for the active install.
    pub(crate) fn primary_running(&self, active: Option<&ResolvedObs>) -> Option<RunningObs> {
        if let Some(active) = active {
            let active_key = path_key(&active.exe_path);
            // Running process records may not be canonicalized; compare both raw and canonical.
            if let Some(found) = self.running.iter().find(|r| {
                r.exe_path
                    .as_ref()
                    .is_some_and(|p| path_key(p) == active_key || same_path(p, &active.exe_path))
            }) {
                return Some(found.clone());
            }
        }
        // Prefer a readable-path process when one exists, else any tracked obs64.exe PID.
        self.running
            .iter()
            .find(|r| r.exe_path.is_some())
            .or_else(|| self.running.first())
            .cloned()
    }

    /// Managed target folders in display order (active target marked).
    pub(crate) fn targets(&self) -> Vec<(PathBuf, bool)> {
        let active_key = self.primary_obs().map(|o| path_key(&o.exe_path));
        let mut out: Vec<(PathBuf, bool)> = Vec::new();
        for obs in self.obs.iter().filter(|o| o.supported) {
            let target = plugin_target_dir(obs.kind, &obs.root, &self.layout.program_data);
            let is_active = active_key.as_deref() == Some(path_key(&obs.exe_path).as_str());
            let key = path_key(&target);
            if let Some(existing) = out.iter_mut().find(|(path, _)| path_key(path) == key) {
                existing.1 = existing.1 || is_active;
            } else {
                out.push((target, is_active));
            }
        }
        // The regular ProgramData plugin store is always a managed target (even when no
        // supported OBS install is currently discovered) so leftover plugin files stay visible
        // and can be cleaned up by an explicit Uninstall.
        let regular_target =
            plugin_target_dir(ObsKind::Regular, Path::new(""), &self.layout.program_data);
        if !out
            .iter()
            .any(|(path, _)| path_key(path) == path_key(&regular_target))
        {
            out.push((regular_target, false));
        }
        // Keep the active target first so the UI shows it prominently.
        out.sort_by_key(|(_, active)| !*active);
        out
    }

    /// Target views (present + spoken version) using the last link handshake.
    pub(crate) fn target_views<F>(
        &self,
        target_present: F,
        spoken: Option<&str>,
    ) -> Vec<PluginTargetView>
    where
        F: Fn(&Path) -> bool,
    {
        self.targets()
            .into_iter()
            .map(|(path, active)| PluginTargetView {
                present: target_present(&path),
                spoken_version: if active {
                    spoken.map(str::to_string)
                } else {
                    None
                },
                path,
            })
            .collect()
    }

    /// All known OBS roots (discovered + active user choice) used for legacy owned cleanup.
    pub(crate) fn obs_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self.obs.iter().map(|o| o.root.clone()).collect();
        if let Some(user) = &self.user {
            roots.push(user.root.clone());
        }
        dedupe_paths(roots)
    }
}

pub(crate) fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for path in paths {
        let key = path_key(&path);
        if !seen.contains(&key) {
            seen.push(key);
            out.push(path);
        }
    }
    out
}

/// Runs read-only discovery across running processes, registry entries, the default Program
/// Files path and the persisted user choice.
pub(crate) fn discover(
    input: &DiscoveryInput,
    fs: &dyn FileSystem,
    version_of: &dyn Fn(&Path) -> Option<String>,
) -> Discovery {
    let mut raw: Vec<(ResolvedObs, &'static str)> = Vec::new();

    let mut running = input.running.clone();
    running.sort_by_key(|r| {
        (
            r.exe_path.is_none(),
            r.exe_path.as_ref().map(|p| path_key(p)).unwrap_or_default(),
            r.pid,
        )
    });
    running.dedup_by(|a, b| a.pid == b.pid);

    // 1. Running OBS processes (only those with a readable image path become install entries;
    // all PIDs still count as "running" through `Discovery.running`).
    for proc in &running {
        let Some(proc_exe) = &proc.exe_path else {
            continue;
        };
        if let Ok(resolved) = resolve_obs_location(proc_exe, fs, version_of) {
            raw.push((
                ResolvedObs {
                    root: resolved.root,
                    exe_path: resolved.exe_path,
                    version: resolved.version,
                    supported: resolved.supported,
                    kind: ObsKind::Portable,
                    source: "running",
                    running: true,
                    pid: Some(proc.pid),
                    command_line: proc.command_line.clone(),
                },
                "running",
            ));
        }
    }

    // 2. Registry uninstall entries.
    let mut registry = input.registry_candidates.clone();
    registry.sort_by_key(|p| path_key(p));
    registry.dedup_by(|a, b| path_key(a) == path_key(b));
    for candidate in &registry {
        if let Ok(resolved) = resolve_obs_location(candidate, fs, version_of) {
            raw.push((
                ResolvedObs {
                    root: resolved.root,
                    exe_path: resolved.exe_path,
                    version: resolved.version,
                    supported: resolved.supported,
                    kind: ObsKind::Regular,
                    source: "registry",
                    running: false,
                    pid: None,
                    command_line: None,
                },
                "registry",
            ));
        }
    }

    // 3. Default installed path.
    let default_resolved = input
        .default_exe
        .as_ref()
        .and_then(|exe| resolve_obs_location(exe, fs, version_of).ok());
    if let Some(resolved) = &default_resolved {
        raw.push((
            ResolvedObs {
                root: resolved.root.clone(),
                exe_path: resolved.exe_path.clone(),
                version: resolved.version.clone(),
                supported: resolved.supported,
                kind: ObsKind::Regular,
                source: "default",
                running: false,
                pid: None,
                command_line: None,
            },
            "default",
        ));
    }

    // Installed classification set: configured entries + everything found via registry/default.
    let mut layout = input.layout.clone();
    for (obs, source) in &raw {
        if *source == "registry" || *source == "default" {
            layout.installed_exes.push(obs.exe_path.clone());
        }
    }
    if let Some(resolved) = &default_resolved {
        layout.installed_exes.push(resolved.exe_path.clone());
    }
    layout.installed_exes = dedupe_paths(layout.installed_exes);

    // Deduplicate by normalized exe path, keeping the first (running > registry > default).
    let mut obs: Vec<ResolvedObs> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (mut entry, _source) in raw {
        let key = path_key(&entry.exe_path);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        entry.kind = classify_obs(&entry.exe_path, &layout);
        obs.push(entry);
    }

    // 4. User-persisted choice (revalidated every scan).
    let mut user: Option<ResolvedObs> = None;
    let mut user_error: Option<String> = None;
    if let Some(raw_path) = &input.user_path {
        match validate_user_obs(raw_path, fs, version_of) {
            Ok(resolved) => {
                let kind = classify_obs(&resolved.exe_path, &layout);
                let entry = ResolvedObs {
                    root: resolved.root,
                    exe_path: resolved.exe_path,
                    version: resolved.version,
                    supported: true,
                    kind,
                    source: "user",
                    running: false,
                    pid: None,
                    command_line: None,
                };
                // Reflect running state/source when the same exe is already running.
                let running_pid = running.iter().find(|r| {
                    r.exe_path
                        .as_ref()
                        .is_some_and(|p| path_key(p) == path_key(&entry.exe_path))
                });
                let entry = if let Some(run) = running_pid {
                    ResolvedObs {
                        running: true,
                        pid: Some(run.pid),
                        command_line: run.command_line.clone(),
                        ..entry
                    }
                } else {
                    entry
                };
                let key = path_key(&entry.exe_path);
                if !seen.contains(&key) {
                    seen.push(key);
                    obs.push(entry.clone());
                }
                user = Some(entry);
            }
            Err(message) => {
                user_error = Some(message);
            }
        }
    }

    Discovery {
        obs,
        user,
        user_error,
        layout,
        running,
    }
}

// ---------------------------------------------------------------------------
// Legacy / duplicate owned paths
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LegacyItem {
    File(PathBuf),
    Dir(PathBuf),
}

impl LegacyItem {
    pub(crate) fn path(&self) -> &Path {
        match self {
            LegacyItem::File(p) | LegacyItem::Dir(p) => p,
        }
    }
}

/// Exact app-owned legacy duplicate paths only (`obs-music-manager.dll` and the
/// `obs-music-manager` data folder). Other plugins and OBS config are never listed.
pub(crate) fn legacy_items(layout: &LayoutEnv, extra_roots: &[PathBuf]) -> Vec<LegacyItem> {
    let mut roots: Vec<PathBuf> = extra_roots.to_vec();
    for pf in &layout.program_files {
        roots.push(pf.join("obs-studio"));
    }
    let roots = dedupe_paths(roots);

    let mut items: Vec<LegacyItem> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut push = |item: LegacyItem| {
        let key = format!(
            "{}:{}",
            match item {
                LegacyItem::File(_) => "f",
                LegacyItem::Dir(_) => "d",
            },
            path_key(item.path())
        );
        if !seen.contains(&key) {
            seen.push(key);
            items.push(item);
        }
    };

    for root in &roots {
        push(LegacyItem::File(
            root.join("obs-plugins").join("64bit").join(OBS_DLL),
        ));
        push(LegacyItem::Dir(
            root.join("data")
                .join("obs-plugins")
                .join(PLUGIN_FOLDER_NAME),
        ));
    }

    let plugins_root = layout.program_data.join("obs-studio").join("plugins");
    push(LegacyItem::File(
        plugins_root.join("bin").join("64bit").join(OBS_DLL),
    ));
    push(LegacyItem::Dir(
        plugins_root
            .join("data")
            .join("obs-plugins")
            .join(PLUGIN_FOLDER_NAME),
    ));

    items
}
