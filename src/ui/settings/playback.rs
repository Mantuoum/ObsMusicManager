//! Settings → Playback: scene-entry behaviour, scene switch and crossfade toggles.

use rune::{col, row, text, El};
use rune_kit::{Kit, SegmentedControl, Slider, Switch};

use super::super::theme::{Pal, Space, Widths};
use super::super::AppState;
use super::common::{card, divider, heading_style, section_title, setting_row};
use crate::api::{OnEnter, SceneTransition, SCENE_TRANSITION_MAX_MS};

/// Default scene-entry choices in picker order.
const ON_ENTER_CHOICES: [OnEnter; 3] = [OnEnter::Fresh, OnEnter::Resume, OnEnter::Restart];

fn on_enter_slug(choice: OnEnter) -> &'static str {
    match choice {
        OnEnter::Fresh => "fresh",
        OnEnter::Resume => "resume",
        OnEnter::Restart => "restart",
    }
}

fn on_enter_from_index(i: usize) -> OnEnter {
    ON_ENTER_CHOICES.get(i).copied().unwrap_or(OnEnter::Fresh)
}

fn on_enter_hint(choice: OnEnter) -> &'static str {
    match choice {
        OnEnter::Fresh => "Start the next track from the beginning.",
        OnEnter::Resume => "Continue the saved track from its saved position.",
        OnEnter::Restart => "Reset the playlist and start from the top.",
    }
}

pub(super) fn tab_playback(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let st = s.settings();

    let enter_idx = ON_ENTER_CHOICES
        .iter()
        .position(|c| *c == st.default_on_enter)
        .unwrap_or(0);
    // Short segment labels keep the control compact; the accessible name of the group explains
    // what they choose and the hint under it describes the selected option.
    const ENTER_LABELS: [&str; 3] = ["Fresh", "Resume", "Restart"];
    let mut enter_seg = SegmentedControl::new(&ENTER_LABELS, Some(enter_idx))
        .label("When a scene becomes active")
        .fit()
        .on_pick(|s: &mut AppState, i, _| {
            let choice = on_enter_from_index(i);
            s.update_settings(move |st| st.default_on_enter = choice);
        });
    for (i, choice) in ON_ENTER_CHOICES.iter().enumerate() {
        enter_seg =
            enter_seg.segment_key(i, format!("playback-onenter-{}", on_enter_slug(*choice)));
    }
    let enter_seg = enter_seg.build(k);
    let default_card = card(p)
        .key("playback-default-card")
        .child(section_title(k, p, "When a scene becomes active", None))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(enter_seg),
        )
        .child(
            text(on_enter_hint(st.default_on_enter))
                .key("playback-onenter-hint")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );

    let transition_idx = if st.scene_transition == SceneTransition::Crossfade {
        1
    } else {
        0
    };
    let transition_seg = SegmentedControl::new(&["Cut", "Crossfade"], Some(transition_idx))
        .label("Scene switch transition")
        .fit()
        .on_pick(|s: &mut AppState, i, _| {
            let tr = if i == 1 {
                SceneTransition::Crossfade
            } else {
                SceneTransition::Cut
            };
            s.update_settings(move |st| st.scene_transition = tr);
        })
        .build(k)
        .key("settings-transition-mode");

    let cut = st.scene_transition == SceneTransition::Cut;
    let ms = s
        .transition_ms_drag
        .unwrap_or(st.scene_transition_ms)
        .min(SCENE_TRANSITION_MAX_MS);
    let transition_slider = Slider::new("set-transition-ms", ms as f32)
        .range(0.0..=SCENE_TRANSITION_MAX_MS as f32)
        .step(1.0)
        .label("Transition duration (ms)")
        .hide_label()
        .width(Widths::SLIDER_TRANSITION)
        .value_text(format!("{ms} ms"))
        .disabled(cut)
        .on_change(|s: &mut AppState, v, _done| {
            let ms = (v.round() as u32).min(SCENE_TRANSITION_MAX_MS);
            s.transition_ms_drag = Some(ms);
            s.update_settings(move |st| st.scene_transition_ms = ms);
        })
        .build(k)
        .key("settings-transition-slider");

    let pause_on = st.pause_crossfade;
    let pause_switch = Switch::new(pause_on)
        .label("Fade on Play / Pause")
        .hide_label()
        .on_toggle(move |s: &mut AppState| {
            let next = !pause_on;
            s.update_settings(move |st| st.pause_crossfade = next);
        })
        .build(k)
        .key("settings-pause-crossfade");

    let track_on = st.track_crossfade;
    let track_switch = Switch::new(track_on)
        .label("Fade on Next / Previous")
        .hide_label()
        .on_toggle(move |s: &mut AppState| {
            let next = !track_on;
            s.update_settings(move |st| st.track_crossfade = next);
        })
        .build(k)
        .key("settings-track-crossfade");

    let transition_card = card(p)
        .key("playback-transition-card")
        .child(section_title(k, p, "Scene switch", None))
        .child(setting_row(k, p, "Transition", None, transition_seg))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(super::common::row_label(
                    k,
                    p,
                    "Duration",
                    Some("0 disables fades"),
                ))
                .child(transition_slider)
                .child(
                    text(format!("{ms} ms"))
                        .key("settings-transition-value")
                        .font(k.ty.ui_medium)
                        .color(if cut { p.faint } else { p.text }),
                ),
        )
        .child(divider(p))
        .child(setting_row(
            k,
            p,
            "Play / Pause",
            Some("Fade out/in on Pause & Resume"),
            pause_switch,
        ))
        .child(divider(p))
        .child(setting_row(
            k,
            p,
            "Track changes",
            Some("Fade on Next/Previous"),
            track_switch,
        ));

    col()
        .key("settings-playback")
        .w_full()
        .gap(Space::LG)
        .child(text("Playback").font(heading_style(k)).color(p.text))
        .child(default_card)
        .child(transition_card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_enter_choices_map_to_segments_and_hints() {
        // The SegmentedControl handles arrow navigation; these helpers only map its index
        // to the stored choice and the stable segment keys.
        assert_eq!(on_enter_slug(OnEnter::Fresh), "fresh");
        assert_eq!(on_enter_slug(OnEnter::Resume), "resume");
        assert_eq!(on_enter_slug(OnEnter::Restart), "restart");
        assert_eq!(on_enter_from_index(0), OnEnter::Fresh);
        assert_eq!(on_enter_from_index(1), OnEnter::Resume);
        assert_eq!(on_enter_from_index(2), OnEnter::Restart);
        assert_eq!(on_enter_from_index(9), OnEnter::Fresh);
        for choice in ON_ENTER_CHOICES {
            assert!(!on_enter_hint(choice).is_empty());
        }
    }
}
