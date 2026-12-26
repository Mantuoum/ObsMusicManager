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
    audio_tracks_label, set_scene_excluded, toggle_audio_track, ObsSourcePresence, Snapshot,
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
}

impl SceneSourceStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            SceneSourceStatus::Excluded => "Excluded",
            SceneSourceStatus::Present => "Present",
            SceneSourceStatus::DisabledInObs => "Disabled in OBS",
            SceneSourceStatus::Missing => "Not present",
        }
    }

    fn color(self, p: &Pal) -> Color {
        match self {
            SceneSourceStatus::Excluded => p.muted,
            SceneSourceStatus::Present => p.accent_text(),
            SceneSourceStatus::DisabledInObs => p.amber_text(),
            SceneSourceStatus::Missing => p.faint,
        }
    }
}

/// Per-scene source status shown beside each scene's exclusion toggle: excluded
/// wins over the live OBS presence; a disabled scene item never claims "Present".
pub(super) fn scene_source_status(
    scene: &str,
    excluded: bool,
    presence: &ObsSourcePresence,
) -> SceneSourceStatus {
    if excluded {
        return SceneSourceStatus::Excluded;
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
    let status = scene_source_status(scene, excluded, &snap.obs.source_presence);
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
                format!("Include \u{201c}{scene}\u{201d} in automatic source management again")
            } else {
                format!("Never auto-manage or auto-start \u{201c}{scene}\u{201d}")
            },
            excluded,
            toggle,
        ))
}

/// Automatic source management card: the master switch plus the scene exclusion
/// list with live per-scene source status.
pub(super) fn auto_source_card(s: &AppState, k: &Kit, p: &Pal, snap: &Snapshot) -> El {
    let on = s.settings().auto_manage_obs_source;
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
                "Keeps the active source in scenes with songs; switches sources when the audio route changes. Excluded scenes are never changed automatically.",
            ),
            manage_switch,
        ));
    let scenes = &snap.obs.scenes;
    if scenes.is_empty() {
        body = body.child(divider(p)).child(
            text("Connect to OBS to list scenes.")
                .key("obs-source-exclusion-empty")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
    } else {
        body = body.child(divider(p)).child(
            text("Excluded scenes aren't auto-managed or auto-started.")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
        let mut list = col()
            .key("obs-source-exclusions")
            .w_full()
            .min_w(0.0)
            .gap(Space::XS);
        for (index, scene) in scenes.iter().enumerate() {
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
    let summary = audio_tracks_label(&selected);
    card(p)
        .key("obs-audio-tracks-card")
        .child(section_title(
            k,
            p,
            "OBS audio tracks",
            Some("Which OBS audio tracks the app's source is mixed into for recording/streaming."),
        ))
        .child(tracks_row)
        .child(
            text(format!("Mixed into: {summary}"))
                .key("obs-audio-tracks-summary")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presence(present: &[&str], disabled: &[&str]) -> ObsSourcePresence {
        ObsSourcePresence {
            source_found: true,
            present_scenes: present.iter().map(|s| (*s).to_owned()).collect(),
            disabled_scenes: disabled.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn scene_status_covers_present_disabled_missing_and_excluded() {
        let p = presence(&["Scene 1", "Scene 2"], &["Scene 2"]);
        assert_eq!(
            scene_source_status("Scene 1", false, &p),
            SceneSourceStatus::Present
        );
        assert_eq!(
            scene_source_status("Scene 2", false, &p),
            SceneSourceStatus::DisabledInObs
        );
        assert_eq!(
            scene_source_status("Scene 3", false, &p),
            SceneSourceStatus::Missing
        );
        // Excluded wins over the live OBS state.
        assert_eq!(
            scene_source_status("Scene 1", true, &p),
            SceneSourceStatus::Excluded
        );
        assert_eq!(
            scene_source_status("Scene 2", true, &p),
            SceneSourceStatus::Excluded
        );
        // No source at all: every non-excluded scene is missing.
        let none = ObsSourcePresence::default();
        assert_eq!(
            scene_source_status("Scene 1", false, &none),
            SceneSourceStatus::Missing
        );
        assert_eq!(SceneSourceStatus::Present.label(), "Present");
        assert_eq!(SceneSourceStatus::DisabledInObs.label(), "Disabled in OBS");
        assert_eq!(SceneSourceStatus::Missing.label(), "Not present");
        assert_eq!(SceneSourceStatus::Excluded.label(), "Excluded");
    }

    #[test]
    fn track_labels_and_count_are_stable() {
        assert_eq!(OBS_AUDIO_TRACK_COUNT, 6);
        assert_eq!(audio_tracks_label(&[1]), "Track 1");
        assert_eq!(audio_tracks_label(&[2, 4]), "Track 2, Track 4");
        assert_eq!(audio_tracks_label(&[]), "No tracks");
    }
}
