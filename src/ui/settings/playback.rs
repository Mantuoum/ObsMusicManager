//! Settings → Playback: scene-entry behaviour and transition/crossfade controls.

use rune::{col, el, row, text, Color, Cursor, El, Tx};
use rune_kit::{Kit, SegmentedControl, Slider, Switch};

use super::super::theme::{Pal, Radius, Space, Widths};
use super::super::widgets::{self, *};
use super::super::AppState;
use super::common::{card, divider, heading_style, note_card, section_title, toggle_row};
use crate::api::{OnEnter, SceneTransition, SCENE_TRANSITION_MAX_MS};

fn on_enter_slug(choice: OnEnter) -> &'static str {
    match choice {
        OnEnter::Fresh => "fresh",
        OnEnter::Resume => "resume",
        OnEnter::Restart => "restart",
    }
}

fn adjacent_on_enter(choice: OnEnter, delta: isize) -> OnEnter {
    let list = OnEnter::ALL;
    let idx = list.iter().position(|c| *c == choice).unwrap_or(0);
    let len = list.len() as isize;
    list[((idx as isize + delta).rem_euclid(len)) as usize]
}

/// One interactive radio option for the default scene-entry behaviour (pointer press, Enter/Space
/// activation from `widgets::key_activate`, and Up/Down/Left/Right to move between choices).
fn on_enter_row(k: &Kit, p: &Pal, choice: OnEnter, desc: &'static str, active: bool) -> El {
    let slug = on_enter_slug(choice);
    let row_el = row()
        .key(format!("playback-onenter-{slug}"))
        .role("radio")
        .label(choice.label())
        .checked(active)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .padding(Space::MD)
        .radius(Radius::LG)
        .fill(if active {
            p.selected_fill()
        } else {
            Color::TRANSPARENT
        })
        .border(1.0, if active { p.accent } else { p.border_soft })
        .hover(p.hover())
        .press(p.press())
        .on_press(move |s: &mut AppState| {
            s.update_settings(move |st| st.default_on_enter = choice);
        })
        .child(
            el().mt(Space::XXS)
                .size(Space::XL, Space::XL)
                .radius(Radius::PILL)
                .border(1.5, if active { p.accent } else { p.border })
                .center()
                .child(if active {
                    dot(p.accent, Space::MD)
                } else {
                    el()
                }),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(Space::XXS)
                .child(text(choice.label()).font(k.ty.ui_medium).color(p.text))
                .child(text(desc).font(k.ty.small).color(p.muted).wrap()),
        );
    let row_el = widgets::key_activate(row_el, move |s: &mut AppState, _tx: &mut Tx| {
        s.update_settings(move |st| st.default_on_enter = choice);
    });
    row_el.chain_on_key(move |s: &mut AppState, ev: &rune::KeyEvent, tx: &mut Tx| {
        let delta = match ev.key {
            rune::Key::Down | rune::Key::Right => 1,
            rune::Key::Up | rune::Key::Left => -1,
            _ => return false,
        };
        let target = adjacent_on_enter(choice, delta);
        s.update_settings(move |st| st.default_on_enter = target);
        tx.focus(format!("playback-onenter-{}", on_enter_slug(target)), true);
        true
    })
}

pub(super) fn tab_playback(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let st = &s.snap().settings;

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
        .on_change(|s: &mut AppState, v, _done| {
            let ms = (v.round() as u32).min(SCENE_TRANSITION_MAX_MS);
            s.transition_ms_drag = Some(ms);
            s.update_settings(move |st| st.scene_transition_ms = ms);
        })
        .build(k)
        .key("settings-transition-slider");

    let pause_on = st.pause_crossfade;
    let pause_switch = Switch::new(pause_on)
        .label("Crossfade Play / Pause")
        .hide_label()
        .on_toggle(move |s: &mut AppState| {
            let next = !pause_on;
            s.update_settings(move |st| st.pause_crossfade = next);
        })
        .build(k)
        .key("settings-pause-crossfade");

    let track_on = st.track_crossfade;
    let track_switch = Switch::new(track_on)
        .label("Crossfade track changes")
        .hide_label()
        .on_toggle(move |s: &mut AppState| {
            let next = !track_on;
            s.update_settings(move |st| st.track_crossfade = next);
        })
        .build(k)
        .key("settings-track-crossfade");

    let transition_card = card(p)
        .key("playback-transition-card")
        .child(section_title(
            k,
            p,
            "Transitions & crossfades",
            "All crossfades share the duration below. Scene switches use Cut or Crossfade; Play/Pause and track changes have their own switches.",
        ))
        .child(
            row()
                .w_full()
                .gap(Space::MD)
                .center_y()
                .child(transition_seg),
        )
        .child(
            text("Cut replaces the current audio immediately. Crossfade fades the old track out, then fades the new track in; an empty or paused target scene fades out to silence.")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(Space::XS)
                .child(
                    text("Transition duration (ms)")
                        .font(k.ty.small_medium)
                        .color(p.muted),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(Space::MD)
                        .center_y()
                        .child(transition_slider)
                        .child(
                            text(format!("{ms} ms"))
                                .key("settings-transition-value")
                                .font(k.ty.ui_medium)
                                .color(p.text),
                        )
                        .child(el().grow(1.0))
                        .child(
                            text("0 ms \u{2014} 2000 ms (0 disables fades)")
                                .font(k.ty.small)
                                .color(p.faint),
                        ),
                ),
        )
        .child(divider(p))
        .child(toggle_row(
            k,
            p,
            "Play / Pause",
            "On pause, fade out; on resume, fade back in over the transition duration.",
            pause_switch,
        ))
        .child(toggle_row(
            k,
            p,
            "Track changes",
            "Next and Previous fade out the current track, then fade the next track in. A natural track end fades in the next track.",
            track_switch,
        ));

    col()
        .key("settings-playback")
        .w_full()
        .gap(Space::XL)
        .child(text("Playback").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("playback-default-card")
                .child(section_title(
                    k,
                    p,
                    "When a scene becomes active",
                    "Default behaviour for a playlist when OBS switches to its scene. Each playlist can override it in the Scene Playlist panel.",
                ))
                .child(on_enter_row(
                    k,
                    p,
                    OnEnter::Fresh,
                    "Start the next track (next in order, or the next pick from the shuffle bag) from the beginning. This is the default.",
                    st.default_on_enter == OnEnter::Fresh,
                ))
                .child(on_enter_row(
                    k,
                    p,
                    OnEnter::Resume,
                    "Reopen the track that was playing and continue from the saved position. Falls back to Fresh if there is no saved position.",
                    st.default_on_enter == OnEnter::Resume,
                ))
                .child(on_enter_row(
                    k,
                    p,
                    OnEnter::Restart,
                    "Reset the playlist and start from the top (ordered) or with a fresh shuffle bag.",
                    st.default_on_enter == OnEnter::Restart,
                )),
        )
        .child(transition_card)
        .child(note_card(
            k,
            p,
            "Shuffle, Ordered and Pause",
            "Shuffle draws from a per-playlist bag: every item plays once per cycle, and when the bag refills the track that just played is kept out of the first slot so it never repeats across the cycle boundary (unless it is the only item). Ordered follows the list order and wraps from the last track to the first. Switching mode keeps the current track playing. A paused playlist stays paused \u{2014} and silent \u{2014} every time its scene returns, until you unpause it.",
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_enter_arrow_navigation_wraps() {
        assert_eq!(adjacent_on_enter(OnEnter::Fresh, 1), OnEnter::Resume);
        assert_eq!(adjacent_on_enter(OnEnter::Resume, 1), OnEnter::Restart);
        assert_eq!(adjacent_on_enter(OnEnter::Restart, 1), OnEnter::Fresh);
        assert_eq!(adjacent_on_enter(OnEnter::Fresh, -1), OnEnter::Restart);
        assert_eq!(adjacent_on_enter(OnEnter::Resume, -1), OnEnter::Fresh);
        assert_eq!(on_enter_slug(OnEnter::Fresh), "fresh");
        assert_eq!(on_enter_slug(OnEnter::Resume), "resume");
        assert_eq!(on_enter_slug(OnEnter::Restart), "restart");
    }
}
