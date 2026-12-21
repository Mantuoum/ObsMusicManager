//! Pure playlist rules: scene binding, items (add / remove / move / prune), mode
//! switching and load-time normalization. No I/O; mutations are plain slice/vec ops
//! so every rule is testable without the engine.

use std::collections::HashSet;

use crate::api::{Library, OnEnter, PlaybackMode, Playlist, PlaylistId, TrackId};

use super::player::{self, PlaylistRuntime, Rng};

/// Trim a scene name; whitespace-only becomes `None`.
pub fn normalize_scene(scene: Option<String>) -> Option<String> {
    scene.and_then(|s| {
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    })
}

fn name_taken(playlists: &[Playlist], name: &str, except: Option<PlaylistId>) -> bool {
    playlists
        .iter()
        .any(|p| Some(p.id) != except && p.name.eq_ignore_ascii_case(name))
}

/// Trimmed, non-empty, unique (case-insensitive) playlist name. Falls back to
/// `fallback` and appends " 2", " 3", … when taken.
pub fn unique_playlist_name(
    playlists: &[Playlist],
    wanted: &str,
    fallback: &str,
    except: Option<PlaylistId>,
) -> String {
    let trimmed = wanted.trim();
    let base = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    }
    .to_string();
    if !name_taken(playlists, &base, except) {
        return base;
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{base} {n}");
        if !name_taken(playlists, &candidate, except) {
            return candidate;
        }
        n += 1;
    }
}

/// Create a playlist: unique id (max + 1, starting at 1), unique non-empty name,
/// `mode: Shuffle`, `on_enter: default_on_enter`, `paused: false`. A given scene is
/// applied with the unique-scene rule (cleared from every other playlist).
pub fn create_playlist(
    playlists: &mut Vec<Playlist>,
    name: &str,
    scene: Option<String>,
    default_on_enter: OnEnter,
) -> PlaylistId {
    let id = playlists.iter().map(|p| p.id).max().unwrap_or(0) + 1;
    let name = unique_playlist_name(playlists, name, "Playlist", None);
    playlists.push(Playlist {
        id,
        name,
        scene: None,
        mode: PlaybackMode::Shuffle,
        on_enter: default_on_enter,
        items: Vec::new(),
        paused: false,
    });
    let scene = normalize_scene(scene);
    if scene.is_some() {
        assign_scene(playlists, id, scene);
    }
    id
}

/// Delete a playlist by id (runtime cleanup is the caller's job).
pub fn delete_playlist(playlists: &mut Vec<Playlist>, id: PlaylistId) -> Option<Playlist> {
    let idx = playlists.iter().position(|p| p.id == id)?;
    Some(playlists.remove(idx))
}

/// Rename a playlist. Empty names become "Playlist"; duplicate names get a numeric
/// suffix. Returns true when the name actually changed.
pub fn rename_playlist(playlists: &mut [Playlist], id: PlaylistId, name: &str) -> bool {
    let Some(idx) = playlists.iter().position(|p| p.id == id) else {
        return false;
    };
    let new_name = unique_playlist_name(playlists, name, "Playlist", Some(id));
    if playlists[idx].name == new_name {
        return false;
    }
    playlists[idx].name = new_name;
    true
}

/// Assign `scene` to playlist `id` with the unique scene binding rule: the scene is
/// cleared from every other playlist. `None`/blank simply unassigns. Returns true if
/// anything changed.
pub fn assign_scene(playlists: &mut [Playlist], id: PlaylistId, scene: Option<String>) -> bool {
    if !playlists.iter().any(|p| p.id == id) {
        return false;
    }
    let scene = normalize_scene(scene);
    let mut changed = false;
    for p in playlists.iter_mut() {
        if p.id == id {
            if p.scene != scene {
                p.scene = scene.clone();
                changed = true;
            }
        } else if let Some(s) = &scene {
            if p.scene.as_deref() == Some(s.as_str()) {
                p.scene = None;
                changed = true;
            }
        }
    }
    changed
}

/// Add track ids to a playlist, preserving order. Unknown track ids (not in the
/// library) are ignored, and ids already present are skipped, so a playlist never
/// contains duplicates. Returns how many items were appended.
pub fn add_items(
    playlists: &mut [Playlist],
    id: PlaylistId,
    track_ids: &[TrackId],
    library: &Library,
) -> usize {
    let Some(pl) = playlists.iter_mut().find(|p| p.id == id) else {
        return 0;
    };
    let mut added = 0;
    for &tid in track_ids {
        if library.track(tid).is_none() {
            continue;
        }
        if pl.items.contains(&tid) {
            continue;
        }
        pl.items.push(tid);
        added += 1;
    }
    added
}

/// Remove the item at `index` even when the index is out of bounds (returns `None`).
/// Runtime adjustments:
/// - ordered cursor: if the removed index is at or before the cursor, the cursor
///   shifts so it keeps pointing at the same track; removing the cursor track moves
///   the cursor one back so the next pick is the item that followed the removed one;
/// - the removed id is dropped from the shuffle bag and history;
/// - a saved resume point for the removed id is cleared;
/// - an emptied playlist clears the bag and cursor.
pub fn remove_item(
    playlist: &mut Playlist,
    index: usize,
    rt: &mut PlaylistRuntime,
) -> Option<TrackId> {
    if index >= playlist.items.len() {
        return None;
    }
    let removed = playlist.items.remove(index);

    if let Some(c) = rt.cursor {
        if index <= c {
            rt.cursor = if c == 0 { None } else { Some(c - 1) };
        }
    }
    rt.bag.retain(|&t| t != removed);
    rt.history.retain(|&t| t != removed);
    if rt.saved.as_ref().is_some_and(|s| s.track_id == removed) {
        rt.saved = None;
    }
    if rt.last_played == Some(removed) {
        rt.last_played = None;
    }
    if playlist.items.is_empty() {
        rt.cursor = None;
        rt.bag.clear();
    } else if let Some(c) = rt.cursor {
        // Keep the cursor in range even if it was somehow out of bounds before.
        if c >= playlist.items.len() {
            rt.cursor = Some(playlist.items.len() - 1);
        }
    }
    Some(removed)
}

/// Move the item at `from` to position `to` (both clamped: `from` out of range is a
/// no-op returning false; `to` is clamped to the last index). Keeps the ordered cursor
/// pointing at the same track. Returns true when the order actually changed.
pub fn move_item(
    playlist: &mut Playlist,
    from: usize,
    to: usize,
    rt: &mut PlaylistRuntime,
) -> bool {
    let len = playlist.items.len();
    if from >= len {
        return false;
    }
    let to = to.min(len - 1);
    if from == to {
        return false;
    }
    let item = playlist.items.remove(from);
    playlist.items.insert(to, item);
    if let Some(c) = rt.cursor {
        let moved = if c == from {
            to
        } else if from < c && to >= c {
            c - 1
        } else if from > c && to <= c {
            c + 1
        } else {
            c
        };
        rt.cursor = Some(moved.min(len - 1));
    }
    true
}

/// Drop unknown track ids (and duplicate ids) from one playlist; returns how many
/// entries were removed. Used on load after the library is known and by callers that
/// do not need runtime adjustments.
pub fn prune_items(playlist: &mut Playlist, library: &Library) -> usize {
    let mut seen = HashSet::new();
    let before = playlist.items.len();
    playlist
        .items
        .retain(|&t| library.track(t).is_some() && seen.insert(t));
    before - playlist.items.len()
}

/// Toggle/apply a live mode change on `playlist` (already carrying the new mode) and
/// rebuild `rt` so the *upcoming* picks follow the new mode without touching the
/// currently playing track:
/// - Ordered: cursor = index of the last played track (if still in the playlist),
///   bag cleared → next is the item after it (or index 0).
/// - Shuffle: fresh bag from the playable items (the last played track is kept out of
///   the first slot when there are others), cursor cleared.
pub fn apply_mode_change<F: Fn(TrackId) -> bool>(
    playlist: &Playlist,
    rt: &mut PlaylistRuntime,
    is_playable: &F,
    rng: &mut Rng,
) {
    match playlist.mode {
        PlaybackMode::Ordered => {
            rt.bag.clear();
            rt.cursor = rt
                .last_played
                .and_then(|id| playlist.items.iter().position(|&t| t == id));
        }
        PlaybackMode::Shuffle => {
            rt.cursor = None;
            let playable = player::playable_ids(playlist, is_playable);
            rt.bag = player::build_bag(&playable, rt.last_played, rng);
        }
    }
}

/// Normalize a loaded playlist list in file order:
/// - duplicate playlist ids: first wins, later duplicates dropped;
/// - blank scene names become `None`;
/// - scene bindings are unique: the first playlist keeps a scene, later duplicates
///   get `scene: None`;
/// - `mode`, `on_enter`, `paused` and `items` are left as they are (items are pruned
///   by the core against the library).
pub fn normalize_playlists(playlists: &mut Vec<Playlist>) {
    let mut seen_ids = HashSet::new();
    playlists.retain(|p| seen_ids.insert(p.id));

    let mut seen_scenes = HashSet::new();
    for p in playlists.iter_mut() {
        if let Some(s) = p.scene.take() {
            let t = s.trim();
            if t.is_empty() {
                p.scene = None;
            } else if seen_scenes.insert(t.to_string()) {
                p.scene = Some(t.to_string());
            } else {
                p.scene = None;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // fixtures tweak one runtime field at a time
mod tests {
    use super::*;
    use crate::api::{Group, Library, Track, TrackSource};
    use std::collections::VecDeque;
    use std::path::PathBuf;

    fn lib_with(ids: &[TrackId]) -> Library {
        Library {
            tracks: ids
                .iter()
                .map(|&id| Track {
                    id,
                    source: TrackSource::Local {
                        path: PathBuf::from(format!("D:/m/{id}.mp3")),
                    },
                    title: format!("t{id}"),
                    channel: None,
                    duration_ms: None,
                    group_id: None,
                })
                .collect(),
            groups: Vec::<Group>::new(),
        }
    }

    fn pl(id: PlaylistId, name: &str, scene: Option<&str>, items: &[TrackId]) -> Playlist {
        Playlist {
            id,
            name: name.into(),
            scene: scene.map(str::to_string),
            mode: PlaybackMode::Shuffle,
            on_enter: OnEnter::Fresh,
            items: items.to_vec(),
            paused: false,
        }
    }

    fn all_playable() -> impl Fn(TrackId) -> bool {
        |_| true
    }

    // ------------------------------------------------------------ create / rename / delete

    #[test]
    fn create_playlist_defaults_and_ids() {
        let mut pls = Vec::new();
        let id = create_playlist(&mut pls, "  Chill  ", None, OnEnter::Resume);
        assert_eq!(id, 1);
        let p = &pls[0];
        assert_eq!(p.name, "Chill");
        assert_eq!(p.scene, None);
        assert_eq!(p.mode, PlaybackMode::Shuffle);
        assert_eq!(p.on_enter, OnEnter::Resume);
        assert!(p.items.is_empty());
        assert!(!p.paused);

        let id2 = create_playlist(&mut pls, "Gaming", Some("Scene 2".into()), OnEnter::Fresh);
        assert_eq!(id2, 2);
        assert_eq!(pls[1].scene.as_deref(), Some("Scene 2"));
    }

    #[test]
    fn create_playlist_name_fallback_and_uniqueness() {
        let mut pls = Vec::new();
        let a = create_playlist(&mut pls, "   ", None, OnEnter::Fresh);
        let b = create_playlist(&mut pls, "", None, OnEnter::Fresh);
        let c = create_playlist(&mut pls, "Playlist", None, OnEnter::Fresh);
        let d = create_playlist(&mut pls, "  playlist ", None, OnEnter::Fresh);
        let name = |pls: &[Playlist], id| pls.iter().find(|p| p.id == id).unwrap().name.clone();
        assert_eq!(name(&pls, a), "Playlist");
        assert_eq!(name(&pls, b), "Playlist 2");
        assert_eq!(name(&pls, c), "Playlist 3");
        assert_eq!(
            name(&pls, d),
            "playlist 4",
            "keeps typed casing, still unique"
        );
    }

    #[test]
    fn create_playlist_with_taken_scene_clears_other_playlist() {
        let mut pls = vec![pl(1, "A", Some("Scene 1"), &[1])];
        let id = create_playlist(&mut pls, "B", Some("  Scene 1  ".into()), OnEnter::Fresh);
        assert_eq!(id, 2);
        assert_eq!(pls[0].scene, None, "scene cleared from the previous owner");
        assert_eq!(pls[1].scene.as_deref(), Some("Scene 1"));
        // Blank scene on create = unassigned, doesn't touch others.
        let id3 = create_playlist(&mut pls, "C", Some("   ".into()), OnEnter::Fresh);
        assert_eq!(pls[2].scene, None);
        assert_eq!(pls[1].scene.as_deref(), Some("Scene 1"));
        let _ = id3;
    }

    #[test]
    fn assign_scene_enforces_unique_binding() {
        let mut pls = vec![
            pl(1, "A", Some("Scene 1"), &[]),
            pl(2, "B", Some("Scene 2"), &[]),
            pl(3, "C", None, &[]),
        ];
        assert!(assign_scene(&mut pls, 2, Some("Scene 1".into())));
        assert_eq!(pls[0].scene, None, "old owner loses the scene");
        assert_eq!(pls[1].scene.as_deref(), Some("Scene 1"));
        assert_eq!(pls[2].scene, None);

        // Same assignment again → no change reported.
        assert!(!assign_scene(&mut pls, 2, Some(" Scene 1 ".into())));

        // Unassign.
        assert!(assign_scene(&mut pls, 2, None));
        assert_eq!(pls[1].scene, None);
        assert!(!assign_scene(&mut pls, 2, None), "already unassigned");
        assert!(
            !assign_scene(&mut pls, 2, Some("  ".into())),
            "blank = None"
        );

        // Clearing a scene from one playlist never touches other scenes.
        pls[2].scene = Some("Scene 3".into());
        assert!(assign_scene(&mut pls, 3, None));
        assert_eq!(pls[2].scene, None);

        // Unknown playlist id is a no-op.
        assert!(!assign_scene(&mut pls, 99, Some("Scene 9".into())));
        assert!(pls.iter().all(|p| p.scene.is_none()));

        // Moving a scene out of one playlist onto another clears the first.
        assert!(assign_scene(&mut pls, 1, Some("S".into())));
        assert!(assign_scene(&mut pls, 2, Some("S".into())));
        assert_eq!(pls[0].scene, None);
        assert_eq!(pls[1].scene.as_deref(), Some("S"));
    }

    #[test]
    fn rename_playlist_rules() {
        let mut pls = vec![pl(1, "A", None, &[]), pl(2, "B", None, &[])];
        assert!(rename_playlist(&mut pls, 1, "  Chill "));
        assert_eq!(pls[0].name, "Chill");
        assert!(
            !rename_playlist(&mut pls, 1, "Chill"),
            "same name is a no-op"
        );
        assert!(rename_playlist(&mut pls, 1, "b"), "collision gets a suffix");
        assert_eq!(pls[0].name, "b 2");
        assert_eq!(pls[1].name, "B", "other playlist untouched");
        assert!(rename_playlist(&mut pls, 1, "   "));
        assert_eq!(pls[0].name, "Playlist");
        assert!(!rename_playlist(&mut pls, 42, "X"), "unknown id");
    }

    #[test]
    fn delete_playlist_removes_by_id_only() {
        let mut pls = vec![
            pl(1, "A", None, &[]),
            pl(2, "B", None, &[]),
            pl(3, "C", None, &[]),
        ];
        let removed = delete_playlist(&mut pls, 2).unwrap();
        assert_eq!(removed.name, "B");
        assert_eq!(pls.iter().map(|p| p.id).collect::<Vec<_>>(), vec![1, 3]);
        assert!(delete_playlist(&mut pls, 2).is_none());
        let _ = lib_with(&[]);
    }

    // ------------------------------------------------------------ items

    #[test]
    fn add_items_dedupes_and_ignores_unknown_ids() {
        let lib = lib_with(&[1, 2, 3, 4]);
        let mut pls = vec![pl(1, "A", None, &[1])];
        let added = add_items(&mut pls, 1, &[1, 2, 2, 99, 3, 1, 4], &lib);
        assert_eq!(added, 3);
        assert_eq!(
            pls[0].items,
            vec![1, 2, 3, 4],
            "order preserved, no duplicates"
        );
        assert_eq!(add_items(&mut pls, 1, &[2, 3], &lib), 0);
        assert_eq!(add_items(&mut pls, 77, &[1], &lib), 0, "unknown playlist");
    }

    #[test]
    fn remove_item_adjusts_cursor_bag_history_and_saved() {
        let mut playlist = pl(1, "A", None, &[10, 20, 30, 40]);
        let mut rt = PlaylistRuntime::default();

        // Remove an item after the cursor: cursor unchanged.
        rt.cursor = Some(1);
        rt.bag = VecDeque::from(vec![10, 30, 99]);
        rt.history = vec![10, 20];
        rt.last_played = Some(20);
        rt.saved = Some(player::ResumePoint {
            track_id: 30,
            position_ms: 500,
        });
        assert_eq!(remove_item(&mut playlist, 3, &mut rt), Some(40));
        assert_eq!(playlist.items, vec![10, 20, 30]);
        assert_eq!(rt.cursor, Some(1));
        assert_eq!(rt.bag, VecDeque::from(vec![10, 30, 99]), "40 not in bag");
        assert_eq!(
            rt.saved,
            Some(player::ResumePoint {
                track_id: 30,
                position_ms: 500
            })
        );

        // Remove an item before the cursor: cursor shifts to keep the same track (20).
        assert_eq!(remove_item(&mut playlist, 0, &mut rt), Some(10));
        assert_eq!(playlist.items, vec![20, 30]);
        assert_eq!(rt.cursor, Some(0), "still pointing at 20");
        assert_eq!(rt.bag, VecDeque::from(vec![30, 99]), "10 dropped from bag");
        assert_eq!(rt.history, vec![20], "10 dropped from history");

        // Remove the cursor track itself (30 at index 1): cursor moves back so the
        // next ordered pick is the item that followed it (40 was gone; wraps to 20).
        rt.cursor = Some(1);
        rt.last_played = Some(30);
        rt.saved = Some(player::ResumePoint {
            track_id: 30,
            position_ms: 900,
        });
        assert_eq!(remove_item(&mut playlist, 1, &mut rt), Some(30));
        assert_eq!(playlist.items, vec![20]);
        assert_eq!(
            rt.cursor,
            Some(0),
            "points at last remaining item; next wraps to 20"
        );
        assert_eq!(rt.bag, VecDeque::from(vec![99]));
        assert_eq!(rt.saved, None, "saved point for removed track cleared");
        assert_eq!(
            rt.last_played, None,
            "removed track is no longer last played"
        );

        // Removing the only item empties runtime bag/cursor.
        rt.bag = VecDeque::from(vec![5]);
        assert_eq!(remove_item(&mut playlist, 0, &mut rt), Some(20));
        assert!(playlist.items.is_empty());
        assert_eq!(rt.cursor, None);
        assert!(rt.bag.is_empty());
        // Out of bounds → None, no mutation.
        assert_eq!(remove_item(&mut playlist, 0, &mut rt), None);
        assert_eq!(remove_item(&mut playlist, 9, &mut rt), None);
    }

    #[test]
    fn remove_cursor_zero_moves_to_front_for_next_pick() {
        let mut playlist = pl(1, "A", None, &[1, 2, 3]);
        let mut rt = PlaylistRuntime::default();
        rt.cursor = Some(0);
        rt.last_played = Some(1);
        // Remove the current track at index 0 while playing: next ordered pick = 2.
        assert_eq!(remove_item(&mut playlist, 0, &mut rt), Some(1));
        assert_eq!(rt.cursor, None, "no cursor → next pick starts at index 0");
        let mut rng = Rng::new(1);
        assert_eq!(
            player::pick_next(&mut rt, &playlist, &all_playable(), &mut rng),
            Some(2)
        );

        // Removing an item while ordered next wraps correctly in the middle.
        let mut playlist2 = pl(2, "B", None, &[1, 2, 3, 4]);
        playlist2.mode = PlaybackMode::Ordered;
        let mut rt2 = PlaylistRuntime::default();
        let mut rng2 = Rng::new(1);
        assert_eq!(
            player::pick_next(&mut rt2, &playlist2, &all_playable(), &mut rng2),
            Some(1)
        ); // cursor 0
        assert_eq!(
            player::pick_next(&mut rt2, &playlist2, &all_playable(), &mut rng2),
            Some(2)
        ); // cursor 1
           // Remove the just-played track 2 (index 1): next must be 3.
        assert_eq!(remove_item(&mut playlist2, 1, &mut rt2), Some(2));
        assert_eq!(playlist2.items, vec![1, 3, 4]);
        assert_eq!(
            player::pick_next(&mut rt2, &playlist2, &all_playable(), &mut rng2),
            Some(3)
        );
    }

    #[test]
    fn move_item_clamps_and_keeps_cursor_on_the_same_track() {
        let mut playlist = pl(1, "A", None, &[1, 2, 3, 4]);
        let mut rt = PlaylistRuntime::default();
        rt.cursor = Some(2); // track 3
                             // Move 0 → 3: [2,3,4,1]; track 3 moves from 2 to 1.
        assert!(move_item(&mut playlist, 0, 3, &mut rt));
        assert_eq!(playlist.items, vec![2, 3, 4, 1]);
        assert_eq!(rt.cursor, Some(1), "cursor follows track 3");

        // Move 3 → 0: [1,2,3,4]; track 3 shifts 1 → 2.
        assert!(move_item(&mut playlist, 3, 0, &mut rt));
        assert_eq!(playlist.items, vec![1, 2, 3, 4]);
        assert_eq!(rt.cursor, Some(2));

        // Move the cursor track itself: 2 → 3.
        assert!(move_item(&mut playlist, 2, 3, &mut rt));
        assert_eq!(playlist.items, vec![1, 2, 4, 3]);
        assert_eq!(rt.cursor, Some(3));

        // Moves that don't cross the cursor leave it alone.
        rt.cursor = Some(0);
        assert!(move_item(&mut playlist, 2, 3, &mut rt));
        assert_eq!(playlist.items, vec![1, 2, 3, 4]);
        assert_eq!(rt.cursor, Some(0));
        assert!(!move_item(&mut playlist, 1, 1, &mut rt), "no-op");
        assert_eq!(rt.cursor, Some(0));

        // Target clamped to the last index; the cursor track (index 0) moved to it.
        assert!(move_item(&mut playlist, 0, 999, &mut rt));
        assert_eq!(playlist.items, vec![2, 3, 4, 1]);
        assert_eq!(rt.cursor, Some(3), "track 1 moved to the end");

        // Out-of-range source or empty list is a no-op.
        let mut rt2 = PlaylistRuntime::default();
        assert!(!move_item(&mut playlist, 9, 0, &mut rt2));
        let mut empty = pl(2, "E", None, &[]);
        assert!(!move_item(&mut empty, 0, 0, &mut rt2));
    }

    #[test]
    fn move_playlist_item_keeps_upcoming_order_sensible() {
        let mut playlist = pl(1, "A", None, &[1, 2, 3, 4]);
        playlist.mode = PlaybackMode::Ordered;
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        assert_eq!(
            player::pick_next(&mut rt, &playlist, &all_playable(), &mut rng),
            Some(1)
        );
        // Move the current track (index 0) to the end: next should still be 2.
        assert!(move_item(&mut playlist, 0, 99, &mut rt));
        assert_eq!(playlist.items, vec![2, 3, 4, 1]);
        assert_eq!(rt.cursor, Some(3), "still at track 1");
        assert_eq!(
            player::pick_next(&mut rt, &playlist, &all_playable(), &mut rng),
            Some(2)
        );
    }

    #[test]
    fn prune_items_drops_unknown_and_duplicates() {
        let lib = lib_with(&[1, 2, 3]);
        let mut playlist = pl(1, "A", None, &[3, 99, 1, 3, 2, 42, 1]);
        let removed = prune_items(&mut playlist, &lib);
        assert_eq!(removed, 4);
        assert_eq!(
            playlist.items,
            vec![3, 1, 2],
            "first occurrences kept in order"
        );
        assert_eq!(prune_items(&mut playlist, &lib), 0);
    }

    // ------------------------------------------------------------ mode change

    #[test]
    fn mode_change_to_ordered_sets_cursor_at_current_track() {
        let mut playlist = pl(1, "A", None, &[1, 2, 3, 4]);
        playlist.mode = PlaybackMode::Ordered;
        let mut rt = PlaylistRuntime::default();
        rt.last_played = Some(3);
        rt.bag = VecDeque::from(vec![4, 1, 2]);
        rt.cursor = Some(0);
        let mut rng = Rng::new(1);
        apply_mode_change(&playlist, &mut rt, &all_playable(), &mut rng);
        assert!(rt.bag.is_empty());
        assert_eq!(rt.cursor, Some(2));
        // Next continues with the track after the current one.
        assert_eq!(
            player::pick_next(&mut rt, &playlist, &all_playable(), &mut rng),
            Some(4)
        );
    }

    #[test]
    fn mode_change_to_ordered_without_known_track_starts_from_top() {
        let mut playlist = pl(1, "A", None, &[1, 2, 3]);
        playlist.mode = PlaybackMode::Ordered;
        let mut rt = PlaylistRuntime::default();
        rt.last_played = Some(99); // no longer in playlist
        let mut rng = Rng::new(1);
        apply_mode_change(&playlist, &mut rt, &all_playable(), &mut rng);
        assert_eq!(rt.cursor, None);
        assert_eq!(
            player::pick_next(&mut rt, &playlist, &all_playable(), &mut rng),
            Some(1)
        );
    }

    #[test]
    fn mode_change_to_shuffle_builds_bag_avoiding_current_first() {
        let mut playlist = pl(1, "A", None, &[1, 2, 3, 4]);
        let mut rng = Rng::new(1);
        for seed in 1..=100u64 {
            let mut rt = PlaylistRuntime::default();
            rt.last_played = Some(2);
            rt.cursor = Some(1);
            rng = Rng::new(seed);
            apply_mode_change(&playlist, &mut rt, &all_playable(), &mut rng);
            assert_eq!(rt.cursor, None);
            assert_eq!(rt.bag.len(), 4);
            assert_ne!(
                rt.bag.front().copied(),
                Some(2),
                "current track not first, seed {seed}"
            );
            let mut sorted: Vec<TrackId> = rt.bag.iter().copied().collect();
            sorted.sort_unstable();
            assert_eq!(sorted, vec![1, 2, 3, 4]);
        }
        // With fewer than two playable items the avoid rule doesn't apply.
        playlist.mode = PlaybackMode::Shuffle;
        let mut rt = PlaylistRuntime::default();
        rt.last_played = Some(1);
        let playable = |id: TrackId| id == 1;
        apply_mode_change(&playlist, &mut rt, &playable, &mut rng);
        assert_eq!(rt.bag, VecDeque::from(vec![1]));
    }

    #[test]
    fn mode_toggle_does_not_disturb_the_current_track() {
        // Pure state check: apply_mode_change only touches bag/cursor.
        let mut playlist = pl(1, "A", None, &[1, 2, 3]);
        playlist.mode = PlaybackMode::Ordered;
        let mut rt = PlaylistRuntime::default();
        rt.last_played = Some(1);
        rt.history = vec![];
        rt.saved = Some(player::ResumePoint {
            track_id: 1,
            position_ms: 1000,
        });
        let mut rng = Rng::new(3);
        apply_mode_change(&playlist, &mut rt, &all_playable(), &mut rng);
        assert_eq!(rt.last_played, Some(1));
        assert_eq!(rt.history, Vec::<TrackId>::new());
        assert_eq!(
            rt.saved,
            Some(player::ResumePoint {
                track_id: 1,
                position_ms: 1000
            })
        );
    }

    // ------------------------------------------------------------ normalization

    #[test]
    fn normalize_playlists_rules() {
        let mut pls = vec![
            pl(1, "A", Some(" Scene 1 "), &[1, 2]),
            pl(2, "B", Some("Scene 1"), &[3]),
            pl(1, "Dup", Some("Scene 2"), &[9]),
            pl(3, "C", Some("   "), &[]),
            pl(4, "D", Some("Scene 2"), &[]),
            pl(5, "E", Some("Scene 1"), &[]),
        ];
        pls[0].mode = PlaybackMode::Ordered;
        pls[0].on_enter = OnEnter::Resume;
        pls[0].paused = true;
        normalize_playlists(&mut pls);
        let ids: Vec<PlaylistId> = pls.iter().map(|p| p.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5]);
        assert_eq!(pls[0].name, "A", "first occurrence of duplicate id kept");
        assert_eq!(pls[0].scene.as_deref(), Some("Scene 1"), "trimmed");
        assert_eq!(pls[0].items, vec![1, 2]);
        assert_eq!(pls[0].mode, PlaybackMode::Ordered);
        assert_eq!(pls[0].on_enter, OnEnter::Resume);
        assert!(pls[0].paused);
        assert_eq!(pls[1].scene, None, "duplicate scene cleared");
        assert_eq!(pls[2].scene, None, "blank scene cleared");
        assert_eq!(
            pls[3].scene.as_deref(),
            Some("Scene 2"),
            "Scene 2 was only on the dropped dup"
        );
        assert_eq!(pls[4].scene, None, "third Scene 1 also cleared");
    }

    #[test]
    fn normalize_playlists_empty_is_noop() {
        let mut pls: Vec<Playlist> = Vec::new();
        normalize_playlists(&mut pls);
        assert!(pls.is_empty());
    }
}
