//! Config persistence. CONTRACT (owned by the core worker): see SPEC.md.
//! `config/` lives beside the executable (or `OMM_CONFIG_DIR` when set) and is
//! gitignored; it may contain credentials and must never be committed.
//!
//! Files: `settings.json`, `library.json`, `playlists.json`. Each is a versioned JSON
//! document (`{ "version": 8, ... }`). Writes are atomic: serialize to `<file>.tmp`,
//! rotate a *valid* existing main to `<file>.bak`, then rename the tmp into place.
//! Loads tolerate a UTF-8 BOM and missing files; a main that fails to parse — or
//! carries a schema version newer than this build supports — is moved to
//! `<file>.corrupt` (numbered if taken) and `<file>.bak` is tried, else defaults.
//! A future-version main is quarantined the same way before any save, so it is never
//! rotated over a good `.bak` or silently overwritten. Playlists are normalized on
//! load to the one-playlist-per-scene contract: unbound playlists and duplicate
//! ids/scene bindings are dropped (first wins) and each playlist's name is set to its
//! trimmed scene. Older schema versions load with defaults for fields added later
//! (v3 added pause/track crossfade and shortcuts; v4 added item scale factors;
//! v5 added Library preview device/name/volume; v6 added `output_device_selected`;
//! v7 added `audio_route` and `obs_install_path`; v8 added `auto_manage_obs_source`
//! (default true), `source_excluded_scenes` (default empty) and
//! `obs_source_audio_tracks` (default `[1]`)). `audio_route` defaults to the
//! direct OBS plugin route for fresh installs and v7 files missing the key, while
//! pre-v7 files without the key migrate to `Cable` (those users were on VB-Audio).
//!
//! Custom themes are one JSON file per theme under `config/themes/{id}.json`
//! (SoundDeck theme template: `name`, `light` and the 16 colour tokens). The id is the
//! file stem lowercased; built-in theme ids are reserved. Import/save/delete/template
//! are atomic and tolerant of bad files (warnings instead of panics).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::api::{
    builtin_palette, is_builtin_theme_id, AudioRoute, CustomTheme, Group, Library, Playlist,
    Settings, ThemePalette, Track,
};

/// Schema version written into every document (newer versions are rejected on load).
pub const SCHEMA_VERSION: u32 = 8;

/// Upper bound on a single theme JSON file (256 KB).
const MAX_THEME_FILE_BYTES: u64 = 256 * 1024;

/// Upper bound on a theme id (file stem) length in bytes.
const MAX_THEME_ID_LEN: usize = 64;

/// File name of the generated custom-theme template (inside `config/themes/`).
const THEME_TEMPLATE_FILE: &str = "custom-theme.json";

const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(40);

/// Config directory: `OMM_CONFIG_DIR` override, else `<exe dir>/config`.
pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("OMM_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    crate::source::exe_dir().join("config")
}

// ---------------------------------------------------------------------------
// Document envelopes
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct LibraryDoc {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    tracks: Vec<Track>,
    #[serde(default)]
    groups: Vec<Group>,
}

#[derive(Serialize, Deserialize)]
struct PlaylistsDoc {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    playlists: Vec<Playlist>,
}

#[derive(Serialize, Deserialize)]
struct SettingsDoc {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    settings: Settings,
}

fn default_version() -> u32 {
    SCHEMA_VERSION
}

// ---------------------------------------------------------------------------
// Public load / save API
// ---------------------------------------------------------------------------

/// Load `settings.json`; defaults on missing/corrupt files; always normalized.
///
/// Route migration: pre-v7 settings files that predate `audio_route` load as
/// `AudioRoute::Cable` (those users were on VB-Audio; sending them to the plugin
/// route would silence their audio until the plugin is installed). A v7 file with
/// the key missing behaves like a fresh install (`Settings::default()`, i.e. the
/// direct OBS plugin route).
pub fn load_settings(dir: &Path) -> Settings {
    let mut settings = read_doc_parsed::<SettingsDoc>(&doc_path(dir, "settings.json"), |bytes| {
        parse_json_with(bytes, |value, doc: &mut SettingsDoc| {
            let version = value.get("version").and_then(serde_json::Value::as_u64);
            let route_present = value
                .get("settings")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|settings| settings.contains_key("audio_route"));
            if !route_present && version.is_some_and(|v| v < 7) {
                doc.settings.audio_route = AudioRoute::Cable;
            }
        })
    })
    .map(|d| d.settings)
    .unwrap_or_default();
    settings.normalize();
    settings
}

/// Save `settings.json` (skipped when the file already holds identical content).
pub fn save_settings(dir: &Path, settings: &Settings) -> Result<(), String> {
    let doc = SettingsDoc {
        version: SCHEMA_VERSION,
        settings: settings.clone(),
    };
    write_doc(&doc_path(dir, "settings.json"), &doc)
}

/// Load `library.json`; defaults on missing/corrupt files; normalized.
pub fn load_library(dir: &Path) -> Library {
    let mut library = read_doc::<LibraryDoc>(&doc_path(dir, "library.json"))
        .map(|d| Library {
            tracks: d.tracks,
            groups: d.groups,
        })
        .unwrap_or_default();
    crate::core::library::normalize_library(&mut library);
    library
}

/// Save `library.json` (skipped when the file already holds identical content).
pub fn save_library(dir: &Path, library: &Library) -> Result<(), String> {
    let doc = LibraryDoc {
        version: SCHEMA_VERSION,
        tracks: library.tracks.clone(),
        groups: library.groups.clone(),
    };
    write_doc(&doc_path(dir, "library.json"), &doc)
}

/// Load `playlists.json`; empty on missing/corrupt files; normalized.
pub fn load_playlists(dir: &Path) -> Vec<Playlist> {
    let mut playlists = read_doc::<PlaylistsDoc>(&doc_path(dir, "playlists.json"))
        .map(|d| d.playlists)
        .unwrap_or_default();
    crate::core::playlists::normalize_playlists(&mut playlists);
    playlists
}

/// Save `playlists.json` (skipped when the file already holds identical content).
pub fn save_playlists(dir: &Path, playlists: &[Playlist]) -> Result<(), String> {
    let doc = PlaylistsDoc {
        version: SCHEMA_VERSION,
        playlists: playlists.to_vec(),
    };
    write_doc(&doc_path(dir, "playlists.json"), &doc)
}

// ---------------------------------------------------------------------------
// Custom themes (`config/themes/*.json`)
// ---------------------------------------------------------------------------

/// Directory holding one JSON file per user theme.
pub fn themes_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("themes")
}

/// Lowercase id valid for a theme file stem: `[a-z0-9_-]+`, at most 64 characters.
fn valid_theme_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_THEME_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn has_json_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

/// Scan `config/themes/*.json` (sorted deterministically) and return the valid themes
/// plus one warning string per rejected file. A missing directory yields no themes
/// and no warnings; bad JSON, invalid palettes and reserved/unsafe ids are skipped.
pub fn load_custom_themes(config_dir: &Path) -> (Vec<CustomTheme>, Vec<String>) {
    let dir = themes_dir(config_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && has_json_extension(path))
        .collect();
    files.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default().to_string_lossy();
        let bn = b.file_name().unwrap_or_default().to_string_lossy();
        an.to_ascii_lowercase()
            .cmp(&bn.to_ascii_lowercase())
            .then_with(|| an.cmp(&bn))
    });

    let mut themes: Vec<CustomTheme> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for path in files {
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            warnings.push(format!(
                "Skipped theme file '{label}': unreadable file name"
            ));
            continue;
        };
        let id = stem.trim().to_ascii_lowercase();
        if !valid_theme_id(&id) {
            warnings.push(format!(
                "Skipped theme file '{label}': id '{id}' must use 1-64 lowercase letters, digits, '-' or '_'"
            ));
            continue;
        }
        if is_builtin_theme_id(&id) {
            warnings.push(format!(
                "Skipped theme file '{label}': '{id}' is a built-in theme id"
            ));
            continue;
        }
        if !seen_ids.insert(id.clone()) {
            warnings.push(format!(
                "Skipped theme file '{label}': duplicate theme id '{id}'"
            ));
            continue;
        }
        match fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX_THEME_FILE_BYTES => {
                warnings.push(format!(
                    "Skipped theme file '{label}': file is larger than {} KB",
                    MAX_THEME_FILE_BYTES / 1024
                ));
                continue;
            }
            Ok(_) => {}
            Err(e) => {
                warnings.push(format!("Skipped theme file '{label}': {e}"));
                continue;
            }
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                warnings.push(format!("Skipped theme file '{label}': {e}"));
                continue;
            }
        };
        let palette: ThemePalette = match serde_json::from_slice(strip_bom(&bytes)) {
            Ok(palette) => palette,
            Err(e) => {
                warnings.push(format!("Skipped theme file '{label}': {e}"));
                continue;
            }
        };
        if let Err(e) = palette.validate() {
            warnings.push(format!("Skipped theme file '{label}': {e}"));
            continue;
        }
        themes.push(CustomTheme { id, palette });
    }
    themes.sort_by(|a, b| a.id.cmp(&b.id));
    (themes, warnings)
}

/// Validate a theme JSON file, copy it to `config/themes/{id}.json` (pretty and
/// normalized; overwrites an existing file with the same id) and return the theme.
/// The id is the source file stem lowercased; built-in ids and invalid ids are rejected.
pub fn import_custom_theme(config_dir: &Path, source: &Path) -> Result<CustomTheme, String> {
    let meta = fs::metadata(source)
        .map_err(|e| format!("Cannot read theme file {}: {e}", source.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", source.display()));
    }
    if meta.len() > MAX_THEME_FILE_BYTES {
        return Err(format!(
            "{} is too large (maximum {} KB)",
            source.display(),
            MAX_THEME_FILE_BYTES / 1024
        ));
    }
    let Some(stem) = source.file_stem().and_then(|s| s.to_str()) else {
        return Err(format!("Invalid theme file name: {}", source.display()));
    };
    let id = stem.trim().to_ascii_lowercase();
    if !valid_theme_id(&id) {
        return Err(format!(
            "Theme id '{id}' must use 1-64 lowercase letters, digits, '-' or '_'"
        ));
    }
    if is_builtin_theme_id(&id) {
        return Err(format!(
            "'{id}' is a built-in theme id; choose another file name"
        ));
    }
    let bytes = fs::read(source)
        .map_err(|e| format!("Cannot read theme file {}: {e}", source.display()))?;
    if bytes.len() as u64 > MAX_THEME_FILE_BYTES {
        return Err(format!(
            "{} is too large (maximum {} KB)",
            source.display(),
            MAX_THEME_FILE_BYTES / 1024
        ));
    }
    let mut palette: ThemePalette = serde_json::from_slice(strip_bom(&bytes))
        .map_err(|e| format!("Invalid theme JSON in {}: {e}", source.display()))?;
    palette
        .validate()
        .map_err(|e| format!("Invalid theme in {}: {e}", source.display()))?;
    palette.name = palette.name.trim().to_string();
    let theme = CustomTheme {
        id: id.clone(),
        palette,
    };
    let dest = themes_dir(config_dir).join(format!("{id}.json"));
    // Importing a file that already lives at the destination is a validation pass;
    // rewriting it would needlessly rotate it through a temp file.
    if same_file(source, &dest) {
        return Ok(theme);
    }
    write_doc(&dest, &theme)?;
    Ok(theme)
}

/// Validate an in-app theme palette and save it as `config/themes/{id}.json`
/// (creating the folder as needed; overwrites an existing custom theme with the
/// same id). The id is trimmed and ASCII-lowercased, must be 1-64 characters of
/// `[a-z0-9_-]` and must not be a built-in id. The palette name is trimmed
/// (empty allowed; `ThemePalette::display_name` falls back to the id). All 16
/// hex tokens must validate; nothing is written on any error.
pub fn save_custom_theme(
    config_dir: &Path,
    id: &str,
    palette: &ThemePalette,
) -> Result<CustomTheme, String> {
    let id = id.trim().to_ascii_lowercase();
    if id.is_empty() {
        return Err("Theme id is required".into());
    }
    if id.len() > MAX_THEME_ID_LEN {
        return Err(format!(
            "Theme id '{id}' is too long (maximum {MAX_THEME_ID_LEN} characters)"
        ));
    }
    if !valid_theme_id(&id) {
        return Err(format!(
            "Theme id '{id}' must use lowercase letters, digits, '-' or '_'"
        ));
    }
    if is_builtin_theme_id(&id) {
        return Err(format!(
            "'{id}' is a built-in theme id; choose another name"
        ));
    }
    let mut palette = palette.clone();
    palette.name = palette.name.trim().to_string();
    palette
        .validate()
        .map_err(|e| format!("Invalid theme: {e}"))?;
    let theme = CustomTheme { id, palette };
    // A saved theme must stay loadable: `load_custom_themes` skips files above
    // MAX_THEME_FILE_BYTES, so refuse oversized content before writing.
    let json = serde_json::to_string_pretty(&theme)
        .map_err(|e| format!("Could not serialize theme: {e}"))?;
    if json.len() as u64 > MAX_THEME_FILE_BYTES {
        return Err(format!(
            "Theme is too large (maximum {} KB)",
            MAX_THEME_FILE_BYTES / 1024
        ));
    }
    let dest = themes_dir(config_dir).join(format!("{}.json", theme.id));
    write_doc(&dest, &theme)?;
    Ok(theme)
}

/// Delete `config/themes/{id}.json`. Built-in ids, invalid ids and missing files are errors.
pub fn delete_custom_theme(config_dir: &Path, id: &str) -> Result<(), String> {
    let id = id.trim().to_ascii_lowercase();
    if is_builtin_theme_id(&id) {
        return Err(format!(
            "'{id}' is a built-in theme id and cannot be deleted"
        ));
    }
    if !valid_theme_id(&id) {
        return Err(format!("Invalid theme id: '{id}'"));
    }
    let path = themes_dir(config_dir).join(format!("{id}.json"));
    if !path.is_file() {
        return Err(format!("Theme not found: {id}"));
    }
    fs::remove_file(&path).map_err(|e| format!("Delete {}: {e}", path.display()))
}

/// Write `config/themes/custom-theme.json` from the built-in Graphite palette and
/// return its path. Refuses to overwrite an existing template file.
pub fn create_custom_theme_template(config_dir: &Path) -> Result<PathBuf, String> {
    let dir = themes_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("Create {}: {e}", dir.display()))?;
    let dest = dir.join(THEME_TEMPLATE_FILE);
    if dest.exists() {
        return Err(format!(
            "{} already exists; edit it or import a different theme file",
            dest.display()
        ));
    }
    let palette = template_palette();
    palette
        .validate()
        .map_err(|e| format!("Built-in theme template is invalid: {e}"))?;
    write_doc(&dest, &palette)?;
    Ok(dest)
}

/// Graphite palette from `api::BUILTIN_PALETTES`, with a friendly default name.
fn template_palette() -> ThemePalette {
    let p = builtin_palette("graphite").expect("graphite is a built-in palette");
    ThemePalette {
        name: "Custom Theme".into(),
        light: p.light,
        bg: p.bg.into(),
        panel: p.panel.into(),
        panel_deep: p.panel_deep.into(),
        card: p.card.into(),
        card_hover: p.card_hover.into(),
        field: p.field.into(),
        border: p.border.into(),
        border_soft: p.border_soft.into(),
        text: p.text.into(),
        muted: p.muted.into(),
        faint: p.faint.into(),
        accent: p.accent.into(),
        accent_soft: p.accent_soft.into(),
        purple: p.purple.into(),
        amber: p.amber.into(),
        red: p.red.into(),
    }
}

/// True when both paths point at the same file (canonicalized when possible).
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

fn doc_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

/// `<path><suffix>` (e.g. `settings.json` + `.tmp` → `settings.json.tmp`).
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    if bytes.starts_with(&UTF8_BOM) {
        &bytes[UTF8_BOM.len()..]
    } else {
        bytes
    }
}

/// Parse `bytes` as document `T`, rejecting documents whose schema version is newer
/// than this build supports (missing version = current schema).
fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    parse_json_with(bytes, |_, _| {})
}

/// Like [`parse_json`], then lets `adjust` inspect the raw JSON (version, key
/// presence) and patch the deserialized document (used for settings migration).
fn parse_json_with<T: DeserializeOwned>(
    bytes: &[u8],
    adjust: impl FnOnce(&serde_json::Value, &mut T),
) -> Option<T> {
    let value: serde_json::Value = serde_json::from_slice(strip_bom(bytes)).ok()?;
    if value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|version| version > u64::from(SCHEMA_VERSION))
    {
        return None;
    }
    let mut doc: T = serde_json::from_value(value.clone()).ok()?;
    adjust(&value, &mut doc);
    Some(doc)
}

/// How an existing main document is treated when a save rotates it.
enum ExistingDoc {
    /// Valid JSON with no version or a supported version: rotate to `.bak`.
    Supported,
    /// Valid JSON with a newer schema version: quarantine instead of overwriting.
    Future,
    /// Not valid JSON or an unusable version: overwrite without touching `.bak`.
    Invalid,
}

fn classify_existing(bytes: &[u8]) -> ExistingDoc {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(strip_bom(bytes)) else {
        return ExistingDoc::Invalid;
    };
    match value.get("version") {
        None => ExistingDoc::Supported,
        Some(version) => match version.as_u64() {
            Some(n) if n <= u64::from(SCHEMA_VERSION) => ExistingDoc::Supported,
            Some(_) => ExistingDoc::Future,
            None => ExistingDoc::Invalid,
        },
    }
}

/// Move an unreadable file aside to `<path>.corrupt` (or `.corrupt.N` when taken).
fn quarantine(path: &Path) {
    let base = sibling(path, ".corrupt");
    let mut target = base.clone();
    let mut n = 1u32;
    while target.exists() && n < 10_000 {
        target = sibling(&base, &format!(".{n}"));
        n += 1;
    }
    let _ = fs::rename(path, &target);
}

/// Read `path`, recovering from `<path>.bak`, with a custom parser. A main that
/// exists but does not parse (or has an unsupported future schema version) is
/// quarantined to `<path>.corrupt` first. A broken `.bak` is quarantined too.
fn read_doc_parsed<T>(path: &Path, parse: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
    match fs::read(path) {
        Ok(bytes) => {
            if let Some(doc) = parse(&bytes) {
                return Some(doc);
            }
            quarantine(path);
        }
        Err(_) => { /* missing: fall through to .bak */ }
    }
    let bak = sibling(path, ".bak");
    match fs::read(&bak) {
        Ok(bytes) => {
            if let Some(doc) = parse(&bytes) {
                return Some(doc);
            }
            quarantine(&bak);
            None
        }
        Err(_) => None,
    }
}

/// Read `path`, recovering from `<path>.bak`. A main that exists but does not parse
/// (or has an unsupported future schema version) is quarantined to `<path>.corrupt`
/// first. A broken `.bak` is quarantined too.
fn read_doc<T: DeserializeOwned>(path: &Path) -> Option<T> {
    read_doc_parsed(path, parse_json::<T>)
}

/// Atomically write `value` as UTF-8 JSON (no BOM) to `path`, skipping the write when
/// the file already holds byte-identical content.
fn write_doc<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("serialize {}: {e}", path.display()))?;

    // Unchanged? Nothing to do (and no .bak churn).
    if let Ok(existing) = fs::read(path) {
        if strip_bom(&existing) == text.as_bytes() {
            return Ok(());
        }
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create config dir {}: {e}", parent.display()))?;
        }
    }

    let tmp = sibling(path, ".tmp");
    {
        let mut file =
            fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        file.write_all(text.as_bytes())
            .map_err(|e| format!("write {}: {e}", tmp.display()))?;
        let _ = file.sync_all();
    }

    // Rotate a valid supported main to .bak; quarantine a future-version main so it is
    // never overwritten or rotated over a good .bak; a corrupt main is simply
    // overwritten by the rename below.
    if let Ok(existing) = fs::read(path) {
        match classify_existing(&existing) {
            ExistingDoc::Supported => {
                let bak = sibling(path, ".bak");
                let _ = fs::rename(path, &bak);
            }
            ExistingDoc::Future => quarantine(path),
            ExistingDoc::Invalid => {}
        }
    }

    // Rename tmp into place; retry once after a short pause if the first attempt fails
    // (e.g. a scanner or editor briefly holding the file).
    let mut last_err: Option<std::io::Error> = None;
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(RENAME_RETRY_DELAY);
        }
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => last_err = Some(e),
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(format!(
        "rename {} -> {}: {}",
        tmp.display(),
        path.display(),
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".into())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        AudioRoute, Group, GroupId, OnEnter, PlaybackMode, PlaylistId, ShortcutSettings, TrackId,
        TrackSource,
    };
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "omm-core-tests-storage-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_settings() -> Settings {
        Settings {
            obs_host: "192.168.1.50".into(),
            obs_port: 4460,
            obs_password: "secret".into(),
            obs_source_name: "Music".into(),
            output_device: Some("dev-1".into()),
            output_device_name: "CABLE Input".into(),
            output_device_selected: true,
            volume: 0.35,
            default_on_enter: OnEnter::Resume,
            theme: "mocha".into(),
            minimize_to_tray: false,
            start_minimized: true,
            ytdlp_path: "C:/tools/yt-dlp.exe".into(),
            library_view: crate::api::ItemView::Box,
            playlist_view: crate::api::ItemView::Box,
            scene_transition: crate::api::SceneTransition::Cut,
            scene_transition_ms: 1200,
            pause_crossfade: false,
            track_crossfade: false,
            shortcuts: ShortcutSettings {
                play_pause: "p".into(),
                global_play_pause: "ctrl+alt+g".into(),
                global_play_pause_enabled: false,
                next: "n".into(),
                prev: "b".into(),
                stop: "s".into(),
                fullscreen: "f".into(),
                settings: "ctrl+s".into(),
                help: "f5".into(),
                shortcuts: "f3".into(),
                quit: "ctrl+shift+q".into(),
            },
            item_scale: crate::api::ItemScale::Large,
            preview_device: Some("preview-dev-1".into()),
            preview_device_name: "Speakers".into(),
            preview_volume: 0.25,
            audio_route: AudioRoute::ObsPlugin,
            obs_install_path: Some("C:/Program Files/obs-studio".into()),
            auto_manage_obs_source: false,
            source_excluded_scenes: vec!["Scene B".into(), "Scene C".into()],
            obs_source_audio_tracks: vec![2, 4],
        }
    }

    fn sample_library() -> Library {
        Library {
            tracks: vec![
                Track {
                    id: 3,
                    source: TrackSource::Local {
                        path: PathBuf::from("D:/Music/a.mp3"),
                    },
                    title: "a".into(),
                    channel: None,
                    duration_ms: Some(123_000),
                    group_id: Some(2),
                },
                Track {
                    id: 7,
                    source: TrackSource::Youtube {
                        url: "https://www.youtube.com/watch?v=abc".into(),
                    },
                    title: "YT".into(),
                    channel: Some("Chan".into()),
                    duration_ms: Some(200_000),
                    group_id: None,
                },
            ],
            groups: vec![
                Group {
                    id: 2,
                    name: "Lo-fi".into(),
                    collapsed: true,
                },
                Group {
                    id: 5,
                    name: "Empty".into(),
                    collapsed: false,
                },
            ],
        }
    }

    fn sample_playlists() -> Vec<Playlist> {
        vec![
            Playlist {
                id: 1,
                name: "Scene A".into(),
                scene: Some("Scene A".into()),
                mode: PlaybackMode::Ordered,
                on_enter: OnEnter::Resume,
                items: vec![3, 7],
                paused: true,
            },
            Playlist {
                id: 4,
                name: "Scene B".into(),
                scene: Some("Scene B".into()),
                mode: PlaybackMode::Shuffle,
                on_enter: OnEnter::Restart,
                items: vec![7],
                paused: false,
            },
        ]
    }

    fn raw_doc(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
    }

    // ------------------------------------------------------------------ round trip

    #[test]
    fn settings_round_trip() {
        let d = TempDir::new("settings-rt");
        let s = sample_settings();
        save_settings(d.path(), &s).unwrap();
        assert_eq!(load_settings(d.path()), s);
    }

    #[test]
    fn library_round_trip() {
        let d = TempDir::new("library-rt");
        let lib = sample_library();
        save_library(d.path(), &lib).unwrap();
        assert_eq!(load_library(d.path()), lib);
    }

    #[test]
    fn playlists_round_trip() {
        let d = TempDir::new("playlists-rt");
        let pls = sample_playlists();
        save_playlists(d.path(), &pls).unwrap();
        assert_eq!(load_playlists(d.path()), pls);
    }

    #[test]
    fn docs_are_versioned_and_have_no_bom() {
        assert_eq!(SCHEMA_VERSION, 8);
        let d = TempDir::new("versioned");
        save_settings(d.path(), &sample_settings()).unwrap();
        save_library(d.path(), &sample_library()).unwrap();
        save_playlists(d.path(), &sample_playlists()).unwrap();
        for (name, key) in [
            ("settings.json", "settings"),
            ("library.json", "tracks"),
            ("playlists.json", "playlists"),
        ] {
            let bytes = fs::read(d.path().join(name)).unwrap();
            assert!(
                !bytes.starts_with(&UTF8_BOM),
                "{name} must not start with a BOM"
            );
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(v["version"], SCHEMA_VERSION, "{name}");
            assert!(v.get(key).is_some(), "{name} should carry `{key}`");
        }
    }

    // ------------------------------------------------------------------ defaults

    #[test]
    fn missing_files_yield_defaults() {
        let d = TempDir::new("missing");
        assert_eq!(load_settings(d.path()), Settings::default());
        assert_eq!(load_library(d.path()), Library::default());
        assert_eq!(load_playlists(d.path()), Vec::new());
    }

    #[test]
    fn load_does_not_need_config_dir_to_exist() {
        let d = TempDir::new("nodir");
        let missing = d.path().join("does-not-exist");
        assert_eq!(load_settings(&missing), Settings::default());
        assert_eq!(load_library(&missing), Library::default());
        assert!(load_playlists(&missing).is_empty());
    }

    #[test]
    fn save_creates_missing_directory() {
        let d = TempDir::new("mkdir");
        let nested = d.path().join("a").join("b");
        save_settings(&nested, &sample_settings()).unwrap();
        assert!(nested.join("settings.json").is_file());
        assert_eq!(load_settings(&nested), sample_settings());
    }

    // ------------------------------------------------------------------ atomic writes / rotation

    #[test]
    fn rotation_leaves_previous_version_in_bak() {
        let d = TempDir::new("rotation");
        let mut s = sample_settings();
        save_settings(d.path(), &s).unwrap();
        assert!(
            !d.path().join("settings.json.bak").exists(),
            "no .bak on first save"
        );

        let first_bytes = fs::read(d.path().join("settings.json")).unwrap();
        s.volume = 0.5;
        save_settings(d.path(), &s).unwrap();

        assert_eq!(
            fs::read(d.path().join("settings.json.bak")).unwrap(),
            first_bytes
        );
        assert_eq!(load_settings(d.path()), s);
        assert!(
            !d.path().join("settings.json.tmp").exists(),
            "tmp must be renamed away"
        );
    }

    #[test]
    fn unchanged_content_skips_write_and_keeps_bak() {
        let d = TempDir::new("unchanged");
        let mut s = sample_settings();
        save_settings(d.path(), &s).unwrap();
        s.volume = 0.25;
        save_settings(d.path(), &s).unwrap();
        let main_before = fs::read(d.path().join("settings.json")).unwrap();
        let bak_before = fs::read(d.path().join("settings.json.bak")).unwrap();

        // Same content again: nothing is written, .bak is not rotated again.
        save_settings(d.path(), &s).unwrap();
        assert_eq!(
            fs::read(d.path().join("settings.json")).unwrap(),
            main_before
        );
        assert_eq!(
            fs::read(d.path().join("settings.json.bak")).unwrap(),
            bak_before
        );
    }

    #[test]
    fn corrupt_main_is_never_rotated_over_bak() {
        let d = TempDir::new("norotate");
        let s = sample_settings();
        save_settings(d.path(), &s).unwrap();
        let good = fs::read(d.path().join("settings.json")).unwrap();
        // Break the main, then save something else: .bak must stay absent.
        raw_doc(&d.path().join("settings.json"), "{ not json");
        let mut s2 = s.clone();
        s2.volume = 0.1;
        save_settings(d.path(), &s2).unwrap();
        assert!(!d.path().join("settings.json.bak").exists());
        assert_eq!(load_settings(d.path()), s2);
        // Sanity: the old good bytes weren't copied anywhere.
        assert_ne!(good, fs::read(d.path().join("settings.json")).unwrap());
    }

    // ------------------------------------------------------------------ recovery

    #[test]
    fn corrupt_main_recovers_from_bak_and_quarantines_main() {
        let d = TempDir::new("recover-bak");
        let mut s = sample_settings();
        s.obs_host = "first".into();
        save_settings(d.path(), &s).unwrap();
        let mut s2 = s.clone();
        s2.obs_host = "second".into();
        save_settings(d.path(), &s2).unwrap(); // .bak now holds `first`, main holds `second`

        raw_doc(&d.path().join("settings.json"), "{ definitely not json");
        let loaded = load_settings(d.path());
        assert_eq!(loaded.obs_host, "first", "falls back to .bak");

        let corrupted = d.path().join("settings.json.corrupt");
        assert!(corrupted.is_file(), "bad main is moved to .corrupt");
        assert_eq!(
            fs::read_to_string(&corrupted).unwrap(),
            "{ definitely not json"
        );
        assert!(
            !d.path().join("settings.json").exists(),
            "main was moved aside"
        );
    }

    #[test]
    fn corrupt_main_and_corrupt_bak_fall_back_to_defaults_with_numbered_quarantine() {
        let d = TempDir::new("recover-both-bad");
        save_settings(d.path(), &sample_settings()).unwrap();
        let mut s2 = sample_settings();
        s2.obs_host = "second".into();
        save_settings(d.path(), &s2).unwrap(); // .bak exists

        raw_doc(&d.path().join("settings.json"), "garbage-1");
        raw_doc(&d.path().join("settings.json.bak"), "garbage-2");

        assert_eq!(load_settings(d.path()), Settings::default());
        assert_eq!(
            fs::read_to_string(d.path().join("settings.json.corrupt")).unwrap(),
            "garbage-1"
        );
        assert_eq!(
            fs::read_to_string(d.path().join("settings.json.bak.corrupt")).unwrap(),
            "garbage-2"
        );
        assert!(!d.path().join("settings.json").exists());
        assert!(!d.path().join("settings.json.bak").exists());

        // A second round of corruption gets numbered names instead of overwriting.
        raw_doc(&d.path().join("settings.json"), "garbage-3");
        assert_eq!(load_settings(d.path()), Settings::default());
        assert_eq!(
            fs::read_to_string(d.path().join("settings.json.corrupt.1")).unwrap(),
            "garbage-3"
        );
        assert_eq!(
            fs::read_to_string(d.path().join("settings.json.corrupt")).unwrap(),
            "garbage-1"
        );
    }

    #[test]
    fn missing_main_loads_from_bak() {
        let d = TempDir::new("missing-main-bak");
        let s = sample_settings();
        save_settings(d.path(), &s).unwrap();
        fs::rename(
            d.path().join("settings.json"),
            d.path().join("settings.json.bak"),
        )
        .unwrap();
        assert_eq!(load_settings(d.path()), s);
    }

    #[test]
    fn corrupt_library_and_playlists_recover_independently() {
        let d = TempDir::new("recover-multi");
        let lib = sample_library();
        let pls = sample_playlists();
        save_library(d.path(), &lib).unwrap();
        save_playlists(d.path(), &pls).unwrap();

        raw_doc(&d.path().join("library.json"), "][");
        raw_doc(&d.path().join("playlists.json"), "{");
        // No .bak for either → defaults for both.
        assert_eq!(load_library(d.path()), Library::default());
        assert_eq!(load_playlists(d.path()), Vec::new());
        assert!(d.path().join("library.json.corrupt").is_file());
        assert!(d.path().join("playlists.json.corrupt").is_file());

        // Saving again works: the main files are gone (quarantined) so they are recreated.
        save_library(d.path(), &lib).unwrap();
        save_playlists(d.path(), &pls).unwrap();
        assert_eq!(load_library(d.path()), lib);
        assert_eq!(load_playlists(d.path()), pls);
    }

    #[test]
    fn future_schema_version_is_quarantined_and_falls_back_to_bak() {
        let d = TempDir::new("future-bak");
        let mut s = sample_settings();
        s.obs_host = "old".into();
        save_settings(d.path(), &s).unwrap();
        let mut s2 = s.clone();
        s2.obs_host = "second".into();
        save_settings(d.path(), &s2).unwrap(); // .bak holds "old"
        let future = r#"{ "version": 999, "settings": { "obs_host": "from-the-future" } }"#;
        raw_doc(&d.path().join("settings.json"), future);

        let loaded = load_settings(d.path());
        assert_eq!(loaded.obs_host, "old", "future main falls back to .bak");
        let quarantined = d.path().join("settings.json.corrupt");
        assert_eq!(fs::read_to_string(&quarantined).unwrap(), future);
        assert!(
            !d.path().join("settings.json").exists(),
            "future main was moved aside"
        );
    }

    #[test]
    fn future_schema_version_without_bak_yields_defaults_and_is_quarantined() {
        let d = TempDir::new("future-defaults");
        let future = SCHEMA_VERSION + 1;
        let files = [
            (
                "settings.json",
                format!(r#"{{ "version": {future}, "settings": {{ "obs_host": "future" }} }}"#),
            ),
            (
                "library.json",
                format!(
                    r#"{{ "version": {future}, "tracks": [{{ "id": 1, "kind": "local", "path": "D:/a.mp3", "title": "a" }}] }}"#
                ),
            ),
            (
                "playlists.json",
                format!(
                    r#"{{ "version": {future}, "playlists": [{{ "id": 1, "name": "A", "scene": "Scene A" }}] }}"#
                ),
            ),
        ];
        for (name, body) in &files {
            raw_doc(&d.path().join(name), body);
        }
        assert_eq!(load_settings(d.path()), Settings::default());
        assert_eq!(load_library(d.path()), Library::default());
        assert!(load_playlists(d.path()).is_empty());
        for (name, body) in &files {
            let corrupt = d.path().join(format!("{name}.corrupt"));
            assert_eq!(&fs::read_to_string(corrupt).unwrap(), body, "{name}");
        }
    }

    #[test]
    fn save_quarantines_future_main_instead_of_rotating_it_over_bak() {
        let d = TempDir::new("future-save");
        let s = sample_settings();
        save_settings(d.path(), &s).unwrap();
        let mut second = s.clone();
        second.obs_host = "second".into();
        save_settings(d.path(), &second).unwrap(); // .bak holds `s`
        let bak_before = fs::read(d.path().join("settings.json.bak")).unwrap();

        let future = r#"{ "version": 999, "settings": { "obs_host": "future" } }"#;
        raw_doc(&d.path().join("settings.json"), future);
        let mut saved = s.clone();
        saved.obs_host = "current".into();
        save_settings(d.path(), &saved).unwrap();

        assert_eq!(
            fs::read_to_string(d.path().join("settings.json.corrupt")).unwrap(),
            future,
            "future-version main is preserved in .corrupt"
        );
        assert_eq!(
            fs::read(d.path().join("settings.json.bak")).unwrap(),
            bak_before,
            "future main must not be rotated over a good .bak"
        );
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(d.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(written["version"], SCHEMA_VERSION);
        assert_eq!(load_settings(d.path()).obs_host, "current");
    }

    // ------------------------------------------------------------------ BOM tolerance

    #[test]
    fn bom_prefixed_files_load() {
        let d = TempDir::new("bom");
        let s = sample_settings();
        let lib = sample_library();
        let pls = sample_playlists();
        save_settings(d.path(), &s).unwrap();
        save_library(d.path(), &lib).unwrap();
        save_playlists(d.path(), &pls).unwrap();

        for name in ["settings.json", "library.json", "playlists.json"] {
            let p = d.path().join(name);
            let body = fs::read(&p).unwrap();
            let mut with_bom = Vec::with_capacity(body.len() + 3);
            with_bom.extend_from_slice(&UTF8_BOM);
            with_bom.extend_from_slice(&body);
            fs::write(&p, with_bom).unwrap();
        }
        assert_eq!(load_settings(d.path()), s);
        assert_eq!(load_library(d.path()), lib);
        assert_eq!(load_playlists(d.path()), pls);

        // A BOM-prefixed .bak is tolerated as well.
        let mut body = fs::read(d.path().join("settings.json")).unwrap();
        body.extend_from_slice(b"\n");
        fs::write(d.path().join("settings.json.bak"), &body).unwrap();
        fs::remove_file(d.path().join("settings.json")).unwrap();
        assert_eq!(load_settings(d.path()), s);
    }

    // ------------------------------------------------------------------ normalization

    #[test]
    fn settings_are_normalized_on_load() {
        let d = TempDir::new("norm-settings");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 1,
                "settings": {
                    "obs_host": "   ",
                    "obs_port": 0,
                    "obs_source_name": "",
                    "volume": 5.0,
                    "theme": "  Graphite ",
                    "ytdlp_path": "  C:/yt-dlp.exe  "
                }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.obs_host, "127.0.0.1");
        assert_eq!(s.obs_port, 4455);
        assert_eq!(s.obs_source_name, "Scene Music");
        assert_eq!(s.volume, 1.0);
        assert_eq!(s.theme, "graphite");
        assert_eq!(s.ytdlp_path, "C:/yt-dlp.exe");
        // Untouched fields come from defaults.
        assert_eq!(s.default_on_enter, OnEnter::Fresh);
        assert!(s.minimize_to_tray);

        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "settings": { "volume": -3.0 } }"#,
        );
        assert_eq!(load_settings(d.path()).volume, 0.0);
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "settings": { "volume": 0.5, "obs_host": " 10.0.0.2 " } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.volume, 0.5);
        assert_eq!(s.obs_host, "10.0.0.2");
    }

    #[test]
    fn playlists_are_normalized_on_load() {
        let d = TempDir::new("norm-playlists");
        raw_doc(
            &d.path().join("playlists.json"),
            r#"{
                "version": 1,
                "playlists": [
                    { "id": 1, "name": "A", "scene": "Scene 1", "mode": "ordered", "on_enter": "resume", "items": [3, 7], "paused": true },
                    { "id": 2, "name": "B", "scene": "Scene 1", "paused": false },
                    { "id": 1, "name": "DupId", "scene": "Scene 2" },
                    { "id": 3, "name": "C", "scene": "  ", "mode": "shuffle", "on_enter": "restart" },
                    { "id": 4, "name": "D", "scene": "Scene 2" },
                    { "id": 5, "name": "E", "scene": "Scene 1" }
                ]
            }"#,
        );
        let pls = load_playlists(d.path());
        let by_id: Vec<PlaylistId> = pls.iter().map(|p| p.id).collect();
        assert_eq!(
            by_id,
            vec![1, 4],
            "unbound, blank-scene and duplicate id/scene playlists are dropped"
        );

        let get = |id: PlaylistId| pls.iter().find(|p| p.id == id).unwrap();
        assert_eq!(
            get(1).scene.as_deref(),
            Some("Scene 1"),
            "first playlist for a scene keeps it"
        );
        assert_eq!(
            get(1).name,
            "Scene 1",
            "old custom playlist name is overwritten with the scene name"
        );
        // paused / on_enter / mode preserved as-is.
        assert!(get(1).paused);
        assert_eq!(get(1).mode, PlaybackMode::Ordered);
        assert_eq!(get(1).on_enter, OnEnter::Resume);
        assert_eq!(get(1).items, vec![3, 7]);
        assert_eq!(
            get(4).scene.as_deref(),
            Some("Scene 2"),
            "duplicate id was dropped before claiming Scene 2, so id 4 keeps it"
        );
        assert_eq!(get(4).name, "Scene 2");
        assert_eq!(get(4).mode, PlaybackMode::Shuffle);
        assert_eq!(get(4).on_enter, OnEnter::Fresh);
        assert!(get(4).items.is_empty());
        assert!(!get(4).paused);
        // Unknown track ids are left for the core to prune.
        assert_eq!(get(1).items, vec![3, 7]);
    }

    #[test]
    fn v1_unbound_playlists_are_dropped_on_load() {
        let d = TempDir::new("v1-unbound");
        raw_doc(
            &d.path().join("playlists.json"),
            r#"{
                "version": 1,
                "playlists": [
                    { "id": 1, "name": "Unbound", "items": [3] },
                    { "id": 2, "name": "Blank", "scene": "   ", "mode": "ordered" },
                    { "id": 3, "name": "Bound", "scene": " Scene 1 ", "items": [7] },
                    { "id": 4, "name": "DupScene", "scene": "Scene 1" }
                ]
            }"#,
        );
        let pls = load_playlists(d.path());
        let ids: Vec<PlaylistId> = pls.iter().map(|p| p.id).collect();
        assert_eq!(
            ids,
            vec![3],
            "only the first playlist bound to Scene 1 survives"
        );
        assert_eq!(pls[0].scene.as_deref(), Some("Scene 1"), "scene is trimmed");
        assert_eq!(pls[0].name, "Scene 1", "name follows the trimmed scene");
        assert_eq!(pls[0].items, vec![7]);
    }

    #[test]
    fn library_groups_are_normalized_on_load() {
        let d = TempDir::new("norm-library");
        raw_doc(
            &d.path().join("library.json"),
            r#"{
                "version": 1,
                "tracks": [
                    { "id": 1, "kind": "local", "path": "D:/a.mp3", "title": "a", "group_id": 2 },
                    { "id": 2, "kind": "local", "path": "D:/b.mp3", "title": "b", "group_id": 99 },
                    { "id": 3, "kind": "youtube", "url": "https://youtu.be/x", "title": "c", "group_id": 1 }
                ],
                "groups": [
                    { "id": 1, "name": "First" },
                    { "id": 2, "name": "Second", "collapsed": true },
                    { "id": 1, "name": "Dup" }
                ]
            }"#,
        );
        let lib = load_library(d.path());
        assert_eq!(lib.groups.len(), 2, "duplicate group id dropped");
        assert_eq!(lib.groups[0].name, "First", "first group with the id wins");
        assert_eq!(
            lib.tracks[0].group_id,
            Some(2),
            "valid group reference kept"
        );
        assert_eq!(
            lib.tracks[1].group_id, None,
            "dangling group reference cleared"
        );
        assert_eq!(lib.tracks[2].group_id, Some(1));
    }

    #[test]
    fn partial_documents_fill_missing_fields_with_defaults() {
        let d = TempDir::new("partial");
        raw_doc(&d.path().join("library.json"), r#"{ "version": 1 }"#);
        raw_doc(&d.path().join("playlists.json"), r#"{ "version": 1 }"#);
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 1, "settings": { "volume": 0.4 } }"#,
        );
        assert_eq!(load_library(d.path()), Library::default());
        assert!(load_playlists(d.path()).is_empty());
        let s = load_settings(d.path());
        assert_eq!(s.volume, 0.4);
        assert_eq!(s.obs_port, 4455);
        assert_eq!(s.obs_source_name, "Scene Music");
    }

    #[test]
    fn playlist_entry_without_defaults_still_loads() {
        let d = TempDir::new("pl-minimal");
        raw_doc(
            &d.path().join("playlists.json"),
            r#"{ "version": 1, "playlists": [
                { "id": 9, "name": "Min", "scene": "Scene 9" },
                { "id": 10, "name": "Unbound" }
            ] }"#,
        );
        let pls = load_playlists(d.path());
        assert_eq!(pls.len(), 1, "unbound minimal entry is dropped");
        assert_eq!(pls[0].id, 9);
        assert_eq!(
            pls[0].name, "Scene 9",
            "name is normalized to the bound scene"
        );
        assert_eq!(pls[0].scene.as_deref(), Some("Scene 9"));
        assert_eq!(pls[0].mode, PlaybackMode::Shuffle);
        assert_eq!(pls[0].on_enter, OnEnter::Fresh);
        assert!(pls[0].items.is_empty());
        assert!(!pls[0].paused);
    }

    #[test]
    fn v1_settings_without_new_fields_get_new_defaults_and_clamp_transition() {
        let d = TempDir::new("v1-defaults");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 1,
                "settings": {
                    "obs_host": "127.0.0.1",
                    "obs_port": 4455,
                    "obs_password": "",
                    "obs_source_name": "Scene Music",
                    "output_device": null,
                    "output_device_name": "",
                    "volume": 0.8,
                    "default_on_enter": "fresh",
                    "theme": "graphite",
                    "minimize_to_tray": true,
                    "start_minimized": false,
                    "ytdlp_path": ""
                }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.library_view, crate::api::ItemView::List);
        assert_eq!(s.playlist_view, crate::api::ItemView::List);
        assert_eq!(s.scene_transition, crate::api::SceneTransition::Crossfade);
        assert_eq!(s.scene_transition_ms, 500);

        // Out-of-range crossfade length is clamped to SCENE_TRANSITION_MAX_MS on load.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 1, "settings": { "scene_transition_ms": 99999 } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.scene_transition_ms, crate::api::SCENE_TRANSITION_MAX_MS);
        assert_eq!(s.scene_transition_ms, 2000);
    }

    #[test]
    fn v2_settings_without_new_fields_get_v3_defaults() {
        let d = TempDir::new("v2-defaults");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 2,
                "settings": {
                    "obs_host": "127.0.0.1",
                    "obs_port": 4455,
                    "obs_password": "",
                    "obs_source_name": "Scene Music",
                    "output_device": null,
                    "output_device_name": "",
                    "volume": 0.8,
                    "default_on_enter": "fresh",
                    "theme": "graphite",
                    "minimize_to_tray": true,
                    "start_minimized": false,
                    "ytdlp_path": "",
                    "library_view": "list",
                    "playlist_view": "list",
                    "scene_transition": "crossfade",
                    "scene_transition_ms": 500
                }
            }"#,
        );
        let s = load_settings(d.path());
        assert!(s.pause_crossfade, "v3 pause crossfade defaults to on");
        assert!(s.track_crossfade, "v3 track crossfade defaults to on");
        assert_eq!(s.shortcuts, ShortcutSettings::default());
        assert_eq!(s.shortcuts.shortcuts, "f2");
        assert_eq!(s.volume, 0.8);
        assert_eq!(s.scene_transition_ms, 500);
    }

    #[test]
    fn v3_settings_without_item_scale_get_v4_default_mid() {
        let d = TempDir::new("v3-defaults");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 3,
                "settings": { "volume": 0.6, "theme": "mocha" }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.volume, 0.6);
        assert_eq!(s.theme, "mocha");
        assert_eq!(s.item_scale, crate::api::ItemScale::Mid);

        // A v4 file with the new preset loads it.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 4, "settings": { "item_scale": "large" } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.item_scale, crate::api::ItemScale::Large);

        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 4, "settings": { "item_scale": "small" } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.item_scale, crate::api::ItemScale::Small);

        // Older v4 files that still carry the removed per-panel scale fields fall back to Mid.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 4,
                "settings": { "library_item_scale": 1.25, "playlist_item_scale": 0.9 }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.item_scale, crate::api::ItemScale::Mid);
    }

    #[test]
    fn v4_settings_without_preview_fields_get_v5_defaults() {
        let d = TempDir::new("v4-defaults");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 4,
                "settings": { "volume": 0.7, "item_scale": "large" }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.volume, 0.7);
        assert_eq!(s.item_scale, crate::api::ItemScale::Large);
        assert_eq!(s.preview_device, None);
        assert_eq!(s.preview_device_name, "");
        assert_eq!(s.preview_volume, 0.5);
        assert!(!s.output_device_selected);
    }

    #[test]
    fn v5_settings_round_trip_preview_fields() {
        let d = TempDir::new("v5-preview");
        let mut s = sample_settings();
        s.item_scale = crate::api::ItemScale::Small;
        s.preview_device = Some("preview-dev-2".into());
        s.preview_device_name = "Headphones".into();
        s.preview_volume = 0.25;
        save_settings(d.path(), &s).unwrap();

        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(d.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(written["version"], SCHEMA_VERSION);
        assert_eq!(written["settings"]["preview_device"], "preview-dev-2");
        assert_eq!(written["settings"]["preview_device_name"], "Headphones");
        assert_eq!(written["settings"]["preview_volume"], 0.25);
        assert_eq!(written["settings"]["item_scale"], "small");

        let loaded = load_settings(d.path());
        assert_eq!(loaded.preview_device.as_deref(), Some("preview-dev-2"));
        assert_eq!(loaded.preview_device_name, "Headphones");
        assert_eq!(loaded.preview_volume, 0.25);
        assert_eq!(loaded, s);

        // A v5 file with a null device (system default) loads as None.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 5, "settings": { "preview_device": null, "preview_volume": 0.75 } }"#,
        );
        let loaded = load_settings(d.path());
        assert_eq!(loaded.preview_device, None);
        assert_eq!(loaded.preview_volume, 0.75);
    }

    #[test]
    fn v5_settings_default_output_device_selected_false() {
        let d = TempDir::new("v5-output-device");
        // Explicit `null` output device in a v5 file is not an explicit user choice.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 5, "settings": { "output_device": null, "output_device_name": "" } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.output_device, None);
        assert!(!s.output_device_selected);

        // A v5 file with no output-device fields at all also defaults to false.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 5, "settings": { "volume": 0.6 } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.volume, 0.6);
        assert!(!s.output_device_selected);
    }

    #[test]
    fn v6_round_trip_preserves_explicit_output_device_selection() {
        let d = TempDir::new("v6-output-device");

        // Explicit Windows default: output_device None + selected true survives save/load.
        let default_choice = Settings {
            output_device: None,
            output_device_name: String::new(),
            output_device_selected: true,
            ..Settings::default()
        };
        save_settings(d.path(), &default_choice).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(d.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(written["version"], SCHEMA_VERSION);
        assert!(written["settings"]["output_device"].is_null());
        assert_eq!(written["settings"]["output_device_selected"], true);
        let loaded = load_settings(d.path());
        assert_eq!(loaded.output_device, None);
        assert!(loaded.output_device_selected);
        assert_eq!(loaded, default_choice);

        // Explicit endpoint id + selected true also round-trips.
        let endpoint_choice = Settings {
            output_device: Some("dev-42".into()),
            output_device_name: "Speakers".into(),
            output_device_selected: true,
            ..Settings::default()
        };
        save_settings(d.path(), &endpoint_choice).unwrap();
        let loaded = load_settings(d.path());
        assert_eq!(loaded.output_device.as_deref(), Some("dev-42"));
        assert!(loaded.output_device_selected);
        assert_eq!(loaded, endpoint_choice);
    }

    #[test]
    fn fresh_settings_default_to_obs_plugin_and_v1_to_v6_migrate_to_cable() {
        let d = TempDir::new("fresh-route-default");
        // Missing settings file: fresh install uses the direct OBS plugin route.
        assert_eq!(Settings::default().audio_route, AudioRoute::ObsPlugin);
        assert_eq!(load_settings(d.path()).audio_route, AudioRoute::ObsPlugin);

        // v1–v6 files predate the field: those users were on VB-Audio, stay there.
        for version in 1..=6 {
            raw_doc(
                &d.path().join("settings.json"),
                &format!(
                    r#"{{ "version": {version}, "settings": {{ "volume": 0.6, "theme": "mocha" }} }}"#
                ),
            );
            let s = load_settings(d.path());
            assert_eq!(s.volume, 0.6, "v{version}");
            assert_eq!(s.theme, "mocha", "v{version}");
            assert_eq!(
                s.audio_route,
                AudioRoute::Cable,
                "v{version} without audio_route migrates to cable"
            );
            assert_eq!(
                s.obs_install_path, None,
                "v{version} has no OBS install path"
            );
        }
    }

    #[test]
    fn v6_explicit_audio_route_key_is_respected_on_load() {
        let d = TempDir::new("v6-route-present");
        // Even a pre-v7 file that somehow carries the key keeps its explicit value.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 6, "settings": { "audio_route": "obs_plugin" } }"#,
        );
        assert_eq!(load_settings(d.path()).audio_route, AudioRoute::ObsPlugin);
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 6, "settings": { "audio_route": "cable" } }"#,
        );
        assert_eq!(load_settings(d.path()).audio_route, AudioRoute::Cable);
    }

    #[test]
    fn v7_round_trip_preserves_audio_route_and_obs_install_path() {
        let d = TempDir::new("v7-f01");
        let s = Settings {
            audio_route: AudioRoute::ObsPlugin,
            obs_install_path: Some("C:\\Program Files\\obs-studio".into()),
            ..Settings::default()
        };
        save_settings(d.path(), &s).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(d.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(written["version"], SCHEMA_VERSION);
        assert_eq!(written["settings"]["audio_route"], "obs_plugin");
        assert_eq!(
            written["settings"]["obs_install_path"],
            "C:\\Program Files\\obs-studio"
        );

        let loaded = load_settings(d.path());
        assert_eq!(loaded.audio_route, AudioRoute::ObsPlugin);
        assert_eq!(
            loaded.obs_install_path.as_deref(),
            Some("C:\\Program Files\\obs-studio")
        );
        assert_eq!(loaded, s);
    }

    #[test]
    fn v7_settings_normalize_install_path_and_route_defaults_and_fallbacks() {
        let d = TempDir::new("v7-normalize");

        // v7 with the key missing behaves like a fresh install: ObsPlugin default.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 7, "settings": { "obs_install_path": "   " } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.obs_install_path, None, "blank path collapses to None");
        assert_eq!(s.audio_route, AudioRoute::ObsPlugin);

        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 7, "settings": { "obs_install_path": "  D:/OBS/Portable  " } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(
            s.obs_install_path.as_deref(),
            Some("D:/OBS/Portable"),
            "path is trimmed but not mangled"
        );
        assert_eq!(s.audio_route, AudioRoute::ObsPlugin);

        // Unknown route falls back to the default ObsPlugin.
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 7, "settings": { "audio_route": "not_a_route" } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.audio_route, AudioRoute::ObsPlugin);

        // Explicit v7 routes stay as saved (cable, obs_plugin) and survive normalize.
        for (raw, want) in [
            ("cable", AudioRoute::Cable),
            ("obs_plugin", AudioRoute::ObsPlugin),
        ] {
            raw_doc(
                &d.path().join("settings.json"),
                &format!(r#"{{ "version": 7, "settings": {{ "audio_route": "{raw}" }} }}"#),
            );
            let mut s = load_settings(d.path());
            assert_eq!(s.audio_route, want, "{raw}");
            s.normalize();
            assert_eq!(s.audio_route, want, "{raw} survives normalize");
        }
    }

    #[test]
    fn non_string_audio_route_values_do_not_fail_the_whole_settings_file() {
        let d = TempDir::new("route-non-string");
        for value in [
            "5",
            "-3",
            "1.5",
            "true",
            "false",
            "[]",
            r#"["cable"]"#,
            "{}",
            r#"{"cable": true}"#,
        ] {
            raw_doc(
                &d.path().join("settings.json"),
                &format!(
                    r#"{{ "version": 7, "settings": {{ "audio_route": {value}, "volume": 0.6, "theme": "mocha", "obs_source_name": "My Tunes" }} }}"#
                ),
            );
            let s = load_settings(d.path());
            assert_eq!(s.audio_route, AudioRoute::ObsPlugin, "{value}");
            assert_eq!(s.volume, 0.6, "{value}: rest of settings survived");
            assert_eq!(s.theme, "mocha", "{value}");
            assert_eq!(s.obs_source_name, "My Tunes", "{value}");
            assert!(
                !d.path().join("settings.json.corrupt").exists(),
                "{value}: settings.json must not be quarantined"
            );
        }
    }

    #[test]
    fn v8_source_management_defaults_in_fresh_settings() {
        let s = Settings::default();
        assert!(s.auto_manage_obs_source, "auto management defaults on");
        assert!(s.source_excluded_scenes.is_empty());
        assert_eq!(s.obs_source_audio_tracks, vec![1], "default Track 1");
    }

    #[test]
    fn v7_settings_load_v8_source_fields_with_defaults() {
        let d = TempDir::new("v7-to-v8");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 7, "settings": { "audio_route": "cable", "obs_source_name": "My Tunes" } }"#,
        );
        let s = load_settings(d.path());
        assert!(s.auto_manage_obs_source, "v8 default: auto manage on");
        assert!(
            s.source_excluded_scenes.is_empty(),
            "v8 default: no exclusions"
        );
        assert_eq!(s.obs_source_audio_tracks, vec![1], "v8 default: Track 1");
        assert_eq!(s.audio_route, AudioRoute::Cable, "v7 route preserved");
        assert_eq!(s.obs_source_name, "My Tunes");
    }

    #[test]
    fn source_exclusions_and_audio_tracks_are_normalized_on_load() {
        let d = TempDir::new("v8-normalize");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 8,
                "settings": {
                    "source_excluded_scenes": [" Scene 1 ", "", "Scene 1", "Scene 2", "  ", "Scene 2"],
                    "obs_source_audio_tracks": [6, 0, 2, 2, 9, 4, 1, 7]
                }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.source_excluded_scenes, vec!["Scene 1", "Scene 2"]);
        assert_eq!(s.obs_source_audio_tracks, vec![1, 2, 4, 6]);

        // An explicitly empty track selection stays empty (no tracks assigned).
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 8, "settings": { "obs_source_audio_tracks": [], "auto_manage_obs_source": false } }"#,
        );
        let s = load_settings(d.path());
        assert!(s.obs_source_audio_tracks.is_empty());
        assert!(!s.auto_manage_obs_source);
    }

    #[test]
    fn malformed_audio_track_values_do_not_quarantine_settings() {
        let d = TempDir::new("v8-tracks-tolerant");
        for (bad, want) in [
            (r#"[-1]"#, vec![1u8]),
            (r#"[300]"#, vec![1]),
            (r#""2,4""#, vec![1]),
            (r#"{"1":true}"#, vec![1]),
            (r#"5"#, vec![1]),
            (r#"null"#, vec![1]),
            (r#"[0, 9]"#, vec![1]),
            (r#"["2", null, 4]"#, vec![4]),
        ] {
            raw_doc(
                &d.path().join("settings.json"),
                &format!(
                    r#"{{ "version": 8, "settings": {{ "obs_source_audio_tracks": {bad}, "volume": 0.42, "theme": "mocha", "obs_source_name": "Kept" }} }}"#
                ),
            );
            let s = load_settings(d.path());
            assert_eq!(s.obs_source_audio_tracks, want, "{bad}");
            assert_eq!(s.volume, 0.42, "other fields survive {bad}");
            assert_eq!(s.theme, "mocha", "other fields survive {bad}");
            assert_eq!(s.obs_source_name, "Kept", "other fields survive {bad}");
            assert!(
                !d.path().join("settings.json.corrupt").exists(),
                "tolerated value must not quarantine settings: {bad}"
            );
        }
    }

    #[test]
    fn v8_source_settings_round_trip_through_disk() {
        let d = TempDir::new("v8-roundtrip");
        let mut s = Settings {
            auto_manage_obs_source: false,
            source_excluded_scenes: vec!["Scene 3".into(), "Scene 1".into()],
            obs_source_audio_tracks: vec![1, 3, 6],
            ..Settings::default()
        };
        save_settings(d.path(), &s).unwrap();
        assert_eq!(load_settings(d.path()), s);
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(d.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(written["version"], 8);
        assert_eq!(written["settings"]["auto_manage_obs_source"], false);
        assert_eq!(
            written["settings"]["source_excluded_scenes"],
            serde_json::json!(["Scene 3", "Scene 1"])
        );
        assert_eq!(
            written["settings"]["obs_source_audio_tracks"],
            serde_json::json!([1, 3, 6])
        );

        s.obs_source_audio_tracks = vec![5, 5, 0, 2];
        s.source_excluded_scenes = vec![" Scene X ".into(), "".into(), "Scene X".into()];
        s.normalize();
        assert_eq!(s.obs_source_audio_tracks, vec![2, 5]);
        assert_eq!(s.source_excluded_scenes, vec!["Scene X"]);
    }

    #[test]
    fn future_v9_settings_are_quarantined() {
        let d = TempDir::new("v9-quarantine");
        let body = r#"{ "version": 9, "settings": { "obs_host": "from-v9", "auto_manage_obs_source": false } }"#;
        raw_doc(&d.path().join("settings.json"), body);
        assert_eq!(load_settings(d.path()), Settings::default());
        assert_eq!(
            fs::read_to_string(d.path().join("settings.json.corrupt")).unwrap(),
            body
        );
        assert!(!d.path().join("settings.json").exists());
    }

    #[test]
    fn v2_playlist_custom_names_migrate_to_scene_names() {
        let d = TempDir::new("v2-playlists");
        raw_doc(
            &d.path().join("playlists.json"),
            r#"{
                "version": 2,
                "playlists": [
                    { "id": 1, "name": "Chill Vibes", "scene": " Scene A ", "items": [3] },
                    { "id": 2, "name": "Gaming", "scene": "Scene B", "paused": true }
                ]
            }"#,
        );
        let pls = load_playlists(d.path());
        assert_eq!(pls.len(), 2);
        assert_eq!(pls[0].name, "Scene A");
        assert_eq!(pls[0].scene.as_deref(), Some("Scene A"));
        assert_eq!(pls[1].name, "Scene B");
        assert_eq!(pls[1].scene.as_deref(), Some("Scene B"));
        assert!(pls[1].paused);
    }

    #[test]
    fn shortcut_bindings_are_trimmed_and_lowercased_on_load() {
        let d = TempDir::new("shortcuts-normalize");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 3,
                "settings": {
                    "shortcuts": {
                        "play_pause": "  Space ",
                        "global_play_pause": " CTRL + Alt + P ",
                        "global_play_pause_enabled": false,
                        "next": " Ctrl+Right ",
                        "prev": "CTRL+LEFT",
                        "stop": "  ",
                        "fullscreen": "BackQuote",
                        "settings": "Ctrl+Comma",
                        "help": "F1",
                        "quit": "Ctrl+Q"
                    }
                }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.shortcuts.play_pause, "space");
        assert_eq!(s.shortcuts.global_play_pause, "ctrl+alt+p");
        assert!(!s.shortcuts.global_play_pause_enabled);
        assert_eq!(s.shortcuts.next, "ctrl+right");
        assert_eq!(s.shortcuts.prev, "ctrl+left");
        assert_eq!(s.shortcuts.stop, "", "blank binding stays unbound");
        assert_eq!(s.shortcuts.fullscreen, "backquote");
        assert_eq!(s.shortcuts.settings, "ctrl+comma");
        assert_eq!(s.shortcuts.help, "f1");
        assert_eq!(s.shortcuts.shortcuts, "f2", "missing binding gets default");
        assert_eq!(s.shortcuts.quit, "ctrl+q");
        // New toggles are independent of each other.
        assert!(s.pause_crossfade);
        assert!(s.track_crossfade);
        assert_eq!(
            s.shortcuts.binding(crate::api::ShortcutAction::Next),
            "ctrl+right"
        );
        assert!(!s
            .shortcuts
            .is_enabled(crate::api::ShortcutAction::GlobalPlayPause));
        assert!(s
            .shortcuts
            .is_enabled(crate::api::ShortcutAction::PlayPause));
    }

    #[test]
    fn shortcut_aliases_canonicalize_on_load_and_invalid_stays_lowercased() {
        let d = TempDir::new("shortcuts-aliases");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{
                "version": 4,
                "settings": {
                    "shortcuts": {
                        "play_pause": " Control + Option + P ",
                        "global_play_pause": "alt + win + ctrl + spacebar",
                        "next": "ctrl + ctrl + q",
                        "prev": "  ALT + CTRL + LEFT  "
                    }
                }
            }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.shortcuts.play_pause, "ctrl+alt+p");
        assert_eq!(s.shortcuts.global_play_pause, "ctrl+alt+super+space");
        assert_eq!(
            s.shortcuts.next, "ctrl + ctrl + q",
            "invalid duplicate modifiers stay trimmed lowercase raw text"
        );
        assert_eq!(s.shortcuts.prev, "ctrl+alt+left");
        // Canonicalized storage now conflicts correctly through aliases too.
        assert_eq!(
            s.shortcuts.enabled_conflict(
                crate::api::ShortcutAction::GlobalPlayPause,
                "option+control+p"
            ),
            Some(crate::api::ShortcutAction::PlayPause)
        );
    }

    #[test]
    fn partial_shortcuts_object_fills_missing_bindings_with_defaults() {
        let d = TempDir::new("shortcuts-partial");
        raw_doc(
            &d.path().join("settings.json"),
            r#"{ "version": 3, "settings": { "shortcuts": { "play_pause": "enter" } } }"#,
        );
        let s = load_settings(d.path());
        assert_eq!(s.shortcuts.play_pause, "enter");
        assert_eq!(
            s.shortcuts.global_play_pause,
            ShortcutSettings::default().global_play_pause
        );
        assert_eq!(s.shortcuts.shortcuts, "f2");
        assert_eq!(s.shortcuts.quit, "ctrl+q");
        assert!(s.shortcuts.global_play_pause_enabled);
    }

    // ------------------------------------------------------------------ custom themes

    fn theme_json(name: &str, accent: &str) -> String {
        format!(
            r##"{{
                "name": "{name}",
                "light": false,
                "bg": "#101010",
                "panel": "#202020",
                "panel_deep": "#303030",
                "card": "#404040",
                "card_hover": "#505050",
                "field": "#606060",
                "border": "#707070",
                "border_soft": "#808080",
                "text": "#e0e0e0",
                "muted": "#b0b0b0",
                "faint": "#909090",
                "accent": "{accent}",
                "accent_soft": "#123456",
                "purple": "#aabbcc",
                "amber": "#ddeeff",
                "red": "#ff0000"
            }}"##
        )
    }

    fn valid_palette() -> ThemePalette {
        serde_json::from_str::<ThemePalette>(&theme_json("Test", "#0097ff")).unwrap()
    }

    #[test]
    fn custom_themes_load_missing_dir_quietly() {
        let d = TempDir::new("themes-missing");
        let (themes, warnings) = load_custom_themes(d.path());
        assert!(themes.is_empty());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes_dir(d.path()), d.path().join("themes"));
    }

    #[test]
    fn import_custom_theme_writes_normalized_file_and_loads_it() {
        let d = TempDir::new("theme-import");
        let src_dir = d.path().join("incoming");
        fs::create_dir_all(&src_dir).unwrap();
        let src = src_dir.join("Ocean-Blue.json");
        fs::write(&src, theme_json("  Ocean Blue  ", "#0097FF")).unwrap();
        let imported = import_custom_theme(d.path(), &src).unwrap();
        assert_eq!(imported.id, "ocean-blue");
        assert_eq!(imported.palette.name, "Ocean Blue", "name trimmed");
        assert_eq!(imported.palette.accent, "#0097FF");

        let dest = themes_dir(d.path()).join("ocean-blue.json");
        assert!(dest.is_file());
        let written: serde_json::Value = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
        assert_eq!(written["id"], "ocean-blue");
        assert_eq!(written["name"], "Ocean Blue");
        assert_eq!(written["light"], false);
        assert_eq!(written["bg"], "#101010");

        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].id, "ocean-blue");
        assert_eq!(themes[0].palette, imported.palette);
        assert_eq!(themes[0].palette.display_name("ocean-blue"), "Ocean Blue");
    }

    #[test]
    fn import_custom_theme_rejects_bad_json_blank_name_ids_colors_and_builtins() {
        let d = TempDir::new("theme-reject");
        let src_dir = d.path().join("incoming");
        fs::create_dir_all(&src_dir).unwrap();

        let not_json = src_dir.join("NotJson.json");
        fs::write(&not_json, "{ nope").unwrap();
        assert!(import_custom_theme(d.path(), &not_json).is_err());

        let missing_field = src_dir.join("Missing.json");
        fs::write(
            &missing_field,
            r##"{ "name": "x", "light": false, "bg": "#000000" }"##,
        )
        .unwrap();
        let err = import_custom_theme(d.path(), &missing_field).unwrap_err();
        assert!(err.contains("Missing"), "useful error: {err}");

        let bad_color = src_dir.join("BadColor.json");
        fs::write(&bad_color, theme_json("Bad", "not-a-color")).unwrap();
        let err = import_custom_theme(d.path(), &bad_color).unwrap_err();
        assert!(err.contains("accent"), "{err}");

        let short_hex = src_dir.join("ShortHex.json");
        fs::write(&short_hex, theme_json("Short", "#fff")).unwrap();
        assert!(import_custom_theme(d.path(), &short_hex).is_err());

        let builtin = src_dir.join("Graphite.json");
        fs::write(&builtin, theme_json("Graphite", "#0097ff")).unwrap();
        let err = import_custom_theme(d.path(), &builtin).unwrap_err();
        assert!(
            err.contains("built-in") && err.contains("graphite"),
            "{err}"
        );
        for promoted in ["Ember", "Lavender-Haze"] {
            let file = src_dir.join(format!("{promoted}.json"));
            fs::write(&file, theme_json(promoted, "#0097ff")).unwrap();
            let err = import_custom_theme(d.path(), &file).unwrap_err();
            assert!(err.contains("built-in"), "{promoted}: {err}");
        }

        let bad_id = src_dir.join("bad theme!.json");
        fs::write(&bad_id, theme_json("Bad", "#0097ff")).unwrap();
        assert!(import_custom_theme(d.path(), &bad_id).is_err());

        let huge = src_dir.join("Huge.json");
        fs::write(&huge, vec![b' '; (MAX_THEME_FILE_BYTES + 1) as usize]).unwrap();
        let err = import_custom_theme(d.path(), &huge).unwrap_err();
        assert!(err.contains("large"), "{err}");

        // The source missing / being a directory is rejected.
        assert!(import_custom_theme(d.path(), &src_dir.join("missing.json")).is_err());
        assert!(import_custom_theme(d.path(), &src_dir).is_err());
        assert!(!themes_dir(d.path()).exists(), "nothing written on failure");
    }

    #[test]
    fn import_custom_theme_overwrites_existing_same_id() {
        let d = TempDir::new("theme-overwrite");
        let src_dir = d.path().join("incoming");
        fs::create_dir_all(&src_dir).unwrap();
        let src = src_dir.join("Nord.json");
        fs::write(&src, theme_json("Nord", "#111111")).unwrap();
        assert_eq!(
            import_custom_theme(d.path(), &src).unwrap().palette.accent,
            "#111111"
        );

        fs::write(&src, theme_json("Nord Updated", "#222222")).unwrap();
        let updated = import_custom_theme(d.path(), &src).unwrap();
        assert_eq!(updated.palette.accent, "#222222");
        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].palette.name, "Nord Updated");
        assert_eq!(themes[0].palette.accent, "#222222");
    }

    #[test]
    fn importing_the_existing_destination_file_is_a_safe_noop() {
        let d = TempDir::new("theme-self");
        let src_dir = d.path().join("incoming");
        fs::create_dir_all(&src_dir).unwrap();
        let src = src_dir.join("Forest.json");
        fs::write(&src, theme_json("Forest", "#00ff00")).unwrap();
        import_custom_theme(d.path(), &src).unwrap();

        let dest = themes_dir(d.path()).join("forest.json");
        let before = fs::read(&dest).unwrap();
        let again = import_custom_theme(d.path(), &dest).unwrap();
        assert_eq!(again.id, "forest");
        assert_eq!(again.palette.accent, "#00ff00");
        assert_eq!(fs::read(&dest).unwrap(), before, "dest untouched");
        assert!(
            !themes_dir(d.path()).join("forest.json.bak").exists(),
            "no backup churn on self-import"
        );
    }

    #[test]
    fn save_custom_theme_creates_missing_dir_writes_flat_shape_and_loads_it() {
        let d = TempDir::new("theme-save-new");
        assert!(!themes_dir(d.path()).exists());
        let mut palette = valid_palette();
        palette.name = "  Aurora  ".into();
        palette.accent = "#00ffaa".into();
        let saved = save_custom_theme(d.path(), "  My-Aurora_1  ", &palette).unwrap();
        assert_eq!(saved.id, "my-aurora_1");
        assert_eq!(saved.palette.name, "Aurora");
        assert_eq!(saved.palette.accent, "#00ffaa");

        let dest = themes_dir(d.path()).join("my-aurora_1.json");
        assert!(dest.is_file(), "themes dir created and file written");
        let written: serde_json::Value = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
        let obj = written.as_object().unwrap();
        assert_eq!(written["id"], "my-aurora_1");
        assert_eq!(written["name"], "Aurora");
        assert_eq!(written["light"], false);
        assert_eq!(written["bg"], "#101010");
        assert_eq!(written["accent"], "#00ffaa");
        assert!(written.get("palette").is_none(), "palette is flattened");
        assert_eq!(obj.len(), 19, "id + 18 flattened ThemePalette fields");

        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes, vec![saved]);
        let parsed: ThemePalette = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
        assert_eq!(parsed.name, "Aurora");
        assert_eq!(parsed.accent, "#00ffaa");
    }

    #[test]
    fn save_custom_theme_allows_empty_name_falling_back_to_id() {
        let d = TempDir::new("theme-save-noname");
        let mut palette = valid_palette();
        palette.name = "   ".into();
        let saved = save_custom_theme(d.path(), "quiet", &palette).unwrap();
        assert_eq!(saved.palette.name, "", "name trimmed to empty");
        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes, vec![saved]);
        assert_eq!(themes[0].palette.display_name("quiet"), "quiet");
    }

    #[test]
    fn save_custom_theme_overwrites_same_id_and_coexists_with_others() {
        let d = TempDir::new("theme-save-edit");
        let mut first = valid_palette();
        first.name = "Ocean".into();
        first.accent = "#111111".into();
        save_custom_theme(d.path(), "ocean", &first).unwrap();

        let mut second = valid_palette();
        second.name = "Forest".into();
        second.accent = "#00ff00".into();
        save_custom_theme(d.path(), "forest", &second).unwrap();

        // Overwrite (edit) an existing custom theme: updated palette, same id.
        let mut edited = valid_palette();
        edited.name = "Ocean Night".into();
        edited.accent = "#222222".into();
        edited.light = true;
        let updated = save_custom_theme(d.path(), "OCEAN", &edited).unwrap();
        assert_eq!(updated.id, "ocean");
        assert!(updated.palette.light);

        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        let ids: Vec<&str> = themes.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["forest", "ocean"], "both themes coexist, sorted");
        let ocean = themes.iter().find(|t| t.id == "ocean").unwrap();
        assert_eq!(ocean.palette.name, "Ocean Night");
        assert_eq!(ocean.palette.accent, "#222222");
        assert!(ocean.palette.light);

        // No stray temp file and saving identical content is a safe no-op.
        let ocean_path = themes_dir(d.path()).join("ocean.json");
        assert!(!themes_dir(d.path()).join("ocean.json.tmp").exists());
        let before = fs::read(&ocean_path).unwrap();
        save_custom_theme(d.path(), "ocean", &edited).unwrap();
        assert_eq!(fs::read(&ocean_path).unwrap(), before);
    }

    #[test]
    fn save_custom_theme_rejects_builtin_invalid_ids_and_bad_palettes_without_writing() {
        let d = TempDir::new("theme-save-reject");
        let palette = valid_palette();

        for builtin in [
            "graphite",
            "Graphite",
            "  MOCHA  ",
            "latte",
            "ember",
            "  EMBER ",
            "lavender-haze",
            "Lavender-Haze",
            "nordic-frost",
            "oatgrass",
            "mosslight",
            "foundry",
        ] {
            let err = save_custom_theme(d.path(), builtin, &palette).unwrap_err();
            assert!(
                err.contains("built-in") && err.contains("choose another name"),
                "{builtin}: {err}"
            );
        }
        let err = save_custom_theme(d.path(), "  LATTE ", &palette).unwrap_err();
        assert!(err.contains("'latte' is a built-in"), "{err}");
        let err = save_custom_theme(d.path(), "ember", &palette).unwrap_err();
        assert!(err.contains("'ember' is a built-in"), "{err}");
        let err = save_custom_theme(d.path(), " Lavender-Haze ", &palette).unwrap_err();
        assert!(err.contains("'lavender-haze' is a built-in"), "{err}");
        assert!(!themes_dir(d.path()).exists(), "nothing written");

        for bad in ["", "   ", "bad id", "bad/id", "../evil", "a.b", "caf\u{e9}"] {
            let err = save_custom_theme(d.path(), bad, &palette).unwrap_err();
            assert!(err.contains("Theme id"), "{bad:?}: {err}");
        }
        let long = "a".repeat(MAX_THEME_ID_LEN + 1);
        let err = save_custom_theme(d.path(), &long, &palette).unwrap_err();
        assert!(err.contains("too long") && err.contains("64"), "{err}");
        // Exactly 64 characters is accepted.
        let max = "b".repeat(MAX_THEME_ID_LEN);
        let saved = save_custom_theme(d.path(), &max, &palette).unwrap();
        assert_eq!(saved.id, max);
        fs::remove_file(themes_dir(d.path()).join(format!("{max}.json"))).unwrap();

        // A bad colour token writes nothing and preserves an existing file.
        let mut good = valid_palette();
        good.name = "Keep".into();
        good.accent = "#123456".into();
        save_custom_theme(d.path(), "keep", &good).unwrap();
        let keep_path = themes_dir(d.path()).join("keep.json");
        let before = fs::read(&keep_path).unwrap();
        let mut bad = good.clone();
        bad.accent = "blue".into();
        let err = save_custom_theme(d.path(), "keep", &bad).unwrap_err();
        assert!(
            err.contains("accent") && err.contains("Invalid theme"),
            "{err}"
        );
        let mut short_hex = good.clone();
        short_hex.bg = "#fff".into();
        assert!(save_custom_theme(d.path(), "keep", &short_hex).is_err());
        let mut bad_red = good.clone();
        bad_red.red = "not-a-color".into();
        assert!(save_custom_theme(d.path(), "other", &bad_red).is_err());
        assert_eq!(fs::read(&keep_path).unwrap(), before, "existing file kept");
        assert!(!themes_dir(d.path()).join("other.json").exists());
        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].palette, good);
    }

    #[test]
    fn save_custom_theme_rejects_oversized_name_before_writing() {
        let d = TempDir::new("theme-save-huge");
        let mut palette = valid_palette();
        palette.name = "x".repeat(MAX_THEME_FILE_BYTES as usize + 1);
        let err = save_custom_theme(d.path(), "huge", &palette).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert!(!themes_dir(d.path()).exists(), "nothing written");
    }

    #[test]
    fn load_custom_themes_skips_bad_files_and_warns_without_panicking() {
        let d = TempDir::new("themes-scan");
        let dir = themes_dir(d.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Zeta.json"), theme_json("Zeta", "#010101")).unwrap();
        fs::write(dir.join("alpha.JSON"), theme_json("Alpha", "#020202")).unwrap();
        fs::write(dir.join("corrupt.json"), "{ broken").unwrap();
        fs::write(dir.join("invalid.json"), theme_json("Bad", "blue")).unwrap();
        fs::write(dir.join("graphite.json"), theme_json("Graphite", "#030303")).unwrap();
        fs::write(dir.join("nested.txt"), "not a theme").unwrap();
        fs::create_dir_all(dir.join("folder.json")).unwrap();

        let (themes, warnings) = load_custom_themes(d.path());
        let ids: Vec<&str> = themes.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["alpha", "zeta"],
            "sorted by id, bad files skipped"
        );
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("corrupt")));
        assert!(warnings.iter().any(|w| w.contains("invalid")));
        assert!(warnings.iter().any(|w| w.contains("graphite")));
    }

    #[test]
    fn delete_custom_theme_removes_only_that_theme_and_reports_errors() {
        let d = TempDir::new("theme-delete");
        let src_dir = d.path().join("incoming");
        fs::create_dir_all(&src_dir).unwrap();
        for (name, color) in [("One", "#111111"), ("Two", "#222222")] {
            let src = src_dir.join(format!("{name}.json"));
            fs::write(&src, theme_json(name, color)).unwrap();
            import_custom_theme(d.path(), &src).unwrap();
        }
        delete_custom_theme(d.path(), "ONE").unwrap();
        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].id, "two");

        let err = delete_custom_theme(d.path(), "one").unwrap_err();
        assert!(err.contains("not found"), "{err}");
        assert!(delete_custom_theme(d.path(), "graphite").is_err());
        assert!(delete_custom_theme(d.path(), "../evil").is_err());
        assert!(delete_custom_theme(d.path(), "").is_err());
    }

    #[test]
    fn create_custom_theme_template_writes_valid_graphite_file_and_never_overwrites() {
        let d = TempDir::new("theme-template");
        let path = create_custom_theme_template(d.path()).unwrap();
        assert_eq!(path, themes_dir(d.path()).join("custom-theme.json"));
        assert!(path.is_file());

        let raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(raw["name"], "Custom Theme");
        assert_eq!(raw["light"], false);
        assert_eq!(raw["bg"], "#0E1013");
        assert_eq!(raw["accent"], "#0097FF");

        // The template parses back as a valid custom theme with id from its file stem.
        let (themes, warnings) = load_custom_themes(d.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].id, "custom-theme");
        assert_eq!(themes[0].palette, valid_palette_with_name("Custom Theme"));

        // Second call must not overwrite (even after edits).
        fs::write(&path, theme_json("Edited", "#abcdef")).unwrap();
        let edited = fs::read(&path).unwrap();
        let err = create_custom_theme_template(d.path()).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), edited, "existing file untouched");
    }

    fn valid_palette_with_name(name: &str) -> ThemePalette {
        let p = template_palette();
        ThemePalette {
            name: name.into(),
            ..p
        }
    }

    #[test]
    fn palette_validate_and_display_name_rules() {
        let mut p: ThemePalette = valid_palette();
        assert!(p.validate().is_ok());
        assert_eq!(p.display_name("my-id"), "Test");
        p.name = "   ".into();
        assert_eq!(p.display_name("my-id"), "my-id");
        fn check_field(mut p: ThemePalette, field: fn(&mut ThemePalette) -> &mut String) {
            let original = field(&mut p).clone();
            for bad in ["123456", "#12345g", "#1234567"] {
                *field(&mut p) = bad.into();
                assert!(p.validate().is_err(), "'{bad}' must be rejected");
            }
            *field(&mut p) = original;
            assert!(p.validate().is_ok());
        }
        check_field(p.clone(), |p| &mut p.bg);
        check_field(p.clone(), |p| &mut p.red);
        assert!(p.validate().is_ok());
        let mut custom = CustomTheme {
            id: "my-id".into(),
            palette: valid_palette(),
        };
        custom.palette.name.clear();
        let json = serde_json::to_string(&custom).unwrap();
        let back: CustomTheme = serde_json::from_str(&json).unwrap();
        assert_eq!(back, custom, "flattened palette round-trips");
    }

    #[test]
    fn group_id_type_is_usable_in_tests() {
        // Compile-time sanity that GroupId is exported through api.
        let g: GroupId = 1;
        assert_eq!(g, 1);
        let t: TrackId = 1;
        assert_eq!(t, 1);
    }
}
