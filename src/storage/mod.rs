//! Config persistence. CONTRACT (owned by the core worker): see plan.md §4, §12.
//! `config/` lives beside the executable (or `OMM_CONFIG_DIR` when set) and is
//! gitignored; it may contain credentials and must never be committed.
//!
//! Files: `settings.json`, `library.json`, `playlists.json`. Each is a versioned JSON
//! document (`{ "version": 2, ... }`). Writes are atomic: serialize to `<file>.tmp`,
//! rotate a *valid* existing main to `<file>.bak`, then rename the tmp into place.
//! Loads tolerate a UTF-8 BOM and missing files; a main that fails to parse is moved
//! to `<file>.corrupt` (numbered if taken) and `<file>.bak` is tried, else defaults.
//! Playlists are normalized on load to the one-playlist-per-scene contract: unbound
//! playlists and duplicate ids/scene bindings are dropped (first wins).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::api::{Group, Library, Playlist, Settings, Track};

/// Schema version written into every document.
pub const SCHEMA_VERSION: u32 = 2;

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
pub fn load_settings(dir: &Path) -> Settings {
    let mut settings = read_doc::<SettingsDoc>(&doc_path(dir, "settings.json"))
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

fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    serde_json::from_slice::<T>(strip_bom(bytes)).ok()
}

fn parse_any(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(strip_bom(bytes)).is_ok()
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

/// Read `path`, recovering from `<path>.bak`. A main that exists but does not parse
/// is quarantined to `<path>.corrupt` first. A broken `.bak` is quarantined too.
fn read_doc<T: DeserializeOwned>(path: &Path) -> Option<T> {
    match fs::read(path) {
        Ok(bytes) => {
            if let Some(doc) = parse_json::<T>(&bytes) {
                return Some(doc);
            }
            quarantine(path);
        }
        Err(_) => { /* missing: fall through to .bak */ }
    }
    let bak = sibling(path, ".bak");
    match fs::read(&bak) {
        Ok(bytes) => {
            if let Some(doc) = parse_json::<T>(&bytes) {
                return Some(doc);
            }
            quarantine(&bak);
            None
        }
        Err(_) => None,
    }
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

    // Rotate the existing main to .bak only when it is valid JSON; a corrupt main is
    // overwritten by the rename below (never copied over a good .bak).
    if let Ok(existing) = fs::read(path) {
        if parse_any(&existing) {
            let bak = sibling(path, ".bak");
            let _ = fs::rename(path, &bak);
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
    use crate::api::{Group, GroupId, OnEnter, PlaybackMode, PlaylistId, TrackId, TrackSource};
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
                name: "Chill".into(),
                scene: Some("Scene A".into()),
                mode: PlaybackMode::Ordered,
                on_enter: OnEnter::Resume,
                items: vec![3, 7],
                paused: true,
            },
            Playlist {
                id: 4,
                name: "BRB".into(),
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
        assert_eq!(pls[0].name, "Min");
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
    fn group_id_type_is_usable_in_tests() {
        // Compile-time sanity that GroupId is exported through api.
        let g: GroupId = 1;
        assert_eq!(g, 1);
        let t: TrackId = 1;
        assert_eq!(t, 1);
    }
}
