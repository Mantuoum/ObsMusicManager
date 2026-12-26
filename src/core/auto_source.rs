//! Pure planning helpers for automatic OBS source management: which OBS scenes are
//! managed, which ones must contain the active route's source (`target_scenes`) and
//! which ones are eligible for route-change cleanup (`cleanup_scenes`). No I/O, no
//! threading; the engine calls these only from its event handlers, never from the
//! 250 ms tick.

use crate::api::Playlist;

/// Scenes managed by automatic source management: every current OBS scene (OBS
/// order) that is not in the exclusion list. Scene names are compared exactly
/// (case-sensitive), matching how OBS names scenes and how `obs_source_name` targets
/// inputs.
pub(crate) fn managed_scenes(scenes: &[String], excluded: &[String]) -> Vec<String> {
    scenes
        .iter()
        .filter(|scene| !excluded.iter().any(|excluded| excluded == *scene))
        .cloned()
        .collect()
}

/// Scenes that must contain the active route's source: managed scenes (OBS order)
/// whose bound playlist exists and has at least one item ("has songs"). Scenes
/// without a playlist or with an empty playlist are skipped. Excluded scenes are
/// never included.
pub(crate) fn source_target_scenes(
    scenes: &[String],
    excluded: &[String],
    playlists: &[Playlist],
) -> Vec<String> {
    managed_scenes(scenes, excluded)
        .into_iter()
        .filter(|scene| {
            playlists.iter().any(|playlist| {
                playlist.scene.as_deref() == Some(scene.as_str()) && !playlist.items.is_empty()
            })
        })
        .collect()
}

/// Scenes from which the previous route's source scene items are removed after a
/// route change: every managed scene (excluded scenes are never touched).
pub(crate) fn cleanup_scenes(scenes: &[String], excluded: &[String]) -> Vec<String> {
    managed_scenes(scenes, excluded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{OnEnter, PlaybackMode, PlaylistId};

    fn scene(name: &str) -> String {
        name.to_owned()
    }

    fn playlist(id: PlaylistId, scene: &str, items: &[u64]) -> Playlist {
        Playlist {
            id,
            name: scene.to_owned(),
            scene: Some(scene.to_owned()),
            mode: PlaybackMode::Shuffle,
            on_enter: OnEnter::Fresh,
            items: items.to_vec(),
            paused: false,
        }
    }

    #[test]
    fn managed_scenes_preserve_obs_order_and_drop_exact_exclusions() {
        let scenes = vec![scene("Intro"), scene("Game"), scene("Chat"), scene("Outro")];
        let excluded = vec![scene("Chat"), scene("game")];
        assert_eq!(
            managed_scenes(&scenes, &excluded),
            vec![scene("Intro"), scene("Game"), scene("Outro")],
            "case-sensitive exact matching; excluded scene removed, OBS order kept"
        );
        assert_eq!(managed_scenes(&scenes, &[]), scenes);
        assert_eq!(
            managed_scenes(
                &scenes,
                &[scene("Intro"), scene("Game"), scene("Chat"), scene("Outro")]
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn target_scenes_need_a_bound_playlist_with_items() {
        let scenes = vec![
            scene("Songs"),
            scene("Empty"),
            scene("NoPlaylist"),
            scene("Excluded"),
        ];
        let playlists = vec![
            playlist(1, "Songs", &[10, 11]),
            playlist(2, "Empty", &[]),
            playlist(3, "Excluded", &[12]),
            playlist(4, "NotAnObsScene", &[13]),
        ];
        let excluded = vec![scene("Excluded")];
        assert_eq!(
            source_target_scenes(&scenes, &excluded, &playlists),
            vec![scene("Songs")],
            "empty playlists, missing playlists, excluded scenes and non-OBS scenes are skipped"
        );

        // No exclusions: songs + excluded-now-managed scene, still in OBS order.
        assert_eq!(
            source_target_scenes(&scenes, &[], &playlists),
            vec![scene("Songs"), scene("Excluded")]
        );
        // No playlists at all: nothing is eligible.
        assert!(source_target_scenes(&scenes, &[], &[]).is_empty());
    }

    #[test]
    fn cleanup_scenes_are_all_managed_scenes() {
        let scenes = vec![scene("A"), scene("B"), scene("C")];
        let excluded = vec![scene("B")];
        assert_eq!(
            cleanup_scenes(&scenes, &excluded),
            vec![scene("A"), scene("C")],
            "cleanup covers managed scenes regardless of playlist contents"
        );
    }
}
