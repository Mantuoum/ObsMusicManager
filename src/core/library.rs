//! Pure library rules: tracks, local imports, YouTube entries, groups.
//!
//! The only filesystem access is in [`scan_local_audio`] and [`local_audio_duration_ms`],
//! which read directory listings and audio properties to expand folder inputs, check
//! that paths exist and probe track durations. Imported files are referenced in place:
//! they are never copied, moved or modified.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use lofty::file::AudioFile;
use lofty::probe::Probe;

use crate::api::{normalized_path, Group, GroupId, Library, Track, TrackId, TrackSource};
use crate::source::YoutubeEntry;

/// Maximum number of skipped-path examples carried by a [`LocalScan`].
pub const MAX_SKIPPED_EXAMPLES: usize = 3;

/// Extensions accepted by `ImportLocalFiles` (case-insensitive).
///
/// `aif` is the short alias of `aiff`. `mp4`/`mkv` are accepted because Symphonia is built
/// with the `isomp4` and `mkv` features (audio tracks only are decoded). There is no `opus`
/// entry: Symphonia has no Opus decoder.
pub const SUPPORTED_EXTENSIONS: [&str; 10] = [
    "mp3", "wav", "flac", "ogg", "m4a", "aac", "aiff", "aif", "mp4", "mkv",
];

/// Maximum directory nesting scanned below each directory input.
pub const MAX_SCAN_DEPTH: usize = 32;

/// Case-insensitive extension check (no filesystem access).
pub fn is_supported_extension(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let ext = ext.to_ascii_lowercase();
            SUPPORTED_EXTENSIONS.contains(&ext.as_str())
        }
        None => false,
    }
}

fn file_stem_title(path: &Path) -> String {
    if let Some(stem) = path.file_stem() {
        let s = stem.to_string_lossy().trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    if let Some(name) = path.file_name() {
        let s = name.to_string_lossy().trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "Untitled".into()
}

/// Result of importing a batch of paths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportOutcome {
    /// Tracks appended to the library.
    pub added: usize,
    /// Files whose normalized path is already in the library or was already added in
    /// this import (including files reached twice through overlapping inputs).
    pub duplicates: usize,
    /// Unsupported extensions (or a path without an extension), including unsupported
    /// files found inside scanned directories.
    pub unsupported: usize,
    /// Missing paths, unreadable entries, non-file entries, directories skipped by
    /// the depth cap, or symbolic-link/junction folder inputs. Plain directory inputs
    /// are not counted here: they are expanded.
    pub not_files: usize,
}

impl ImportOutcome {
    /// Total number of input paths that did not become new tracks.
    pub fn skipped(&self) -> usize {
        self.duplicates + self.unsupported + self.not_files
    }
}

/// Duration of a local audio file in milliseconds, probed from its tags/container/stream
/// properties (no audio is decoded): `lofty` first, then a Symphonia metadata probe for
/// containers `lofty` misses (e.g. Matroska `.mkv`). Returns `None` for missing,
/// unsupported, unreadable or zero-length files; never panics.
pub fn local_audio_duration_ms(path: &Path) -> Option<u64> {
    if !path.is_file() {
        return None;
    }
    if let Ok(tagged) = Probe::open(path).and_then(|probe| probe.read()) {
        let ms = tagged.properties().duration().as_millis();
        if let Ok(ms) = u64::try_from(ms) {
            if ms > 0 {
                return Some(ms);
            }
        }
    }
    crate::source::probe_file_duration_ms(path)
}

/// One supported local file found by [`scan_local_audio`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedLocalFile {
    pub path: PathBuf,
    /// Duration probed from the file's audio properties (`None` if unavailable).
    pub duration_ms: Option<u64>,
}

/// Result of scanning a batch of local paths without touching the library or writing
/// anything. Apply it with [`apply_local_scan`] on the engine thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalScan {
    /// Supported files in deterministic scan order (duplicates are resolved at apply).
    pub files: Vec<ScannedLocalFile>,
    /// Unsupported extensions (or files without an extension).
    pub unsupported: usize,
    /// Missing paths, unreadable entries, non-file entries, over-deep folders and
    /// symbolic-link/junction folder inputs.
    pub not_files: usize,
    /// Short labels/reasons for up to [`MAX_SKIPPED_EXAMPLES`] skipped paths.
    pub skipped_examples: Vec<String>,
}

impl LocalScan {
    /// Total number of paths skipped during the scan itself.
    pub fn skipped(&self) -> usize {
        self.unsupported + self.not_files
    }
}

#[derive(Default)]
struct ScanState {
    files: Vec<ScannedLocalFile>,
    unsupported: usize,
    not_files: usize,
    skipped_examples: Vec<String>,
}

impl ScanState {
    fn add_example(&mut self, example: String) {
        if self.skipped_examples.len() < MAX_SKIPPED_EXAMPLES {
            self.skipped_examples.push(example);
        }
    }

    fn skip_unsupported(&mut self, path: &Path) {
        self.unsupported += 1;
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.add_example(format!("{label}: unsupported file type"));
    }

    fn skip_not_file(&mut self, path: &Path, reason: &str) {
        self.not_files += 1;
        self.add_example(format!("{}: {reason}", path.display()));
    }

    fn push_file(&mut self, path: PathBuf) {
        let duration_ms = local_audio_duration_ms(&path);
        self.files.push(ScannedLocalFile { path, duration_ms });
    }
}

fn scan_file(path: &Path, state: &mut ScanState) {
    if !is_supported_extension(path) {
        state.skip_unsupported(path);
        return;
    }
    state.push_file(path.to_path_buf());
}

enum ScanWork {
    File(PathBuf),
    Dir(PathBuf, usize),
}

/// Recursively expand one directory input using an explicit stack (no recursion).
fn scan_directory(root: &Path, state: &mut ScanState) {
    // Never follow a symlinked/junction root: a directory input must be a real directory.
    // Count it as skipped so the user sees why a symlinked folder import added nothing.
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.file_type().is_symlink() => {
            state.skip_not_file(root, "symbolic link or junction is not followed");
            return;
        }
        Ok(_) => {}
        Err(_) => {
            state.skip_not_file(root, "missing or unreadable");
            return;
        }
    }

    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<ScanWork> = vec![ScanWork::Dir(root.to_path_buf(), 0)];

    while let Some(work) = stack.pop() {
        match work {
            ScanWork::File(path) => scan_file(&path, state),
            ScanWork::Dir(dir, depth) => {
                // Track canonical directory paths so junctions/aliases cannot loop.
                let canonical = match fs::canonicalize(&dir) {
                    Ok(canonical) => canonical,
                    Err(_) => {
                        state.skip_not_file(&dir, "missing or unreadable");
                        continue;
                    }
                };
                if !visited_dirs.insert(canonical) {
                    continue;
                }

                let mut entries = Vec::new();
                match fs::read_dir(&dir) {
                    Ok(iter) => {
                        for entry in iter {
                            match entry {
                                Ok(entry) => entries.push(entry),
                                Err(_) => state.not_files += 1,
                            }
                        }
                    }
                    Err(_) => {
                        state.skip_not_file(&dir, "missing or unreadable");
                        continue;
                    }
                }
                // Case-insensitive name order, raw name as tie-break, so the result is
                // deterministic on every filesystem.
                entries.sort_by_cached_key(|entry| {
                    let name = entry.file_name();
                    (name.to_string_lossy().to_lowercase(), name)
                });

                // Push in reverse so the stack pops entries in sorted order (DFS).
                for entry in entries.into_iter().rev() {
                    let path = entry.path();
                    let file_type = match entry.file_type() {
                        Ok(file_type) => file_type,
                        Err(_) => {
                            state.not_files += 1;
                            continue;
                        }
                    };
                    if file_type.is_symlink() {
                        // Follow a symlink only when it points at a regular file;
                        // symlinked directories/junctions are never descended.
                        match fs::metadata(&path) {
                            Ok(meta) if meta.is_file() => stack.push(ScanWork::File(path)),
                            Ok(_) => {}
                            Err(_) => state.skip_not_file(&path, "missing or unreadable"),
                        }
                    } else if file_type.is_dir() {
                        if depth + 1 > MAX_SCAN_DEPTH {
                            state.skip_not_file(&path, "folder nesting too deep");
                        } else {
                            stack.push(ScanWork::Dir(path, depth + 1));
                        }
                    } else if file_type.is_file() {
                        stack.push(ScanWork::File(path));
                    } else {
                        state.skip_not_file(&path, "not a regular file");
                    }
                }
            }
        }
    }
}

/// Scan local audio files and/or directories without mutating a library. Directories
/// are scanned recursively (nested folders and multiple roots), entries sorted
/// case-insensitively by file name for a deterministic order. Symbolic links/junctions
/// to directories are never followed: a directory input that is itself a symbolic link
/// or junction is skipped as not_files with an example, and nested ones are ignored;
/// canonical directory paths already visited during one traversal are skipped; nesting
/// is capped at [`MAX_SCAN_DEPTH`]. Supported files carry their probed duration. Runs on
/// a worker thread in the engine.
pub fn scan_local_audio(paths: &[PathBuf]) -> LocalScan {
    let mut state = ScanState::default();
    for path in paths {
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(_) => {
                state.skip_not_file(path, "missing or unreadable");
                continue;
            }
        };
        if meta.is_dir() {
            scan_directory(path, &mut state);
        } else if meta.is_file() {
            scan_file(path, &mut state);
        } else {
            state.skip_not_file(path, "not a regular file");
        }
    }
    LocalScan {
        files: state.files,
        unsupported: state.unsupported,
        not_files: state.not_files,
        skipped_examples: state.skipped_examples,
    }
}

/// Add the files from a [`LocalScan`] to the library. Duplicates are detected by
/// normalized path against the library and within the scan itself. Titles come from
/// the file stem, durations come from the scan. Files are referenced by their original
/// path: never copied, moved or altered, and paths are not canonicalized before being
/// stored.
pub fn apply_local_scan(library: &mut Library, scan: &LocalScan) -> ImportOutcome {
    let mut outcome = ImportOutcome {
        unsupported: scan.unsupported,
        not_files: scan.not_files,
        ..ImportOutcome::default()
    };
    let mut seen: HashSet<String> = library
        .tracks
        .iter()
        .filter_map(|t| t.local_path())
        .map(normalized_path)
        .collect();

    for file in &scan.files {
        if !seen.insert(normalized_path(&file.path)) {
            outcome.duplicates += 1;
            continue;
        }
        let id = library.next_track_id();
        library.tracks.push(Track {
            id,
            source: TrackSource::Local {
                path: file.path.clone(),
            },
            title: file_stem_title(&file.path),
            channel: None,
            duration_ms: file.duration_ms,
            group_id: None,
        });
        outcome.added += 1;
    }
    outcome
}

/// Scan and apply local audio files and/or directories in one call (convenience for
/// tests and simple callers). The engine splits this into [`scan_local_audio`] on a
/// worker thread and [`apply_local_scan`] on the engine thread.
pub fn import_local_files(library: &mut Library, paths: &[PathBuf]) -> ImportOutcome {
    let scan = scan_local_audio(paths);
    apply_local_scan(library, &scan)
}

/// Add one YouTube track (dedupe by exact trimmed URL). Returns the new id, or `None`
/// when the URL is empty or already present.
pub fn add_youtube_track(
    library: &mut Library,
    url: &str,
    title: &str,
    channel: Option<&str>,
    duration_ms: Option<u64>,
) -> Option<TrackId> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if library.has_youtube_url(url) {
        return None;
    }
    let title = title.trim();
    let title = if title.is_empty() { url } else { title }.to_string();
    let channel = channel
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    let id = library.next_track_id();
    library.tracks.push(Track {
        id,
        source: TrackSource::Youtube {
            url: url.to_string(),
        },
        title,
        channel,
        duration_ms,
        group_id: None,
    });
    Some(id)
}

/// Add up to `cap` YouTube playlist entries (skipping duplicates / empty URLs).
/// Returns the number of tracks added.
pub fn add_youtube_entries(library: &mut Library, entries: &[YoutubeEntry], cap: usize) -> usize {
    let mut added = 0;
    for entry in entries.iter().take(cap) {
        if add_youtube_track(
            library,
            &entry.url,
            &entry.title,
            entry.channel.as_deref(),
            entry.duration_ms,
        )
        .is_some()
        {
            added += 1;
        }
    }
    added
}

/// Remove a track from the library (playlists are handled by the caller).
pub fn remove_track(library: &mut Library, id: TrackId) -> Option<Track> {
    let idx = library.tracks.iter().position(|t| t.id == id)?;
    Some(library.tracks.remove(idx))
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

fn name_taken(library: &Library, name: &str, except: Option<GroupId>) -> bool {
    library
        .groups
        .iter()
        .any(|g| Some(g.id) != except && g.name.eq_ignore_ascii_case(name))
}

/// Trimmed, non-empty, unique (case-insensitive) group name. Falls back to "Group"
/// and appends " 2", " 3", … when taken.
pub fn unique_group_name(library: &Library, wanted: &str, except: Option<GroupId>) -> String {
    let trimmed = wanted.trim();
    let base = if trimmed.is_empty() { "Group" } else { trimmed }.to_string();
    if !name_taken(library, &base, except) {
        return base;
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{base} {n}");
        if !name_taken(library, &candidate, except) {
            return candidate;
        }
        n += 1;
    }
}

/// Create a group and assign `track_ids` to it (tracks move out of any previous group).
/// Unknown track ids are ignored.
pub fn create_group(library: &mut Library, name: &str, track_ids: &[TrackId]) -> GroupId {
    let id = library.next_group_id();
    let name = unique_group_name(library, name, None);
    library.groups.push(Group {
        id,
        name,
        collapsed: false,
    });
    set_tracks_group(library, track_ids, Some(id));
    id
}

/// Rename a group. Returns true when something changed. Empty names become "Group";
/// duplicate names get a numeric suffix.
pub fn rename_group(library: &mut Library, id: GroupId, name: &str) -> bool {
    if library.group(id).is_none() {
        return false;
    }
    let new_name = unique_group_name(library, name, Some(id));
    match library.group_mut(id) {
        Some(g) if g.name != new_name => {
            g.name = new_name;
            true
        }
        _ => false,
    }
}

/// Delete a group; every track referencing it becomes ungrouped.
pub fn delete_group(library: &mut Library, id: GroupId) -> bool {
    let Some(idx) = library.groups.iter().position(|g| g.id == id) else {
        return false;
    };
    library.groups.remove(idx);
    for track in library.tracks.iter_mut() {
        if track.group_id == Some(id) {
            track.group_id = None;
        }
    }
    true
}

/// Assign tracks to a group (`None` = ungroup). Unknown group ids and unknown track ids
/// are ignored. Returns the number of tracks whose group actually changed.
pub fn set_tracks_group(
    library: &mut Library,
    track_ids: &[TrackId],
    group_id: Option<GroupId>,
) -> usize {
    if let Some(gid) = group_id {
        if library.group(gid).is_none() {
            return 0;
        }
    }
    let mut changed = 0;
    for &tid in track_ids {
        if let Some(track) = library.track_mut(tid) {
            if track.group_id != group_id {
                track.group_id = group_id;
                changed += 1;
            }
        }
    }
    changed
}

/// Collapse/expand a group. Returns true when the flag changed.
pub fn set_group_collapsed(library: &mut Library, id: GroupId, collapsed: bool) -> bool {
    match library.group_mut(id) {
        Some(g) if g.collapsed != collapsed => {
            g.collapsed = collapsed;
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Normalization (used on load)
// ---------------------------------------------------------------------------

/// Normalize a loaded library:
/// - duplicate group ids: first wins, later duplicates are dropped;
/// - duplicate track ids: first wins, later duplicates are dropped;
/// - `group_id` references to groups that do not exist become `None`.
pub fn normalize_library(library: &mut Library) {
    let mut seen_groups = HashSet::new();
    library.groups.retain(|g| seen_groups.insert(g.id));

    let mut seen_tracks = HashSet::new();
    library.tracks.retain(|t| seen_tracks.insert(t.id));

    let group_ids: HashSet<GroupId> = library.groups.iter().map(|g| g.id).collect();
    for track in library.tracks.iter_mut() {
        if let Some(gid) = track.group_id {
            if !group_ids.contains(&gid) {
                track.group_id = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Group, GroupId, Track, TrackId, TrackSource};
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omm-core-tests-library-{}-{}-{}",
            std::process::id(),
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn local_track(id: TrackId, path: &str, group_id: Option<GroupId>) -> Track {
        Track {
            id,
            source: TrackSource::Local {
                path: PathBuf::from(path),
            },
            title: format!("t{id}"),
            channel: None,
            duration_ms: None,
            group_id,
        }
    }

    fn yt_track(id: TrackId, url: &str) -> Track {
        Track {
            id,
            source: TrackSource::Youtube { url: url.into() },
            title: format!("yt{id}"),
            channel: None,
            duration_ms: None,
            group_id: None,
        }
    }

    fn try_create_dir_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    fn try_create_file_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    /// Windows directory junctions (mount points) need no special privilege.
    fn try_create_dir_junction(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        }
        #[cfg(not(windows))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn supported_extensions_are_case_insensitive() {
        for name in [
            "a.mp3", "b.WAV", "c.Flac", "d.ogg", "e.m4a", "f.AAC", "g.aiff", "h.AIF", "i.mp4",
            "j.MKV",
        ] {
            assert!(is_supported_extension(Path::new(name)), "{name}");
        }
        assert_eq!(SUPPORTED_EXTENSIONS.len(), 10);
        for ext in SUPPORTED_EXTENSIONS {
            assert!(is_supported_extension(&PathBuf::from(format!("x.{ext}"))));
            assert!(is_supported_extension(&PathBuf::from(format!(
                "x.{}",
                ext.to_uppercase()
            ))));
        }
        for name in [
            "a.txt",
            "c",
            "d.mp3.bak",
            "e.opus",
            "f.jpg",
            "g.webm",
            "h.aiff2",
        ] {
            assert!(!is_supported_extension(Path::new(name)), "{name}");
        }
    }

    /// Writes a minimal valid 16-bit PCM mono WAV (no audio content) of `seconds`.
    fn write_pcm_wav(path: &Path, seconds: u32) {
        let sample_rate: u32 = 8_000;
        let channels: u16 = 1;
        let bits: u16 = 16;
        let block_align = channels * (bits / 8);
        let data_len = sample_rate * u32::from(block_align) * seconds;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        fs::write(path, wav).unwrap();
    }

    #[test]
    fn local_audio_duration_reads_wav_and_rejects_bad_files() {
        let dir = temp_dir("duration");
        let wav = dir.join("two-seconds.wav");
        write_pcm_wav(&wav, 2);
        let ms = local_audio_duration_ms(&wav).expect("wav duration");
        assert!((1_900..=2_100).contains(&ms), "expected ~2000 ms, got {ms}");

        // Missing, empty, garbage and non-audio-extension files yield None, never panic.
        assert_eq!(local_audio_duration_ms(&dir.join("missing.wav")), None);
        let empty = dir.join("empty.wav");
        fs::write(&empty, b"").unwrap();
        assert_eq!(local_audio_duration_ms(&empty), None);
        let garbage = dir.join("garbage.mp3");
        fs::write(&garbage, b"not an audio stream").unwrap();
        assert_eq!(local_audio_duration_ms(&garbage), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn symphonia_probe_reads_wav_generated_duration_and_rejects_bad_files() {
        let dir = temp_dir("probe-duration");
        let wav = dir.join("two-seconds.wav");
        write_pcm_wav(&wav, 2);
        let ms = crate::source::probe_file_duration_ms(&wav).expect("symphonia wav duration");
        assert!((1_900..=2_100).contains(&ms), "expected ~2000 ms, got {ms}");
        assert_eq!(
            crate::source::probe_file_duration_ms(&dir.join("missing.wav")),
            None
        );
        let garbage = dir.join("garbage.mkv");
        fs::write(&garbage, b"not an audio stream").unwrap();
        assert_eq!(crate::source::probe_file_duration_ms(&garbage), None);
        let _ = fs::remove_dir_all(&dir);
    }

    fn ffmpeg_available() -> bool {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Optional end-to-end metadata check: when ffmpeg is installed, generate real 2 s
    /// files in every supported container (including Matroska `.mkv`, which `lofty`
    /// misses) and verify `local_audio_duration_ms` returns ~2000 ms for each.
    #[test]
    fn generated_audio_formats_report_expected_duration_when_ffmpeg_is_available() {
        if !ffmpeg_available() {
            return;
        }
        let dir = std::env::temp_dir()
            .join("opencode")
            .join("omm-core-check")
            .join(format!("formats-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let cases: [(&str, &[&str]); 9] = [
            ("wav", &[]),
            ("mp3", &["-c:a", "libmp3lame", "-q:a", "2"]),
            ("flac", &["-c:a", "flac"]),
            ("ogg", &["-c:a", "libvorbis"]),
            ("m4a", &["-c:a", "aac"]),
            ("aac", &["-c:a", "aac"]),
            ("aiff", &["-c:a", "pcm_s16be"]),
            ("mp4", &["-c:a", "aac"]),
            ("mkv", &["-c:a", "aac"]),
        ];
        let mut tested = 0usize;
        for (ext, args) in cases {
            let out = dir.join(format!("tone.{ext}"));
            let generated = std::process::Command::new("ffmpeg")
                .args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=2:sample_rate=44100",
                ])
                .args(args)
                .arg(&out)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !generated || !out.is_file() {
                continue;
            }
            let ms = local_audio_duration_ms(&out)
                .unwrap_or_else(|| panic!("duration for generated .{ext}"));
            let probe = crate::source::probe_file_duration_ms(&out);
            eprintln!(".{ext}: local_audio_duration_ms={ms} ms, symphonia_probe={probe:?}");
            assert!(
                (1_800..=2_300).contains(&ms),
                ".{ext}: expected ~2000 ms, got {ms}"
            );
            // Matroska relies on the Symphonia fallback; its probe must work directly too.
            if ext == "mkv" {
                let probe_ms = probe.expect("mkv symphonia probe duration");
                assert!(
                    (1_800..=2_300).contains(&probe_ms),
                    ".mkv: expected ~2000 ms from probe, got {probe_ms}"
                );
            }
            tested += 1;
        }
        let _ = fs::remove_dir_all(&dir);
        assert!(tested >= 3, "ffmpeg generated only {tested} formats");
    }

    #[test]
    fn scan_local_audio_collects_durations_and_skipped_examples() {
        let root = temp_dir("scan");
        let folder = root.join("album");
        fs::create_dir_all(&folder).unwrap();
        let wav = folder.join("real.wav");
        write_pcm_wav(&wav, 1);
        let empty = folder.join("empty.mp3");
        fs::write(&empty, b"").unwrap();
        let txt = folder.join("notes.txt");
        fs::write(&txt, b"words").unwrap();

        let scan = scan_local_audio(&[folder.clone(), root.join("missing.wav")]);
        assert_eq!(scan.files.len(), 2, "supported files: wav + empty mp3");
        let wav_entry = scan
            .files
            .iter()
            .find(|f| f.path == wav)
            .expect("wav scanned");
        let ms = wav_entry.duration_ms.expect("wav duration in scan");
        assert!((900..=1_100).contains(&ms), "expected ~1000 ms, got {ms}");
        let empty_entry = scan
            .files
            .iter()
            .find(|f| f.path == empty)
            .expect("empty mp3 scanned");
        assert_eq!(empty_entry.duration_ms, None);
        assert_eq!(scan.unsupported, 1);
        assert_eq!(scan.not_files, 1);
        assert_eq!(scan.skipped(), 2);
        assert_eq!(scan.skipped_examples.len(), 2);
        assert!(
            scan.skipped_examples
                .iter()
                .any(|e| e.contains("notes.txt") && e.contains("unsupported")),
            "{:?}",
            scan.skipped_examples
        );
        assert!(
            scan.skipped_examples
                .iter()
                .any(|e| e.contains("missing.wav")),
            "{:?}",
            scan.skipped_examples
        );

        // Applying the scan stores durations and dedupes repeated entries.
        let mut lib = Library::default();
        let out = apply_local_scan(&mut lib, &scan);
        assert_eq!(out.added, 2);
        assert_eq!(out.unsupported, 1);
        assert_eq!(out.not_files, 1);
        assert_eq!(out.duplicates, 0);
        let track = lib.tracks.iter().find(|t| t.title == "real").unwrap();
        assert_eq!(track.duration_ms, wav_entry.duration_ms);
        let empty_track = lib.tracks.iter().find(|t| t.title == "empty").unwrap();
        assert_eq!(empty_track.duration_ms, None);

        // Duplicate entries in the scan itself (same file via two inputs) are counted
        // at apply time, not in the scan.
        let scan_twice = scan_local_audio(&[folder.clone(), folder]);
        assert_eq!(scan_twice.files.len(), 4);
        let mut lib2 = Library::default();
        let out2 = apply_local_scan(&mut lib2, &scan_twice);
        assert_eq!(out2.added, 2);
        assert_eq!(out2.duplicates, 2);
        assert_eq!(lib2.tracks.len(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_local_audio_caps_skipped_examples_at_three() {
        let root = temp_dir("scan-examples");
        fs::create_dir_all(&root).unwrap();
        for i in 0..5 {
            fs::write(root.join(format!("skip{i}.txt")), b"x").unwrap();
        }
        let scan = scan_local_audio(std::slice::from_ref(&root));
        assert!(scan.files.is_empty());
        assert_eq!(scan.unsupported, 5);
        assert_eq!(scan.skipped_examples.len(), MAX_SKIPPED_EXAMPLES);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_local_files_adds_tracks_and_dedupes() {
        let dir = temp_dir("import");
        let f1 = dir.join("Song One.MP3");
        let f2 = dir.join("second.wav");
        let txt = dir.join("notes.txt");
        let sub = dir.join("subdir.mp3"); // a directory with an audio extension
        fs::write(&f1, b"").unwrap();
        fs::write(&f2, b"").unwrap();
        fs::write(&txt, b"").unwrap();
        fs::create_dir_all(&sub).unwrap();

        let mut lib = Library::default();
        let out = import_local_files(
            &mut lib,
            &[
                f1.clone(),
                f2.clone(),
                txt.clone(),
                sub.clone(),
                dir.join("missing.mp3"),
                f1.clone(), // duplicate in the same batch
            ],
        );
        assert_eq!(out.added, 2);
        assert_eq!(out.duplicates, 1);
        assert_eq!(out.unsupported, 1);
        assert_eq!(
            out.not_files, 1,
            "only the missing file; directories expand"
        );
        assert_eq!(out.skipped(), 3);
        assert_eq!(lib.tracks.len(), 2);
        assert_eq!(lib.tracks[0].title, "Song One");
        assert_eq!(lib.tracks[1].title, "second");
        assert_eq!(lib.tracks[0].id, 1);
        assert_eq!(lib.tracks[1].id, 2);
        assert_eq!(
            lib.tracks[0].source,
            TrackSource::Local { path: f1.clone() }
        );

        // Re-importing in other case / separator style is a duplicate.
        let out2 = import_local_files(
            &mut lib,
            &[PathBuf::from(f1.to_string_lossy().to_uppercase())],
        );
        // Uppercased full path won't exist on a case-sensitive fs, so only assert when it does:
        if out2.added == 0 {
            assert_eq!(out2.duplicates, 1);
        }
        let out3 = import_local_files(&mut lib, std::slice::from_ref(&f1));
        assert_eq!(out3.added, 0);
        assert_eq!(out3.duplicates, 1);
        assert_eq!(lib.tracks.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_scans_nested_directories_and_multiple_roots_deterministically() {
        let root = temp_dir("recursive");
        let dir_a = root.join("albums");
        let dir_b = root.join("singles");
        fs::create_dir_all(dir_a.join("sub1").join("deep")).unwrap();
        fs::create_dir_all(dir_a.join("sub2")).unwrap();
        fs::create_dir_all(&dir_b).unwrap();
        for (path, bytes) in [
            (dir_a.join("a_root.mp3"), b"a".as_slice()),
            (dir_a.join("B_root.wav"), b"b".as_slice()),
            (dir_a.join("notes.txt"), b"x".as_slice()),
            (dir_a.join("sub1").join("b.mp3"), b"c".as_slice()),
            (
                dir_a.join("sub1").join("deep").join("c.flac"),
                b"d".as_slice(),
            ),
            (dir_a.join("sub2").join("d.ogg"), b"e".as_slice()),
            (dir_b.join("y.mp3"), b"f".as_slice()),
            (dir_b.join("x.m4a"), b"g".as_slice()),
        ] {
            fs::write(&path, bytes).unwrap();
        }

        let mut lib = Library::default();
        let out = import_local_files(&mut lib, &[dir_a.clone(), dir_b.clone()]);
        assert_eq!(out.added, 7);
        assert_eq!(out.unsupported, 1, "notes.txt inside the folder is counted");
        assert_eq!(out.duplicates, 0);
        assert_eq!(out.not_files, 0, "directory inputs are not not_files");
        let titles: Vec<&str> = lib.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["a_root", "B_root", "b", "c", "d", "x", "y"],
            "case-insensitive name order, depth-first, roots in input order"
        );
        let stored: Vec<PathBuf> = lib
            .tracks
            .iter()
            .map(|t| t.local_path().unwrap().to_path_buf())
            .collect();
        assert_eq!(
            stored,
            vec![
                dir_a.join("a_root.mp3"),
                dir_a.join("B_root.wav"),
                dir_a.join("sub1").join("b.mp3"),
                dir_a.join("sub1").join("deep").join("c.flac"),
                dir_a.join("sub2").join("d.ogg"),
                dir_b.join("x.m4a"),
                dir_b.join("y.mp3"),
            ],
            "stored paths are the original references, not canonicalized"
        );
        // Source files stayed where they were, with unchanged contents.
        assert_eq!(
            fs::read(dir_a.join("sub1").join("deep").join("c.flac")).unwrap(),
            b"d"
        );
        assert_eq!(fs::read(dir_a.join("notes.txt")).unwrap(), b"x");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_dedupes_across_roots_folders_and_direct_file_inputs() {
        let root = temp_dir("dedupe");
        let folder = root.join("folder");
        let sub = folder.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let a = folder.join("a.mp3");
        let b = sub.join("b.wav");
        fs::write(&a, b"").unwrap();
        fs::write(&b, b"").unwrap();

        // Direct file first, then its containing folder in the same batch.
        let mut lib = Library::default();
        let out = import_local_files(&mut lib, &[a.clone(), folder.clone()]);
        assert_eq!(out.added, 2);
        assert_eq!(
            out.duplicates, 1,
            "a.mp3 reached directly and through the folder scan"
        );
        assert_eq!(out.unsupported, 0);
        assert_eq!(out.not_files, 0);
        assert_eq!(lib.tracks.len(), 2);
        assert_eq!(lib.tracks[0].local_path(), Some(a.as_path()));
        assert_eq!(lib.tracks[1].local_path(), Some(b.as_path()));

        // Re-importing the same folder hits every file as a duplicate.
        let out = import_local_files(&mut lib, std::slice::from_ref(&folder));
        assert_eq!(out.added, 0);
        assert_eq!(out.duplicates, 2);
        assert_eq!(out.skipped(), 2);

        // The same folder twice in one batch dedupes the second pass too.
        let mut lib_twice = Library::default();
        let out = import_local_files(&mut lib_twice, &[folder.clone(), folder.clone()]);
        assert_eq!(out.added, 2);
        assert_eq!(out.duplicates, 2);
        assert_eq!(lib_twice.tracks.len(), 2);

        // Overlapping roots in one batch: the nested folder's file dedupes.
        let mut lib2 = Library::default();
        let out = import_local_files(&mut lib2, &[folder.clone(), sub.clone()]);
        assert_eq!(out.added, 2);
        assert_eq!(out.duplicates, 1);
        assert_eq!(lib2.tracks.len(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_stores_original_path_reference_and_never_touches_files() {
        let root = temp_dir("path-ref");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let real = root.join("Song One.MP3");
        fs::write(&real, b"original-bytes").unwrap();
        let before: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();

        // Direct input with a `..` component must be stored verbatim (not canonicalized).
        let weird = sub.join("..").join("Song One.MP3");
        assert_ne!(weird, real);
        let mut lib = Library::default();
        let out = import_local_files(&mut lib, std::slice::from_ref(&weird));
        assert_eq!(out.added, 1);
        assert_eq!(
            lib.tracks[0].source,
            TrackSource::Local { path: weird },
            "stored path is the input path, not a canonicalized or copied one"
        );
        assert_eq!(lib.tracks[0].title, "Song One");
        // File still exists at its original location with unchanged contents.
        assert_eq!(fs::read(&real).unwrap(), b"original-bytes");
        let mut after: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let mut before_sorted = before;
        before_sorted.sort();
        after.sort();
        assert_eq!(
            before_sorted, after,
            "no files copied or created beside the original"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_missing_and_unusable_paths_are_counted_without_panicking() {
        let root = temp_dir("missing");
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let mut lib = Library::default();
        let out = import_local_files(
            &mut lib,
            &[
                root.join("does-not-exist.mp3"),
                root.join("missing-dir").join("also-missing.wav"),
                empty.clone(),
                root.join("no-such-folder"),
            ],
        );
        assert_eq!(out.added, 0);
        assert_eq!(out.not_files, 3);
        assert_eq!(out.unsupported, 0);
        assert_eq!(out.duplicates, 0);
        assert_eq!(out.skipped(), 3);
        assert!(lib.tracks.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_never_follows_directory_symlinks_or_loops() {
        let root = temp_dir("symlink-loop");
        let real = root.join("real");
        fs::create_dir_all(&real).unwrap();
        let song = real.join("song.mp3");
        fs::write(&song, b"tone").unwrap();
        let loop_link = real.join("loop");
        let created = try_create_dir_symlink(&real, &loop_link);
        // Symlinks need a privilege on Windows; junctions do not, so fall back to a
        // self-referencing junction to exercise the loop guard there.
        let junction_link = real.join("loop-junction");
        let created_junction = !created && try_create_dir_junction(&real, &junction_link);

        let mut lib = Library::default();
        let out = import_local_files(&mut lib, std::slice::from_ref(&real));
        assert_eq!(out.added, 1);
        assert_eq!(out.duplicates, 0, "no symlink loop expansion");
        assert_eq!(out.unsupported, 0);
        assert_eq!(out.not_files, 0);
        assert_eq!(lib.tracks.len(), 1);
        assert_eq!(
            lib.tracks[0].source,
            TrackSource::Local { path: song.clone() }
        );

        if created_junction {
            // A junction folder input is reported as skipped, not silently ignored, and
            // its target is never descended.
            let scan_j = scan_local_audio(std::slice::from_ref(&junction_link));
            assert!(
                scan_j.files.is_empty(),
                "junction target is never descended"
            );
            assert_eq!(scan_j.not_files, 1);
            assert_eq!(scan_j.skipped(), 1);
            assert!(
                scan_j
                    .skipped_examples
                    .iter()
                    .any(|e| e.contains("loop-junction")
                        && e.contains("symbolic link or junction is not followed")),
                "{:?}",
                scan_j.skipped_examples
            );
            let mut libj = Library::default();
            let outj = import_local_files(&mut libj, std::slice::from_ref(&junction_link));
            assert_eq!(outj.added, 0);
            assert_eq!(outj.duplicates, 0);
            assert_eq!(outj.not_files, 1);
            assert!(libj.tracks.is_empty());
        }

        if created {
            // A symlinked directory input is not followed either, and is reported as
            // skipped with an example instead of failing silently.
            let scan2 = scan_local_audio(std::slice::from_ref(&loop_link));
            assert!(
                scan2.files.is_empty(),
                "symlinked folder is never descended"
            );
            assert_eq!(scan2.not_files, 1);
            assert_eq!(scan2.skipped(), 1);
            assert!(
                scan2.skipped_examples.iter().any(|e| e.contains("loop")
                    && e.contains("symbolic link or junction is not followed")),
                "{:?}",
                scan2.skipped_examples
            );
            let mut lib2 = Library::default();
            let out2 = import_local_files(&mut lib2, std::slice::from_ref(&loop_link));
            assert_eq!(out2.added, 0);
            assert_eq!(out2.not_files, 1);
            assert!(lib2.tracks.is_empty());

            // A symlink pointing at a regular file is still a valid file reference.
            let file_link = root.join("link.mp3");
            if try_create_file_symlink(&song, &file_link) {
                let mut lib3 = Library::default();
                let out3 = import_local_files(&mut lib3, std::slice::from_ref(&file_link));
                assert_eq!(out3.added, 1);
                assert_eq!(
                    lib3.tracks[0].source,
                    TrackSource::Local {
                        path: file_link.clone()
                    }
                );
            }
        }
        // When the environment cannot create symlinks (Windows without privilege), the
        // plain-directory half above still runs; cycle safety is also enforced by the
        // canonical-path visited set and the depth cap.
        let _ = fs::remove_dir_all(&root);
    }

    /// A folder input that is itself a symlink or junction (not just a link found inside
    /// a scanned folder) must be reported as skipped: `not_files` increments and an
    /// example explains why, while the target folder is never descended.
    #[test]
    fn import_top_level_symlinked_or_junction_folder_is_skipped_and_counted() {
        let root = temp_dir("symlink-root");
        let real = root.join("real");
        fs::create_dir_all(&real).unwrap();
        let song = real.join("song.mp3");
        fs::write(&song, b"tone").unwrap();

        // Symlinks need a privilege on Windows; junctions do not, so try both (the
        // short-circuit means only one link is created).
        let link = root.join("linked-folder");
        let created = try_create_dir_symlink(&real, &link) || try_create_dir_junction(&real, &link);
        if !created {
            // Environment cannot create links at all; nothing to exercise here.
            let _ = fs::remove_dir_all(&root);
            return;
        }

        let scan = scan_local_audio(std::slice::from_ref(&link));
        assert!(
            scan.files.is_empty(),
            "linked folder target is not descended"
        );
        assert_eq!(scan.not_files, 1);
        assert_eq!(scan.unsupported, 0);
        assert_eq!(scan.skipped(), 1);
        assert!(
            scan.skipped_examples
                .iter()
                .any(|e| e.contains("linked-folder")
                    && e.contains("symbolic link or junction is not followed")),
            "{:?}",
            scan.skipped_examples
        );

        let mut lib = Library::default();
        let out = import_local_files(&mut lib, std::slice::from_ref(&link));
        assert_eq!(out.added, 0);
        assert_eq!(out.not_files, 1);
        assert_eq!(out.skipped(), 1);
        assert!(lib.tracks.is_empty());

        // The real folder beside the link still imports normally.
        let mut lib_real = Library::default();
        let out_real = import_local_files(&mut lib_real, std::slice::from_ref(&real));
        assert_eq!(out_real.added, 1);
        assert_eq!(out_real.not_files, 0);
        assert_eq!(lib_real.tracks[0].source, TrackSource::Local { path: song });

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_depth_cap_skips_very_deep_directories() {
        let root = temp_dir("depth");
        fs::write(root.join("top.mp3"), b"").unwrap();
        // One shared chain of short names: a shallow file at depth 5 and a too-deep file
        // past MAX_SCAN_DEPTH.
        let mut shallow_dir = root.clone();
        for _ in 0..5 {
            shallow_dir = shallow_dir.join("d");
        }
        fs::create_dir_all(&shallow_dir).unwrap();
        fs::write(shallow_dir.join("shallow.mp3"), b"").unwrap();

        let mut deep_dir = root.clone();
        for _ in 0..(MAX_SCAN_DEPTH + 2) {
            deep_dir = deep_dir.join("d");
        }
        fs::create_dir_all(&deep_dir).unwrap();
        fs::write(deep_dir.join("too-deep.mp3"), b"").unwrap();

        let mut lib = Library::default();
        let out = import_local_files(&mut lib, std::slice::from_ref(&root));
        assert_eq!(out.added, 2);
        assert_eq!(out.unsupported, 0);
        assert_eq!(out.duplicates, 0);
        assert_eq!(out.not_files, 1, "over-deep directory skipped and counted");
        let titles: Vec<&str> = lib.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["shallow", "top"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn youtube_dedupe_is_exact_url() {
        let mut lib = Library::default();
        let a = add_youtube_track(
            &mut lib,
            "  https://youtu.be/abc  ",
            "First",
            Some("Chan"),
            Some(1000),
        );
        assert_eq!(a, Some(1));
        // exact duplicate after trimming
        assert_eq!(
            add_youtube_track(&mut lib, "https://youtu.be/abc", "Again", None, None),
            None
        );
        // a different spelling is a different track (no URL normalization in MVP)
        assert_eq!(
            add_youtube_track(&mut lib, "https://youtu.be/abc?t=10", "Second", None, None),
            Some(2)
        );
        // empty URL ignored
        assert_eq!(add_youtube_track(&mut lib, "   ", "Nope", None, None), None);
        assert_eq!(lib.tracks.len(), 2);
        let t = &lib.tracks[0];
        assert_eq!(t.title, "First");
        assert_eq!(t.channel.as_deref(), Some("Chan"));
        assert_eq!(t.duration_ms, Some(1000));
        assert_eq!(t.youtube_url(), Some("https://youtu.be/abc"));

        // Empty title falls back to URL.
        assert_eq!(
            add_youtube_track(&mut lib, "https://youtu.be/zzz", "  ", None, None),
            Some(3)
        );
        assert_eq!(lib.tracks[2].title, "https://youtu.be/zzz");
        assert_eq!(lib.tracks[2].channel, None);
    }

    #[test]
    fn youtube_playlist_entries_respect_cap_and_duplicates() {
        let mut lib = Library::default();
        add_youtube_track(
            &mut lib,
            "https://youtu.be/existing",
            "Existing",
            None,
            None,
        );
        let entry = |url: &str, title: &str| YoutubeEntry {
            url: url.into(),
            title: title.into(),
            channel: Some("Chan".into()),
            duration_ms: Some(5000),
        };
        let entries = vec![
            entry("https://youtu.be/existing", "dup of library"),
            entry("https://youtu.be/1", "one"),
            entry("https://youtu.be/2", "two"),
            entry("https://youtu.be/1", "one again"),
            entry("https://youtu.be/3", "three"),
            entry("https://youtu.be/4", "not considered (cap 5)"),
        ];
        // Considered: existing(dup of library), 1(added), 2(added), 1(dup), 3(added).
        let added = add_youtube_entries(&mut lib, &entries, 5);
        assert_eq!(added, 3);
        let urls: Vec<&str> = lib.tracks.iter().filter_map(|t| t.youtube_url()).collect();
        assert_eq!(
            urls,
            vec![
                "https://youtu.be/existing",
                "https://youtu.be/1",
                "https://youtu.be/2",
                "https://youtu.be/3"
            ]
        );
        let one = lib
            .tracks
            .iter()
            .find(|t| t.youtube_url() == Some("https://youtu.be/1"))
            .unwrap();
        assert_eq!(one.title, "one", "first occurrence keeps its metadata");
    }

    #[test]
    fn youtube_playlist_cap_behavior() {
        let mut lib = Library::default();
        let entries: Vec<YoutubeEntry> = (0..10)
            .map(|i| YoutubeEntry {
                url: format!("https://youtu.be/{i}"),
                title: format!("t{i}"),
                channel: None,
                duration_ms: None,
            })
            .collect();
        let added = add_youtube_entries(&mut lib, &entries, 4);
        assert_eq!(added, 4, "cap limits how many entries are considered");
        assert_eq!(lib.tracks.len(), 4);
        assert_eq!(lib.tracks[3].youtube_url(), Some("https://youtu.be/3"));

        // Duplicates inside the considered slice don't count as added.
        let mut lib2 = Library::default();
        let dupes = vec![
            YoutubeEntry {
                url: "https://youtu.be/x".into(),
                title: "x".into(),
                channel: None,
                duration_ms: None,
            },
            YoutubeEntry {
                url: "https://youtu.be/x".into(),
                title: "x2".into(),
                channel: None,
                duration_ms: None,
            },
            YoutubeEntry {
                url: "https://youtu.be/y".into(),
                title: "y".into(),
                channel: None,
                duration_ms: None,
            },
        ];
        assert_eq!(add_youtube_entries(&mut lib2, &dupes, 300), 2);
        assert_eq!(lib2.tracks.len(), 2);
    }

    #[test]
    fn remove_track_removes_only_from_library() {
        let mut lib = Library {
            tracks: vec![
                local_track(1, "D:/a.mp3", None),
                local_track(2, "D:/b.mp3", None),
            ],
            groups: vec![],
        };
        let removed = remove_track(&mut lib, 1).unwrap();
        assert_eq!(removed.id, 1);
        assert_eq!(lib.tracks.len(), 1);
        assert_eq!(lib.tracks[0].id, 2);
        assert!(remove_track(&mut lib, 1).is_none());
    }

    #[test]
    fn create_group_assigns_tracks_and_moves_them_between_groups() {
        let mut lib = Library {
            tracks: vec![
                local_track(1, "D:/a.mp3", Some(1)),
                local_track(2, "D:/b.mp3", None),
                local_track(3, "D:/c.mp3", Some(1)),
            ],
            groups: vec![Group {
                id: 1,
                name: "Old".into(),
                collapsed: false,
            }],
        };
        let gid = create_group(&mut lib, "  Lo-fi  ", &[1, 2, 99]);
        assert_eq!(gid, 2);
        assert_eq!(lib.group(2).unwrap().name, "Lo-fi");
        assert!(!lib.group(2).unwrap().collapsed);
        assert_eq!(
            lib.track(1).unwrap().group_id,
            Some(2),
            "moved out of old group"
        );
        assert_eq!(lib.track(2).unwrap().group_id, Some(2));
        assert_eq!(lib.track(3).unwrap().group_id, Some(1), "untouched");
        assert_eq!(lib.tracks.len(), 3, "unknown track id ignored");
        assert_eq!(lib.groups.len(), 2);

        // Duplicate name gets a suffix; empty name falls back to "Group".
        let g3 = create_group(&mut lib, "lo-fi", &[]);
        assert_eq!(lib.group(g3).unwrap().name, "lo-fi 2");
        let g4 = create_group(&mut lib, "   ", &[]);
        assert_eq!(lib.group(g4).unwrap().name, "Group");
        let g5 = create_group(&mut lib, "Group", &[]);
        assert_eq!(lib.group(g5).unwrap().name, "Group 2");
    }

    #[test]
    fn rename_group_rules() {
        let mut lib = Library {
            tracks: vec![],
            groups: vec![
                Group {
                    id: 1,
                    name: "A".into(),
                    collapsed: false,
                },
                Group {
                    id: 2,
                    name: "B".into(),
                    collapsed: false,
                },
            ],
        };
        assert!(rename_group(&mut lib, 1, "  Chill "));
        assert_eq!(lib.group(1).unwrap().name, "Chill");
        // To its own name → no change.
        assert!(!rename_group(&mut lib, 1, "Chill"));
        // Collides with B → suffix.
        assert!(rename_group(&mut lib, 1, "b"));
        assert_eq!(lib.group(1).unwrap().name, "b 2");
        // Empty → "Group".
        assert!(rename_group(&mut lib, 2, "  "));
        assert_eq!(lib.group(2).unwrap().name, "Group");
        // Unknown group.
        assert!(!rename_group(&mut lib, 99, "X"));
    }

    #[test]
    fn delete_group_unassigns_tracks() {
        let mut lib = Library {
            tracks: vec![
                local_track(1, "D:/a.mp3", Some(1)),
                local_track(2, "D:/b.mp3", Some(2)),
                local_track(3, "D:/c.mp3", Some(1)),
            ],
            groups: vec![
                Group {
                    id: 1,
                    name: "A".into(),
                    collapsed: false,
                },
                Group {
                    id: 2,
                    name: "B".into(),
                    collapsed: false,
                },
            ],
        };
        assert!(delete_group(&mut lib, 1));
        assert!(lib.group(1).is_none());
        assert_eq!(lib.group(2).unwrap().name, "B");
        assert_eq!(lib.track(1).unwrap().group_id, None);
        assert_eq!(lib.track(2).unwrap().group_id, Some(2));
        assert_eq!(lib.track(3).unwrap().group_id, None);
        assert!(!delete_group(&mut lib, 1), "second delete is a no-op");
        assert_eq!(lib.tracks.len(), 3, "tracks are never deleted with a group");
    }

    #[test]
    fn set_tracks_group_moves_and_ungroups() {
        let mut lib = Library {
            tracks: vec![
                local_track(1, "D:/a.mp3", Some(1)),
                local_track(2, "D:/b.mp3", Some(1)),
                local_track(3, "D:/c.mp3", None),
            ],
            groups: vec![
                Group {
                    id: 1,
                    name: "A".into(),
                    collapsed: false,
                },
                Group {
                    id: 2,
                    name: "B".into(),
                    collapsed: false,
                },
            ],
        };
        assert_eq!(set_tracks_group(&mut lib, &[2, 3, 3], Some(2)), 2);
        assert_eq!(lib.track(2).unwrap().group_id, Some(2));
        assert_eq!(lib.track(3).unwrap().group_id, Some(2));
        assert_eq!(
            set_tracks_group(&mut lib, &[2, 3], Some(2)),
            0,
            "no-op changes nothing"
        );
        assert_eq!(set_tracks_group(&mut lib, &[1, 2], None), 2);
        assert_eq!(lib.track(1).unwrap().group_id, None);
        assert_eq!(lib.track(2).unwrap().group_id, None);
        assert_eq!(
            set_tracks_group(&mut lib, &[1], Some(77)),
            0,
            "unknown group ignored"
        );
        assert_eq!(lib.track(1).unwrap().group_id, None);
        assert_eq!(
            set_tracks_group(&mut lib, &[42], Some(1)),
            0,
            "unknown track ignored"
        );
    }

    #[test]
    fn set_group_collapsed_only_toggles_flag() {
        let mut lib = Library {
            tracks: vec![],
            groups: vec![Group {
                id: 1,
                name: "A".into(),
                collapsed: false,
            }],
        };
        assert!(set_group_collapsed(&mut lib, 1, true));
        assert!(lib.group(1).unwrap().collapsed);
        assert!(!set_group_collapsed(&mut lib, 1, true));
        assert!(set_group_collapsed(&mut lib, 1, false));
        assert!(!lib.group(1).unwrap().collapsed);
        assert!(!set_group_collapsed(&mut lib, 9, true));
    }

    #[test]
    fn normalize_library_dedupes_groups_and_clears_dangling_refs() {
        let mut lib = Library {
            tracks: vec![
                local_track(1, "D:/a.mp3", Some(2)),
                local_track(2, "D:/b.mp3", Some(7)),
                local_track(1, "D:/dup.mp3", Some(1)),
                yt_track(3, "https://youtu.be/x"),
            ],
            groups: vec![
                Group {
                    id: 1,
                    name: "keep".into(),
                    collapsed: false,
                },
                Group {
                    id: 2,
                    name: "two".into(),
                    collapsed: true,
                },
                Group {
                    id: 1,
                    name: "dup".into(),
                    collapsed: false,
                },
            ],
        };
        lib.tracks[3].group_id = Some(1);
        normalize_library(&mut lib);
        assert_eq!(lib.groups.len(), 2);
        assert_eq!(lib.groups[0].name, "keep");
        assert!(lib.groups[1].collapsed);
        assert_eq!(lib.tracks.len(), 3, "duplicate track id dropped");
        assert_eq!(lib.tracks[0].group_id, Some(2));
        assert_eq!(lib.tracks[1].group_id, None);
        assert_eq!(lib.tracks[2].group_id, Some(1));
    }
}
