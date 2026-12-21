//! Pure library rules: tracks, local imports, YouTube entries, groups.
//! No UI or I/O side effects beyond `Path::is_file` checks; everything is testable
//! with plain values.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::api::{Group, GroupId, Library, Track, TrackId, TrackSource};
use crate::source::YoutubeEntry;

/// Extensions accepted by `ImportLocalFiles` (case-insensitive).
pub const SUPPORTED_EXTENSIONS: [&str; 7] = ["mp3", "wav", "flac", "ogg", "m4a", "aac", "aiff"];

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
    /// Files whose normalized path is already in the library.
    pub duplicates: usize,
    /// Unsupported extensions (or a path without an extension).
    pub unsupported: usize,
    /// Missing paths, directories, or non-files.
    pub not_files: usize,
}

impl ImportOutcome {
    /// Total number of input paths that did not become new tracks.
    pub fn skipped(&self) -> usize {
        self.duplicates + self.unsupported + self.not_files
    }
}

/// Import local audio files. Directories and non-files are ignored; duplicates are
/// detected by normalized path; title = file stem. Files are never moved or altered.
pub fn import_local_files(library: &mut Library, paths: &[PathBuf]) -> ImportOutcome {
    let mut outcome = ImportOutcome::default();
    for path in paths {
        if !path.is_file() {
            outcome.not_files += 1;
            continue;
        }
        if !is_supported_extension(path) {
            outcome.unsupported += 1;
            continue;
        }
        if library.has_local_path(path) {
            outcome.duplicates += 1;
            continue;
        }
        let id = library.next_track_id();
        library.tracks.push(Track {
            id,
            source: TrackSource::Local { path: path.clone() },
            title: file_stem_title(path),
            channel: None,
            duration_ms: None,
            group_id: None,
        });
        outcome.added += 1;
    }
    outcome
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

    #[test]
    fn supported_extensions_are_case_insensitive() {
        for name in [
            "a.mp3", "b.WAV", "c.Flac", "d.ogg", "e.m4a", "f.AAC", "g.aiff",
        ] {
            assert!(is_supported_extension(Path::new(name)), "{name}");
        }
        for name in ["a.txt", "b.mp4", "c", "d.mp3.bak", "e.opus", "f.jpg"] {
            assert!(!is_supported_extension(Path::new(name)), "{name}");
        }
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
        assert_eq!(out.not_files, 2);
        assert_eq!(out.skipped(), 4);
        assert_eq!(lib.tracks.len(), 2);
        assert_eq!(lib.tracks[0].title, "Song One");
        assert_eq!(lib.tracks[1].title, "second");
        assert_eq!(lib.tracks[0].id, 1);
        assert_eq!(lib.tracks[1].id, 2);
        assert_eq!(
            lib.tracks[0].source,
            TrackSource::Local { path: f1.clone() }
        );

        // Re-importing in any case / separator style is a duplicate.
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
