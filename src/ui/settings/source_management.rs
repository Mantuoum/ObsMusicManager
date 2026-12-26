//! Settings → OBS: automatic OBS source management (switch, scene exclusion list
//! with live per-scene source status from the snapshot) and the OBS audio track
//! selection (tracks 1–6). Purely snapshot-driven: no timers, animations or
//! background work, so an idle settings screen stays idle.

use std::rc::Rc;

use rune::{col, el, icon, row, text, Color, Cursor, El, Tx};
use rune_kit::{Kit, Switch};

use super::super::theme::{Heights, Pal, Radius, Space};
use super::super::widgets::{self, *};
use super::super::AppState;
use super::common::{card, divider, section_title, setting_row};
use crate::api::{
    set_scene_excluded, toggle_audio_track, ObsSourcePresence, Playlist, Snapshot,
    OBS_AUDIO_TRACK_COUNT,
};

/// Live status of the active route's OBS source in one scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SceneSourceStatus {
    /// The scene is excluded from automatic source management.
    Excluded,
    /// A top-level scene item of the source exists and is enabled.
    Present,
    /// The source exists in the scene but every matching item is disabled in OBS.
    DisabledInObs,
    /// No top-level scene item of the source exists in the scene.
    Missing,
    /// The scene has no bound playlist or an empty playlist, so automatic
    /// management skips it.
    NoSongs,
    /// A saved exclusion names a scene OBS no longer reports (still shown so it
    /// can be un-excluded).
    NotInObs,
}

impl SceneSourceStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            SceneSourceStatus::Excluded => "Excluded",
            SceneSourceStatus::Present => "Present",
            SceneSourceStatus::DisabledInObs => "Disabled in OBS",
            SceneSourceStatus::Missing => "Not present",
            SceneSourceStatus::NoSongs => "No songs \u{2014} skipped",
            SceneSourceStatus::NotInObs => "Not in OBS",
        }
    }

    fn color(self, p: &Pal) -> Color {
        match self {
            SceneSourceStatus::Excluded => p.muted,
            SceneSourceStatus::Present => p.accent_text(),
            SceneSourceStatus::DisabledInObs => p.amber_text(),
            SceneSourceStatus::Missing => p.faint,
            SceneSourceStatus::NoSongs => p.muted,
            SceneSourceStatus::NotInObs => p.faint,
        }
    }
}

/// True when `scene` has a bound playlist with at least one track (a "song-bearing"
/// scene that automatic source management targets).
pub(super) fn scene_has_songs(playlists: &[Playlist], scene: &str) -> bool {
    playlists
        .iter()
        .any(|pl| pl.scene.as_deref() == Some(scene) && !pl.items.is_empty())
}

/// Scenes shown in the exclusion list: every OBS scene in order, followed by saved
/// exclusions whose scene OBS no longer reports (so stale names can be un-excluded).
pub(super) fn exclusion_scenes(scenes: &[String], excluded: &[String]) -> Vec<String> {
    let mut out: Vec<String> = scenes.to_vec();
    for name in excluded {
        if !out.iter().any(|existing| existing == name) {
            out.push(name.clone());
        }
    }
    out
}

/// Per-scene source status shown beside each scene's exclusion toggle. A stale saved
/// exclusion wins (so it can be un-excluded), then an excluded scene, then scenes
/// without songs (skipped), then the live OBS presence (disabled never claims
/// "Present").
pub(super) fn scene_source_status(
    scene: &str,
    in_obs: bool,
    excluded: bool,
    has_songs: bool,
    presence: &ObsSourcePresence,
) -> SceneSourceStatus {
    if !in_obs {
        return SceneSourceStatus::NotInObs;
    }
    if excluded {
        return SceneSourceStatus::Excluded;
    }
    if !has_songs {
        return SceneSourceStatus::NoSongs;
    }
    if presence.disabled_in(scene) {
        return SceneSourceStatus::DisabledInObs;
    }
    if presence.present_in(scene) {
        return SceneSourceStatus::Present;
    }
    SceneSourceStatus::Missing
}

/// Compact checkbox-style chip (role checkbox, checked = selected, keyboard
/// activatable with Enter/Space). Used for the scene exclusion toggles and the six
/// audio track toggles.
#[allow(clippy::too_many_arguments)]
fn check_chip(
    k: &Kit,
    p: &Pal,
    key: String,
    visible_label: &str,
    a11y_label: String,
    help: String,
    checked: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> El {
    let check_color = if checked {
        p.accent
    } else {
        Color::TRANSPARENT
    };
    let glyph = if checked {
        icon(&CHECK, 11.0).color(if p.light { p.bg } else { Color::WHITE })
    } else {
        el()
    };
    let box_el = el()
        .size(Space::XL, Space::XL)
        .radius(Radius::SM)
        .border(1.5, if checked { p.accent } else { p.border })
        .fill(check_color)
        .center()
        .child(glyph);
    let toggle: Rc<dyn Fn(&mut AppState)> = Rc::new(on_toggle);
    let on_press = Rc::clone(&toggle);
    let chip = row()
        .key(key)
        .role("checkbox")
        .label(a11y_label)
        .checked(checked)
        .help(help)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(Heights::SETTINGS_BUTTON_SM)
        .px(Space::SM)
        .gap(Space::SM)
        .center_y()
        .radius(Radius::MD)
        .fill(if checked { p.selected_fill() } else { p.card })
        .border(
            if checked { 1.5 } else { 1.0 },
            if checked { p.accent } else { p.border_soft },
        )
        .hover(p.hover())
        .press(p.press())
        .on_press(move |s: &mut AppState| on_press(s))
        .child(box_el)
        .child(
            text(visible_label.to_string())
                .font(k.ty.small_medium)
                .color(if checked { p.text } else { p.muted })
                .nowrap(),
        );
    widgets::key_activate(chip, move |s: &mut AppState, _tx: &mut Tx| toggle(s))
}

/// One scene row in the exclusion list: scene name, live status badge from the
/// snapshot and the "Exclude" checkbox chip.
fn scene_exclusion_row(
    s: &AppState,
    k: &Kit,
    p: &Pal,
    snap: &Snapshot,
    index: usize,
    scene: &str,
) -> El {
    let excluded = s
        .settings()
        .source_excluded_scenes
        .iter()
        .any(|existing| existing == scene);
    let in_obs = snap.obs.scenes.iter().any(|existing| existing == scene);
    let has_songs = scene_has_songs(&snap.playlists, scene);
    let status = scene_source_status(
        scene,
        in_obs,
        excluded,
        has_songs,
        &snap.obs.source_presence,
    );
    let name = scene.to_string();
    let toggle = move |s: &mut AppState| {
        let scene = name.clone();
        s.update_settings(move |st| {
            set_scene_excluded(&mut st.source_excluded_scenes, &scene, !excluded);
        });
    };
    row()
        .key(format!("obs-source-scene-{index}"))
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(
            text(scene.to_string())
                .key(format!("obs-source-scene-name-{index}"))
                .font(k.ty.ui)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(status.label().to_string())
                .key(format!("obs-source-status-{index}"))
                .font(k.ty.small_medium)
                .color(status.color(p))
                .nowrap(),
        )
        .child(check_chip(
            k,
            p,
            format!("obs-source-exclude-{index}"),
            "Exclude",
            format!("Exclude {scene}"),
            if excluded {
                if in_obs {
                    format!("Include \u{201c}{scene}\u{201d} in automatic source management again")
                } else {
                    format!(
                        "\u{201c}{scene}\u{201d} is not in OBS \u{2014} untick to forget this saved exclusion"
                    )
                }
            } else {
                format!("Never auto-manage or auto-start \u{201c}{scene}\u{201d}")
            },
            excluded,
            toggle,
        ))
}

/// Compact error callout for a failed automatic source change (`obs.auto_source_error`).
pub(super) fn auto_source_error_row(k: &Kit, p: &Pal, key: &'static str, message: &str) -> El {
    row()
        .key(format!("{key}-row"))
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .items_start()
        .padding(Space::SM)
        .radius(Radius::MD)
        .fill(p.red.alpha(0.08))
        .border(1.0, p.red.alpha(0.5))
        .child(
            el().mt(Space::XXS)
                .child(icon(&widgets::ERROR, 14.0).color(p.red)),
        )
        .child(
            text(message.to_string())
                .key(key)
                .font(k.ty.small)
                .color(p.red_text())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Compact paused hint shown after a manual removal while automatic source
/// management is on (`obs.auto_source_suppressed`).
fn auto_source_paused_row(k: &Kit, p: &Pal) -> El {
    row()
        .key("obs-auto-source-paused-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .items_start()
        .padding(Space::SM)
        .radius(Radius::MD)
        .fill(p.amber.alpha(0.08))
        .border(1.0, p.amber.alpha(0.45))
        .child(
            el().mt(Space::XXS)
                .child(icon(&widgets::WARNING, 14.0).color(p.amber)),
        )
        .child(
            text("Automatic placement paused after manual removal \u{2014} Set up OBS source, switch route, or toggle automatic management to resume.")
                .key("obs-auto-source-paused")
                .font(k.ty.small)
                .color(p.amber_text())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Automatic source management card: the master switch plus the scene exclusion
/// list with live per-scene source status.
pub(super) fn auto_source_card(s: &AppState, k: &Kit, p: &Pal, snap: &Snapshot) -> El {
    let st = s.settings();
    let on = st.auto_manage_obs_source;
    let manage_switch = Switch::new(on)
        .label("Automatic source management")
        .hide_label()
        .on_toggle(move |s: &mut AppState| {
            let next = !on;
            s.update_settings(move |st| st.auto_manage_obs_source = next);
        })
        .build(k)
        .key("obs-auto-source-manage");
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .child(setting_row(
            k,
            p,
            "Automatic source management",
            Some(
                "Keeps the active route\u{2019}s source in scenes with songs and switches sources when the audio route changes. Only placement and cleanup follow this switch; OBS audio tracks are always applied.",
            ),
            manage_switch,
        ));
    if let Some(err) = snap
        .obs
        .auto_source_error
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        body = body.child(auto_source_error_row(k, p, "obs-auto-source-error", err));
    }
    if snap.obs.auto_source_suppressed {
        body = body.child(auto_source_paused_row(k, p));
    }
    let listed = exclusion_scenes(&snap.obs.scenes, &st.source_excluded_scenes);
    if listed.is_empty() {
        let empty = if snap.obs.connected {
            "No scenes reported by OBS."
        } else {
            "Connect to OBS to list scenes."
        };
        body = body.child(divider(p)).child(
            text(empty)
                .key("obs-source-exclusion-empty")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    } else {
        body = body.child(divider(p)).child(
            text("Scene exclusions")
                .key("obs-source-exclusions-label")
                .font(k.ty.small_medium)
                .color(p.muted),
        );
        let mut list = col()
            .key("obs-source-exclusions")
            .w_full()
            .min_w(0.0)
            .gap(Space::XS);
        for (index, scene) in listed.iter().enumerate() {
            list = list.child(scene_exclusion_row(s, k, p, snap, index, scene));
        }
        body = body.child(list);
    }
    card(p).key("obs-auto-source-card").child(body)
}

/// OBS audio tracks card: six track toggles (1–6) reflected in the source's mix.
pub(super) fn audio_tracks_card(s: &AppState, k: &Kit, p: &Pal) -> El {
    let selected = s.settings().obs_source_audio_tracks.clone();
    let mut tracks_row = row()
        .key("obs-audio-tracks")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .flex_wrap();
    for track in 1..=OBS_AUDIO_TRACK_COUNT {
        let checked = selected.contains(&track);
        let toggle = move |s: &mut AppState| {
            s.update_settings(move |st| {
                let next = toggle_audio_track(&st.obs_source_audio_tracks, track);
                st.obs_source_audio_tracks = next;
            });
        };
        tracks_row = tracks_row.child(check_chip(
            k,
            p,
            format!("obs-audio-track-{track}"),
            &format!("Track {track}"),
            format!("Track {track}"),
            format!("Mix the app's OBS source into OBS audio track {track}"),
            checked,
            toggle,
        ));
    }
    let mut card_el = card(p)
        .key("obs-audio-tracks-card")
        .child(section_title(
            k,
            p,
            "OBS audio tracks",
            Some("Which OBS audio tracks the app's source is mixed into for recording/streaming."),
        ))
        .child(tracks_row);
    if selected.is_empty() {
        card_el = card_el.child(
            row()
                .key("obs-audio-tracks-empty-row")
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .items_start()
                .child(
                    el().mt(Space::XXS)
                        .child(icon(&widgets::WARNING, 14.0).color(p.amber)),
                )
                .child(
                    text("No tracks selected \u{2014} OBS won't record or stream this source.")
                        .key("obs-audio-tracks-empty")
                        .font(k.ty.small)
                        .color(p.amber_text())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    card_el
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::audio_tracks_label;

    fn presence(present: &[&str], disabled: &[&str]) -> ObsSourcePresence {
        ObsSourcePresence {
            source_found: true,
            present_scenes: present.iter().map(|s| (*s).to_owned()).collect(),
            disabled_scenes: disabled.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn playlist(scene: Option<&str>, items: Vec<u64>) -> Playlist {
        Playlist {
            id: 1,
            name: scene.unwrap_or("none").to_string(),
            scene: scene.map(str::to_string),
            mode: crate::api::PlaybackMode::Shuffle,
            on_enter: crate::api::OnEnter::Fresh,
            items,
            paused: false,
        }
    }

    #[test]
    fn scene_status_covers_present_disabled_missing_excluded_no_songs_and_stale() {
        let p = presence(&["Scene 1", "Scene 2"], &["Scene 2"]);
        assert_eq!(
            scene_source_status("Scene 1", true, false, true, &p),
            SceneSourceStatus::Present
        );
        assert_eq!(
            scene_source_status("Scene 2", true, false, true, &p),
            SceneSourceStatus::DisabledInObs
        );
        assert_eq!(
            scene_source_status("Scene 3", true, false, true, &p),
            SceneSourceStatus::Missing
        );
        // Excluded wins over the live OBS state.
        assert_eq!(
            scene_source_status("Scene 1", true, true, true, &p),
            SceneSourceStatus::Excluded
        );
        assert_eq!(
            scene_source_status("Scene 2", true, true, true, &p),
            SceneSourceStatus::Excluded
        );
        // Scenes without songs are skipped, not "Not present".
        assert_eq!(
            scene_source_status("Scene 3", true, false, false, &p),
            SceneSourceStatus::NoSongs
        );
        assert_eq!(
            scene_source_status("Scene 1", true, false, false, &p),
            SceneSourceStatus::NoSongs
        );
        // Excluded still shows as Excluded for a songless scene that is in OBS.
        assert_eq!(
            scene_source_status("Scene 3", true, true, false, &p),
            SceneSourceStatus::Excluded
        );
        // A saved exclusion whose scene OBS no longer reports is shown as stale.
        assert_eq!(
            scene_source_status("Old Scene", false, true, false, &p),
            SceneSourceStatus::NotInObs
        );
        assert_eq!(
            scene_source_status("Old Scene", false, false, true, &p),
            SceneSourceStatus::NotInObs
        );
        // No source at all: every non-excluded scene with songs is missing.
        let none = ObsSourcePresence::default();
        assert_eq!(
            scene_source_status("Scene 1", true, false, true, &none),
            SceneSourceStatus::Missing
        );
        assert_eq!(SceneSourceStatus::Present.label(), "Present");
        assert_eq!(SceneSourceStatus::DisabledInObs.label(), "Disabled in OBS");
        assert_eq!(SceneSourceStatus::Missing.label(), "Not present");
        assert_eq!(SceneSourceStatus::Excluded.label(), "Excluded");
        assert_eq!(
            SceneSourceStatus::NoSongs.label(),
            "No songs \u{2014} skipped"
        );
        assert_eq!(SceneSourceStatus::NotInObs.label(), "Not in OBS");
    }

    #[test]
    fn exclusion_scenes_keep_obs_order_and_append_stale_saved_names() {
        let scenes = vec!["Scene 1".to_string(), "Scene 2".to_string()];
        assert_eq!(exclusion_scenes(&scenes, &[]), scenes);
        let listed = exclusion_scenes(
            &scenes,
            &[
                "Scene 2".to_string(),
                "Old Scene".to_string(),
                "Old Scene".to_string(),
                "Scene 1".to_string(),
            ],
        );
        assert_eq!(
            listed,
            vec![
                "Scene 1".to_string(),
                "Scene 2".to_string(),
                "Old Scene".to_string()
            ]
        );
        // Offline with saved exclusions: stale names still appear so they can be cleared.
        assert_eq!(
            exclusion_scenes(&[], &["Old Scene".to_string()]),
            vec!["Old Scene".to_string()]
        );
        assert!(exclusion_scenes(&[], &[]).is_empty());
    }

    #[test]
    fn scene_has_songs_requires_bound_playlist_with_items() {
        let playlists = vec![
            playlist(Some("Scene 1"), vec![1, 2]),
            playlist(Some("Scene 2"), vec![]),
            playlist(None, vec![3]),
        ];
        assert!(scene_has_songs(&playlists, "Scene 1"));
        assert!(!scene_has_songs(&playlists, "Scene 2"));
        assert!(!scene_has_songs(&playlists, "Scene 3"));
        assert!(!scene_has_songs(&playlists, ""));
        assert!(!scene_has_songs(&[], "Scene 1"));
    }

    #[test]
    fn track_labels_and_count_are_stable() {
        assert_eq!(OBS_AUDIO_TRACK_COUNT, 6);
        assert_eq!(audio_tracks_label(&[1]), "Track 1");
        assert_eq!(audio_tracks_label(&[2, 4]), "Track 2, Track 4");
        assert_eq!(audio_tracks_label(&[]), "No tracks");
    }
}
