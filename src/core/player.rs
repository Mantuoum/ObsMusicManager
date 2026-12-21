//! Pure playback/domain logic for one playlist: shuffle bag, ordered cursor,
//! history, resume point and on-enter planning. No I/O, no channels, no clock —
//! randomness comes from an explicit seeded `Rng`, playability from a caller-supplied
//! predicate (the engine's is "track exists and, for local files, the file exists").

use std::collections::{HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::api::{OnEnter, PlaybackMode, Playlist, TrackId};

/// Cap for the played-history stack (used by shuffle `Prev`).
pub const HISTORY_CAP: usize = 256;

/// `Prev` restarts the current track instead of going back when past this position.
pub const PREV_RESTART_MS: u64 = 3_000;

/// Where a playlist should resume from when it is re-entered with `OnEnter::Resume`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumePoint {
    pub track_id: TrackId,
    pub position_ms: u64,
}

/// Per-playlist runtime state. Persisted nothing; lives in the engine's runtime map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaylistRuntime {
    /// Shuffle queue: `pop_front` yields the next track id.
    pub bag: VecDeque<TrackId>,
    /// The track picked/played most recently (the current track while playing).
    pub last_played: Option<TrackId>,
    /// Ordered mode: index in `playlist.items` of the last played/current item.
    pub cursor: Option<usize>,
    /// Tracks played before the current one (most recent last). Excludes the current.
    pub history: Vec<TrackId>,
    /// Remembered resume position for `OnEnter::Resume`.
    pub saved: Option<ResumePoint>,
    /// Whether this playlist is the one bound to the current live scene.
    pub active: bool,
}

impl PlaylistRuntime {
    /// Reset everything that `OnEnter::Restart` resets (bag, cursor, last played,
    /// saved position, history). Keeps the `active` flag.
    pub fn reset_progress(&mut self) {
        self.bag.clear();
        self.last_played = None;
        self.cursor = None;
        self.history.clear();
        self.saved = None;
    }

    /// Drop every trace of a track that was removed from the library.
    pub fn forget_track(&mut self, id: TrackId) {
        self.bag.retain(|&t| t != id);
        self.history.retain(|&t| t != id);
        if self.saved.as_ref().is_some_and(|s| s.track_id == id) {
            self.saved = None;
        }
        if self.last_played == Some(id) {
            self.last_played = None;
        }
    }
}

/// Small deterministic PRNG (xorshift64*). No external dependency so shuffles are
/// reproducible in tests from a seed.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        // xorshift64* must never hold zero.
        Rng {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    /// Seed from wall-clock nanos and the process id.
    pub fn from_entropy() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5EED_1234_5678_9ABC);
        let seed = nanos
            ^ ((std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ 0xA076_1D64_78BD_642F;
        Rng::new(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform-ish value in `0..n` (returns 0 for n <= 1).
    pub fn gen_range(&mut self, n: usize) -> usize {
        if n <= 1 {
            return 0;
        }
        (self.next_u64() % n as u64) as usize
    }
}

/// In-place Fisher–Yates shuffle.
pub fn shuffle_slice<T>(items: &mut [T], rng: &mut Rng) {
    let n = items.len();
    if n < 2 {
        return;
    }
    for i in (1..n).rev() {
        let j = rng.gen_range(i + 1);
        items.swap(i, j);
    }
}

/// Build a fresh shuffle bag from `playable` (unique ids). When there is more than one
/// item and `avoid_first` is among them, that id is never placed first, so the
/// just-played track cannot immediately repeat across a cycle boundary.
pub fn build_bag(
    playable: &[TrackId],
    avoid_first: Option<TrackId>,
    rng: &mut Rng,
) -> VecDeque<TrackId> {
    let mut items = playable.to_vec();
    if items.len() > 1 {
        shuffle_slice(&mut items, rng);
        if let Some(avoid) = avoid_first {
            if items[0] == avoid {
                let j = 1 + rng.gen_range(items.len() - 1);
                items.swap(0, j);
            }
        }
    }
    items.into()
}

/// Unique playable ids of a playlist, in list order (duplicates are collapsed).
pub fn playable_ids<F: Fn(TrackId) -> bool>(playlist: &Playlist, is_playable: &F) -> Vec<TrackId> {
    let mut seen = HashSet::new();
    playlist
        .items
        .iter()
        .copied()
        .filter(|&id| seen.insert(id) && is_playable(id))
        .collect()
}

/// Record that `id` was picked/started: push the previous track to history (unless it
/// is the same id) and make `id` the last played track.
fn record_pick(rt: &mut PlaylistRuntime, id: TrackId) {
    if rt.last_played != Some(id) {
        if let Some(prev) = rt.last_played {
            rt.history.push(prev);
            if rt.history.len() > HISTORY_CAP {
                let overflow = rt.history.len() - HISTORY_CAP;
                rt.history.drain(0..overflow);
            }
        }
    }
    rt.last_played = Some(id);
}

// ---------------------------------------------------------------------------
// Next
// ---------------------------------------------------------------------------

/// Shuffle: pop the next playable item from the bag. Entries that were removed from
/// the playlist, removed from the library or are currently unplayable are dropped as
/// they are popped (they never get stuck in the bag). When the bag runs dry it is
/// rebuilt from the currently playable items with the just-played track kept out of
/// the first slot (unless it is the only item).
pub fn pick_next_shuffle<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
    rng: &mut Rng,
) -> Option<TrackId> {
    while let Some(id) = rt.bag.pop_front() {
        if playlist.items.contains(&id) && is_playable(id) {
            record_pick(rt, id);
            return Some(id);
        }
    }
    let playable = playable_ids(playlist, is_playable);
    if playable.is_empty() {
        return None;
    }
    rt.bag = build_bag(&playable, rt.last_played, rng);
    let id = rt.bag.pop_front()?;
    record_pick(rt, id);
    Some(id)
}

/// Ordered: the next playable item after the cursor, wrapping to index 0. A missing
/// cursor starts from index 0; an out-of-range cursor is clamped to the last item so
/// the following pick wraps to the top. Unplayable items are skipped.
pub fn pick_next_ordered<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
) -> Option<TrackId> {
    let n = playlist.items.len();
    if n == 0 {
        rt.cursor = None;
        return None;
    }
    let start = match rt.cursor {
        Some(c) => (c.min(n - 1) + 1) % n,
        None => 0,
    };
    for off in 0..n {
        let i = (start + off) % n;
        let id = playlist.items[i];
        if is_playable(id) {
            record_pick(rt, id);
            rt.cursor = Some(i);
            return Some(id);
        }
    }
    None
}

/// Pick the next track to play according to `playlist.mode`. Updates the runtime
/// (bag, cursor, last_played, history).
pub fn pick_next<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
    rng: &mut Rng,
) -> Option<TrackId> {
    match playlist.mode {
        PlaybackMode::Shuffle => pick_next_shuffle(rt, playlist, is_playable, rng),
        PlaybackMode::Ordered => pick_next_ordered(rt, playlist, is_playable),
    }
}

// ---------------------------------------------------------------------------
// Prev
// ---------------------------------------------------------------------------

/// Shuffle `Prev`: step back through `history` (skipping ids that were removed from
/// the playlist or are unplayable). `None` means "nothing to go back to" — the caller
/// restarts the current track.
pub fn pick_prev_shuffle<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
) -> Option<TrackId> {
    while let Some(candidate) = rt.history.pop() {
        if playlist.items.contains(&candidate) && is_playable(candidate) {
            rt.last_played = Some(candidate);
            return Some(candidate);
        }
    }
    None
}

/// Ordered `Prev`: the previous playable item before the cursor, wrapping to the last
/// item. With no cursor yet, starts from the last item. `None` when nothing is playable.
pub fn pick_prev_ordered<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
) -> Option<TrackId> {
    let n = playlist.items.len();
    if n == 0 {
        rt.cursor = None;
        return None;
    }
    let start = match rt.cursor {
        Some(c) => (c.min(n - 1) + n - 1) % n,
        None => n - 1,
    };
    for off in 0..n {
        let i = (start + n - (off % n)) % n;
        let id = playlist.items[i];
        if is_playable(id) {
            record_pick(rt, id);
            rt.cursor = Some(i);
            return Some(id);
        }
    }
    None
}

/// Pick the previous track according to `playlist.mode` (see the two variants).
pub fn pick_prev<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
) -> Option<TrackId> {
    match playlist.mode {
        PlaybackMode::Shuffle => pick_prev_shuffle(rt, playlist, is_playable),
        PlaybackMode::Ordered => pick_prev_ordered(rt, playlist, is_playable),
    }
}

// ---------------------------------------------------------------------------
// On-enter planning
// ---------------------------------------------------------------------------

/// What to do when a playlist becomes the live scene's playlist (or is un-paused).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartPlan {
    /// Start `track_id` at `position_ms` from the beginning of the track.
    Play { track_id: TrackId, position_ms: u64 },
    /// Nothing playable or empty playlist → stay silent.
    Silent,
}

fn plan_fresh<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
    rng: &mut Rng,
) -> StartPlan {
    match pick_next(rt, playlist, is_playable, rng) {
        Some(track_id) => StartPlan::Play {
            track_id,
            position_ms: 0,
        },
        None => StartPlan::Silent,
    }
}

/// Apply `playlist.on_enter`:
/// - `Fresh`: next pick from the current bag / cursor, from position 0.
/// - `Resume`: if a saved `(track_id, position_ms)` exists for this playlist and the
///   track is still in the playlist and playable, start that track at that offset
///   (the saved point is consumed). Otherwise behaves like `Fresh`.
/// - `Restart`: reset bag/cursor/last_played/saved/history, then pick the first track
///   from position 0 (ordered: index 0; shuffle: first of a fresh bag).
pub fn plan_on_enter<F: Fn(TrackId) -> bool>(
    rt: &mut PlaylistRuntime,
    playlist: &Playlist,
    is_playable: &F,
    rng: &mut Rng,
) -> StartPlan {
    match playlist.on_enter {
        OnEnter::Fresh => plan_fresh(rt, playlist, is_playable, rng),
        OnEnter::Resume => {
            if let Some(saved) = rt.saved.clone() {
                if playlist.items.contains(&saved.track_id) && is_playable(saved.track_id) {
                    rt.saved = None;
                    if matches!(playlist.mode, PlaybackMode::Ordered) {
                        rt.cursor = playlist.items.iter().position(|&t| t == saved.track_id);
                    }
                    // The resumed track must not be picked again from the bag.
                    rt.bag.retain(|&t| t != saved.track_id);
                    record_pick(rt, saved.track_id);
                    return StartPlan::Play {
                        track_id: saved.track_id,
                        position_ms: saved.position_ms,
                    };
                }
            }
            plan_fresh(rt, playlist, is_playable, rng)
        }
        OnEnter::Restart => {
            rt.reset_progress();
            plan_fresh(rt, playlist, is_playable, rng)
        }
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // fixtures tweak one runtime field at a time
mod tests {
    use super::*;
    use crate::api::{Library, OnEnter, PlaybackMode, Playlist, PlaylistId, TrackId};
    use std::collections::HashSet;

    fn playlist(mode: PlaybackMode, items: &[TrackId], on_enter: OnEnter) -> Playlist {
        Playlist {
            id: 1,
            name: "P".into(),
            scene: None,
            mode,
            on_enter,
            items: items.to_vec(),
            paused: false,
        }
    }

    fn all_playable() -> impl Fn(TrackId) -> bool {
        |_| true
    }

    fn playable_set(ids: &[TrackId]) -> impl Fn(TrackId) -> bool {
        let set: HashSet<TrackId> = ids.iter().copied().collect();
        move |id| set.contains(&id)
    }

    fn drain_cycle(rt: &mut PlaylistRuntime, pl: &Playlist, rng: &mut Rng) -> Vec<TrackId> {
        let mut out = Vec::new();
        for _ in 0..pl.items.len() {
            out.push(pick_next(rt, pl, &all_playable(), rng).expect("pick"));
        }
        out
    }

    // ------------------------------------------------------------- RNG / shuffle

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut r = Rng::new(7);
        let mut seen = HashSet::new();
        for _ in 0..200 {
            let v = r.gen_range(5);
            assert!(v < 5);
            seen.insert(v);
        }
        assert_eq!(seen.len(), 5, "all values reachable");
        assert_eq!(r.gen_range(0), 0);
        assert_eq!(r.gen_range(1), 0);
        // Zero seed is remapped, not stuck.
        let mut z = Rng::new(0);
        assert_ne!(z.next_u64(), 0);
        assert_ne!(z.next_u64(), 0);
    }

    #[test]
    fn fisher_yates_is_a_permutation() {
        let mut rng = Rng::new(99);
        let original: Vec<u32> = (0..50).collect();
        let mut items = original.clone();
        shuffle_slice(&mut items, &mut rng);
        let mut sorted = items.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, original, "same multiset");
        assert_ne!(items, original, "order actually changed");
    }

    // ------------------------------------------------------------- shuffle bag

    #[test]
    fn shuffle_cycle_plays_every_item_exactly_once() {
        let pl = playlist(PlaybackMode::Shuffle, &[10, 20, 30, 40, 50], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1234);
        for cycle in 0..20 {
            let played = drain_cycle(&mut rt, &pl, &mut rng);
            let unique: HashSet<TrackId> = played.iter().copied().collect();
            assert_eq!(
                unique.len(),
                5,
                "cycle {cycle}: each item once, got {played:?}"
            );
            assert_eq!(played.len(), 5);
        }
    }

    #[test]
    fn shuffle_never_repeats_across_cycle_boundary_for_many_seeds() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3, 4], OnEnter::Fresh);
        for seed in 1..=500u64 {
            let mut rt = PlaylistRuntime::default();
            let mut rng = Rng::new(seed);
            let mut prev_last = None;
            for _cycle in 0..10 {
                let played = drain_cycle(&mut rt, &pl, &mut rng);
                let mut all = played.clone();
                all.sort_unstable();
                assert_eq!(all, vec![1, 2, 3, 4], "full coverage for seed {seed}");
                if let Some(last) = prev_last {
                    assert_ne!(
                        played[0], last,
                        "seed {seed}: just-played track first in new bag"
                    );
                }
                prev_last = Some(*played.last().unwrap());
            }
        }
    }

    #[test]
    fn shuffle_two_items_alternate_across_boundaries() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2], OnEnter::Fresh);
        for seed in 1..=200u64 {
            let mut rt = PlaylistRuntime::default();
            let mut rng = Rng::new(seed);
            let mut prev: Option<TrackId> = None;
            for _ in 0..30 {
                let id = pick_next(&mut rt, &pl, &all_playable(), &mut rng).unwrap();
                if let Some(p) = prev {
                    assert_ne!(p, id, "seed {seed}: immediate repeat with two items");
                }
                prev = Some(id);
            }
        }
    }

    #[test]
    fn shuffle_single_item_repeats_forever() {
        let pl = playlist(PlaybackMode::Shuffle, &[7], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(5);
        for _ in 0..10 {
            assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(7));
        }
        // History stays clean (no consecutive duplicates).
        assert!(rt.history.is_empty());
        assert_eq!(rt.last_played, Some(7));
    }

    #[test]
    fn shuffle_empty_playlist_returns_none() {
        let pl = playlist(PlaybackMode::Shuffle, &[], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), None);
    }

    #[test]
    fn shuffle_skips_unplayable_items_and_drops_them_from_bag() {
        // Items 2 and 4 are unplayable; bag rebuilt from [1,3,5] only.
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3, 4, 5], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(77);
        let playable = playable_set(&[1, 3, 5]);
        for _ in 0..10 {
            let mut cycle = Vec::new();
            for _ in 0..3 {
                cycle.push(pick_next(&mut rt, &pl, &playable, &mut rng).unwrap());
            }
            let mut sorted = cycle.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, vec![1, 3, 5]);
            assert!(rt.bag.is_empty());
        }
        // If nothing is playable → None, nothing sticks in the bag.
        let none = playable_set(&[]);
        assert_eq!(pick_next(&mut rt, &pl, &none, &mut rng), None);
        assert!(
            rt.bag.is_empty(),
            "unplayable entries must not remain in the bag"
        );
    }

    #[test]
    fn shuffle_stale_bag_entries_are_dropped_at_pop_time() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(3);
        let mut ids = vec![1, 2, 3];
        shuffle_slice(&mut ids, &mut rng);
        rt.bag = ids.into();
        let first = rt.bag[0];

        // The item at the front of the bag is now unplayable: it must be skipped.
        let playable = move |id: TrackId| id != first;
        let picked = pick_next(&mut rt, &pl, &playable, &mut rng).unwrap();
        assert_ne!(picked, first);
        assert!(
            !rt.bag.contains(&first),
            "skipped item is gone from the bag"
        );

        // Removing an item from the playlist while it is in the bag: dropped too.
        let pl2 = playlist(PlaybackMode::Shuffle, &[1], OnEnter::Fresh); // only 1 remains
        let rt2 = &mut rt;
        rt2.last_played = None;
        for _ in 0..5 {
            assert_eq!(pick_next(rt2, &pl2, &all_playable(), &mut rng), Some(1));
        }
        assert!(rt2.bag.is_empty());
    }

    #[test]
    fn shuffle_removed_id_in_bag_is_skipped() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        rt.bag = VecDeque::from(vec![99, 2, 1, 3]); // 99 is not in the playlist
        let mut rng = Rng::new(8);
        let first = pick_next(&mut rt, &pl, &all_playable(), &mut rng).unwrap();
        assert_eq!(first, 2, "stale 99 dropped, 2 popped next");
        assert!(!rt.bag.contains(&99));
    }

    #[test]
    fn shuffle_rebuild_after_items_added_includes_new_items() {
        let mut pl = playlist(PlaybackMode::Shuffle, &[1, 2], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(11);
        let first_cycle = drain_cycle(&mut rt, &pl, &mut rng);
        assert_eq!(first_cycle.len(), 2);
        pl.items.push(3);
        // Next cycle (bag was empty) includes the new item.
        let second_cycle = drain_cycle(&mut rt, &pl, &mut rng);
        let mut sorted = second_cycle.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![1, 2, 3]);
        assert_ne!(second_cycle[0], first_cycle[1], "avoid immediate repeat");
    }

    #[test]
    fn shuffle_bag_keeps_remaining_picks_after_item_removed() {
        let mut pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        rt.bag = VecDeque::from(vec![1, 2, 3]);
        let mut rng = Rng::new(4);
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(1));
        assert_eq!(rt.bag, VecDeque::from(vec![2, 3]));
        // Remove 2 from the playlist; the bag still lists it but it is skipped.
        pl.items.retain(|&t| t != 2);
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(3));
        assert!(rt.bag.is_empty());
    }

    // ------------------------------------------------------------- ordered mode

    #[test]
    fn ordered_plays_in_order_and_wraps() {
        let pl = playlist(PlaybackMode::Ordered, &[10, 20, 30], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        let mut seq = Vec::new();
        for _ in 0..7 {
            seq.push(pick_next(&mut rt, &pl, &all_playable(), &mut rng).unwrap());
        }
        assert_eq!(seq, vec![10, 20, 30, 10, 20, 30, 10]);
        assert_eq!(rt.cursor, Some(0));
    }

    #[test]
    fn ordered_single_item_repeats() {
        let pl = playlist(PlaybackMode::Ordered, &[5], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        for _ in 0..4 {
            assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(5));
            assert_eq!(rt.cursor, Some(0));
        }
    }

    #[test]
    fn ordered_skips_unplayable_items() {
        let pl = playlist(PlaybackMode::Ordered, &[1, 2, 3, 4], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        let playable = playable_set(&[1, 3, 4]);
        let mut seq = Vec::new();
        for _ in 0..7 {
            seq.push(pick_next(&mut rt, &pl, &playable, &mut rng).unwrap());
        }
        assert_eq!(seq, vec![1, 3, 4, 1, 3, 4, 1]);

        // Nothing playable → None; cursor remains stable.
        let none = playable_set(&[]);
        assert_eq!(pick_next(&mut rt, &pl, &none, &mut rng), None);
        assert_eq!(rt.cursor, Some(0));
    }

    #[test]
    fn ordered_out_of_range_cursor_is_clamped_and_wraps() {
        let pl = playlist(PlaybackMode::Ordered, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        // Cursor past the end (items were removed externally) → wraps to index 0.
        rt.cursor = Some(10);
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(1));
        assert_eq!(rt.cursor, Some(0));
        // Cursor at last valid index → wraps to 0.
        rt.cursor = Some(2);
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(1));

        // Empty playlist clears the cursor and returns None.
        let empty = playlist(PlaybackMode::Ordered, &[], OnEnter::Fresh);
        assert_eq!(pick_next(&mut rt, &empty, &all_playable(), &mut rng), None);
        assert_eq!(rt.cursor, None);
    }

    #[test]
    fn ordered_prev_wraps_and_handles_missing_cursor() {
        let pl = playlist(PlaybackMode::Ordered, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        // No cursor yet → previous wraps to last item.
        assert_eq!(pick_prev(&mut rt, &pl, &all_playable()), Some(3));
        assert_eq!(rt.cursor, Some(2));
        assert_eq!(pick_prev(&mut rt, &pl, &all_playable()), Some(2));
        assert_eq!(pick_prev(&mut rt, &pl, &all_playable()), Some(1));
        assert_eq!(
            pick_prev(&mut rt, &pl, &all_playable()),
            Some(3),
            "wraps to end"
        );
        assert_eq!(rt.cursor, Some(2));

        // Then next continues after the cursor.
        let mut rng = Rng::new(1);
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(1));
    }

    #[test]
    fn ordered_prev_skips_unplayable() {
        let pl = playlist(PlaybackMode::Ordered, &[1, 2, 3, 4], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        rt.cursor = Some(1);
        let playable = playable_set(&[1, 4]);
        assert_eq!(pick_prev(&mut rt, &pl, &playable), Some(1));
        assert_eq!(rt.cursor, Some(0));
        rt.cursor = Some(3);
        assert_eq!(
            pick_prev(&mut rt, &pl, &playable),
            Some(1),
            "2,3 skipped going back"
        );
    }

    // ------------------------------------------------------------- shuffle prev / history

    #[test]
    fn shuffle_prev_walks_history_then_returns_none() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        rt.bag = VecDeque::from(vec![1, 2, 3]);
        let mut rng = Rng::new(1);
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(1));
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(2));
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(3));
        assert_eq!(rt.history, vec![1, 2]);
        assert_eq!(rt.last_played, Some(3));

        assert_eq!(pick_prev(&mut rt, &pl, &all_playable()), Some(2));
        assert_eq!(rt.last_played, Some(2));
        assert_eq!(pick_prev(&mut rt, &pl, &all_playable()), Some(1));
        assert_eq!(rt.last_played, Some(1));
        assert_eq!(
            pick_prev(&mut rt, &pl, &all_playable()),
            None,
            "nothing older → restart current"
        );
        assert!(rt.history.is_empty());
    }

    #[test]
    fn shuffle_prev_skips_history_entries_removed_or_unplayable() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        rt.history = vec![1, 2, 99];
        let playable = playable_set(&[1, 2, 3]);
        // 99 not in playlist → skipped; 2 found.
        assert_eq!(pick_prev(&mut rt, &pl, &playable), Some(2));
        // 2 is unplayable now → falls back to 1.
        let playable2 = playable_set(&[1, 3]);
        assert_eq!(pick_prev(&mut rt, &pl, &playable2), Some(1));
        assert_eq!(pick_prev(&mut rt, &pl, &playable2), None);
    }

    #[test]
    fn history_is_capped() {
        let pl = playlist(PlaybackMode::Ordered, &[1, 2], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        for _ in 0..(HISTORY_CAP + 50) {
            pick_next(&mut rt, &pl, &all_playable(), &mut rng).unwrap();
        }
        assert_eq!(rt.history.len(), HISTORY_CAP);
        assert!(rt.history.iter().all(|&id| id == 1 || id == 2));
    }

    #[test]
    fn consecutive_identical_picks_do_not_grow_history() {
        let pl = playlist(PlaybackMode::Shuffle, &[5], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        for _ in 0..10 {
            pick_next(&mut rt, &pl, &all_playable(), &mut rng);
        }
        assert!(rt.history.is_empty());
    }

    // ------------------------------------------------------------- on-enter modes

    #[test]
    fn on_enter_fresh_picks_next_from_bag_from_zero() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        rt.bag = VecDeque::from(vec![2, 3]);
        rt.last_played = Some(2);
        rt.saved = None;
        let mut rng = Rng::new(1);
        let plan = plan_on_enter(&mut rt, &pl, &all_playable(), &mut rng);
        assert_eq!(
            plan,
            StartPlan::Play {
                track_id: 2,
                position_ms: 0
            }
        );
    }

    #[test]
    fn on_enter_fresh_ordered_continues_after_cursor() {
        let pl = playlist(PlaybackMode::Ordered, &[1, 2, 3], OnEnter::Fresh);
        let mut rt = PlaylistRuntime::default();
        rt.cursor = Some(0);
        rt.last_played = Some(1);
        let mut rng = Rng::new(1);
        assert_eq!(
            plan_on_enter(&mut rt, &pl, &all_playable(), &mut rng),
            StartPlan::Play {
                track_id: 2,
                position_ms: 0
            }
        );
    }

    #[test]
    fn on_enter_resume_uses_saved_point_and_consumes_it() {
        let pl = playlist(PlaybackMode::Ordered, &[1, 2, 3], OnEnter::Resume);
        let mut rt = PlaylistRuntime::default();
        rt.cursor = Some(0);
        rt.last_played = Some(1);
        rt.bag = VecDeque::from(vec![2, 3]);
        rt.saved = Some(ResumePoint {
            track_id: 2,
            position_ms: 45_000,
        });
        let mut rng = Rng::new(1);
        let plan = plan_on_enter(&mut rt, &pl, &all_playable(), &mut rng);
        assert_eq!(
            plan,
            StartPlan::Play {
                track_id: 2,
                position_ms: 45_000
            }
        );
        assert_eq!(rt.saved, None, "saved point consumed");
        assert_eq!(rt.last_played, Some(2));
        assert_eq!(
            rt.cursor,
            Some(1),
            "ordered cursor now points at resumed track"
        );
        assert!(!rt.bag.contains(&2), "resumed track removed from bag");
        assert_eq!(rt.history, vec![1]);
        // Next after resume continues in order.
        assert_eq!(pick_next(&mut rt, &pl, &all_playable(), &mut rng), Some(3));
    }

    #[test]
    fn on_enter_resume_shuffle_removes_resumed_track_from_bag() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 3], OnEnter::Resume);
        let mut rt = PlaylistRuntime::default();
        rt.bag = VecDeque::from(vec![2, 3, 1]);
        rt.last_played = Some(1);
        rt.saved = Some(ResumePoint {
            track_id: 2,
            position_ms: 12_000,
        });
        let mut rng = Rng::new(1);
        assert_eq!(
            plan_on_enter(&mut rt, &pl, &all_playable(), &mut rng),
            StartPlan::Play {
                track_id: 2,
                position_ms: 12_000
            }
        );
        assert_eq!(rt.bag, VecDeque::from(vec![3, 1]));
        assert_eq!(rt.last_played, Some(2));
    }

    #[test]
    fn on_enter_resume_falls_back_to_fresh_when_saved_is_invalid() {
        // Track removed from playlist.
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2], OnEnter::Resume);
        let mut rt = PlaylistRuntime::default();
        rt.bag = VecDeque::from(vec![1, 2]);
        rt.saved = Some(ResumePoint {
            track_id: 99,
            position_ms: 5000,
        });
        let mut rng = Rng::new(1);
        assert_eq!(
            plan_on_enter(&mut rt, &pl, &all_playable(), &mut rng),
            StartPlan::Play {
                track_id: 1,
                position_ms: 0
            }
        );

        // Track in playlist but unplayable (missing file).
        let pl2 = playlist(PlaybackMode::Ordered, &[1, 2], OnEnter::Resume);
        let mut rt2 = PlaylistRuntime::default();
        rt2.saved = Some(ResumePoint {
            track_id: 1,
            position_ms: 5000,
        });
        let playable = playable_set(&[2]);
        assert_eq!(
            plan_on_enter(&mut rt2, &pl2, &playable, &mut rng),
            StartPlan::Play {
                track_id: 2,
                position_ms: 0
            }
        );

        // No saved point at all.
        let mut rt3 = PlaylistRuntime::default();
        assert_eq!(
            plan_on_enter(&mut rt3, &pl, &all_playable(), &mut rng),
            StartPlan::Play {
                track_id: 1,
                position_ms: 0
            }
        );
    }

    #[test]
    fn on_enter_restart_resets_and_plays_first() {
        // Ordered: always index 0 regardless of cursor.
        let pl = playlist(PlaybackMode::Ordered, &[1, 2, 3], OnEnter::Restart);
        let mut rt = PlaylistRuntime::default();
        rt.cursor = Some(2);
        rt.last_played = Some(3);
        rt.history = vec![1, 2];
        rt.saved = Some(ResumePoint {
            track_id: 2,
            position_ms: 9000,
        });
        rt.bag = VecDeque::from(vec![2]);
        let mut rng = Rng::new(1);
        assert_eq!(
            plan_on_enter(&mut rt, &pl, &all_playable(), &mut rng),
            StartPlan::Play {
                track_id: 1,
                position_ms: 0
            }
        );
        assert_eq!(rt.cursor, Some(0));
        assert_eq!(rt.last_played, Some(1));
        assert_eq!(rt.saved, None);
        assert!(rt.history.is_empty());
        assert!(rt.bag.is_empty());

        // Ordered: first unplayable item is skipped, still from the top.
        let mut rt_skip = PlaylistRuntime::default();
        let playable = playable_set(&[2, 3]);
        assert_eq!(
            plan_on_enter(&mut rt_skip, &pl, &playable, &mut rng),
            StartPlan::Play {
                track_id: 2,
                position_ms: 0
            }
        );

        // Shuffle: fresh bag, no avoid-first constraint after reset.
        let pls = playlist(PlaybackMode::Shuffle, &[10, 20, 30], OnEnter::Restart);
        for seed in 1..=50u64 {
            let mut rts = PlaylistRuntime::default();
            rts.last_played = Some(20);
            rts.bag = VecDeque::from(vec![10, 30]);
            let mut rng = Rng::new(seed);
            let plan = plan_on_enter(&mut rts, &pls, &all_playable(), &mut rng);
            let first = match plan {
                StartPlan::Play {
                    track_id,
                    position_ms: 0,
                } => track_id,
                other => panic!("unexpected plan {other:?}"),
            };
            assert!([10, 20, 30].contains(&first));
            assert_eq!(rts.last_played, Some(first));
            // The following picks cover the rest of the cycle.
            let mut rest = vec![first];
            for _ in 0..2 {
                rest.push(pick_next(&mut rts, &pls, &all_playable(), &mut rng).unwrap());
            }
            let mut sorted = rest.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, vec![10, 20, 30], "seed {seed}");
        }
    }

    #[test]
    fn on_enter_silent_when_nothing_playable() {
        for on_enter in OnEnter::ALL {
            let pl = playlist(PlaybackMode::Shuffle, &[1, 2], on_enter);
            let mut rt = PlaylistRuntime::default();
            rt.saved = Some(ResumePoint {
                track_id: 1,
                position_ms: 100,
            });
            let mut rng = Rng::new(1);
            let none = playable_set(&[]);
            assert_eq!(
                plan_on_enter(&mut rt, &pl, &none, &mut rng),
                StartPlan::Silent
            );
        }
        let pl = playlist(PlaybackMode::Ordered, &[], OnEnter::Resume);
        let mut rt = PlaylistRuntime::default();
        let mut rng = Rng::new(1);
        assert_eq!(
            plan_on_enter(&mut rt, &pl, &all_playable(), &mut rng),
            StartPlan::Silent
        );
    }

    #[test]
    fn runtime_reset_and_forget_track() {
        let mut rt = PlaylistRuntime {
            bag: VecDeque::from(vec![1, 2, 3]),
            last_played: Some(2),
            cursor: Some(1),
            history: vec![1],
            saved: Some(ResumePoint {
                track_id: 2,
                position_ms: 10,
            }),
            active: true,
        };
        rt.forget_track(2);
        assert_eq!(rt.bag, VecDeque::from(vec![1, 3]));
        assert_eq!(rt.last_played, None);
        assert_eq!(rt.history, vec![1]);
        assert_eq!(rt.saved, None);
        assert!(rt.active, "active flag untouched");

        rt.forget_track(1);
        assert_eq!(rt.bag, VecDeque::from(vec![3]));
        assert!(rt.history.is_empty());

        rt.reset_progress();
        assert!(rt.bag.is_empty());
        assert_eq!(rt.last_played, None);
        assert_eq!(rt.cursor, None);
        assert!(rt.history.is_empty());
        assert_eq!(rt.saved, None);
        assert!(rt.active);
    }

    #[test]
    fn playable_ids_dedupes_and_filters() {
        let pl = playlist(PlaybackMode::Shuffle, &[1, 2, 1, 3, 2], OnEnter::Fresh);
        let playable = playable_set(&[1, 3, 4]);
        assert_eq!(playable_ids(&pl, &playable), vec![1, 3]);
        // A library-free helper sanity: Playlist does not need a Library here.
        let _ = Library::default();
        let _: PlaylistId = pl.id;
    }
}
