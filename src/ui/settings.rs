//! Settings screen with six tabs: OBS, Audio, Playback, YouTube, Appearance, About.
//! Toggles, pickers and sliders apply immediately; text fields apply on Enter or Save.
//!
//! The view shell and tab routing live here; each tab is its own module under
//! `ui/settings/` (`obs`, `audio`, `playback`, `youtube`, `appearance`, `about`) and shares
//! compact layout helpers from `settings/common.rs`. Long explanations live in Help (F1).

mod about;
mod appearance;
mod audio;
mod common;
mod obs;
mod playback;
mod source_management;
mod youtube;

use rune::{col, el, icon, row, text, Color, Cursor, El, Key, KeyEvent, ScrollSpec, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, ScrollBar as _};

use super::theme::{Heights, Pal, Radius, Space, Widths};
use super::widgets;
use super::{spawn_devices, AppState, DeviceList, Screen, SettingsTab};

/// Tab order for the navigation list and arrow-key navigation.
const TAB_ORDER: [SettingsTab; 6] = [
    SettingsTab::Obs,
    SettingsTab::Audio,
    SettingsTab::Playback,
    SettingsTab::Youtube,
    SettingsTab::Appearance,
    SettingsTab::About,
];

fn tab_slug(t: SettingsTab) -> &'static str {
    match t {
        SettingsTab::Obs => "obs",
        SettingsTab::Audio => "audio",
        SettingsTab::Playback => "playback",
        SettingsTab::Youtube => "youtube",
        SettingsTab::Appearance => "appearance",
        SettingsTab::About => "about",
    }
}

fn tab_label(t: SettingsTab) -> &'static str {
    match t {
        SettingsTab::Obs => "OBS",
        SettingsTab::Audio => "Audio",
        SettingsTab::Playback => "Playback",
        SettingsTab::Youtube => "YouTube",
        SettingsTab::Appearance => "Appearance",
        SettingsTab::About => "About",
    }
}

fn tab_icon(t: SettingsTab) -> &'static rune::Icon {
    match t {
        SettingsTab::Obs => &widgets::EXPAND,
        SettingsTab::Audio => &widgets::VOLUME,
        SettingsTab::Playback => &widgets::PLAY,
        SettingsTab::Youtube => &widgets::LINK,
        SettingsTab::Appearance => &widgets::HEADPHONES,
        SettingsTab::About => &widgets::MUSIC,
    }
}

fn tab_key(t: SettingsTab) -> String {
    format!("settings-tab-{}", tab_slug(t))
}

/// Adjacent tab in [`TAB_ORDER`], wrapping at both ends.
fn next_tab(tab: SettingsTab, delta: isize) -> SettingsTab {
    let idx = TAB_ORDER.iter().position(|t| *t == tab).unwrap_or(0);
    let len = TAB_ORDER.len() as isize;
    TAB_ORDER[((idx as isize + delta).rem_euclid(len)) as usize]
}

fn activate_tab(s: &mut AppState, tab: SettingsTab) {
    if tab != SettingsTab::Appearance {
        s.theme_editor = None;
    }
    s.settings_tab = tab;
    if tab == SettingsTab::Audio && matches!(s.devices, DeviceList::Unloaded) {
        spawn_devices(s);
    }
}

pub fn view(s: &AppState, _k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    // Settings uses its own kit with larger, more prominent buttons on every tab; the rest of
    // the app keeps the compact app kit.
    let k = &s.settings_kit;
    let mut nav = col()
        .key("settings-nav")
        .role("tablist")
        .w(Widths::SETTINGS_NAV)
        .h_full()
        .shrink_by(0.0)
        .fill(p.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border_soft)
        .px(Space::MD)
        .py(Space::LG)
        .gap(Space::XXS)
        .child(
            text("Settings")
                .font(k.ty.small_medium)
                .color(p.faint)
                .px(Space::MD)
                .pb(Space::SM),
        );
    for tab in TAB_ORDER {
        let active = s.settings_tab == tab;
        let label = tab_label(tab);
        let item = el()
            .key(tab_key(tab))
            .role("tab")
            .label(label)
            .a11y_selected(active)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .h(Heights::SETTINGS_NAV_ROW)
            .px(Space::MD)
            .gap(Space::MD)
            .center_y()
            .radius(Radius::MD)
            .fill(if active {
                p.selected_fill()
            } else {
                Color::TRANSPARENT
            })
            .hover(p.hover())
            .press(p.press())
            .on_press(move |s: &mut AppState| activate_tab(s, tab))
            .child(icon(tab_icon(tab), 14.0).color(if active { p.accent } else { p.muted }))
            .child(
                text(label)
                    .font(k.ty.ui_medium)
                    .color(if active { p.text } else { p.muted }),
            );
        // Enter/Space activates the focused tab; arrow keys move to the adjacent tab and focus it.
        let item = widgets::key_activate(item, move |s: &mut AppState, _tx: &mut Tx| {
            activate_tab(s, tab);
        });
        let item = item.chain_on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            let delta = match ev.key {
                Key::Down | Key::Right => 1,
                Key::Up | Key::Left => -1,
                _ => return false,
            };
            let target = next_tab(tab, delta);
            activate_tab(s, target);
            tx.focus(tab_key(target), true);
            true
        });
        nav = nav.child(item);
    }
    nav = nav.child(el().grow(1.0)).child(
        Button::new("Help & Guide (F1)")
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Long explanations live in the Help & Guide (F1)")
            .on_press(|s: &mut AppState| {
                s.theme_editor = None;
                s.screen = Screen::Help;
            })
            .build(k)
            .key("settings-open-help"),
    );

    let content = match s.settings_tab {
        SettingsTab::Obs => obs::tab_obs(s, k, p, layer),
        SettingsTab::Audio => audio::tab_audio(s, k, p, layer),
        SettingsTab::Playback => playback::tab_playback(s, k, p, layer),
        SettingsTab::Youtube => youtube::tab_youtube(s, k, p, layer),
        SettingsTab::Appearance => appearance::tab_appearance(s, k, p, layer),
        SettingsTab::About => about::tab_about(s, k, p, layer),
    };

    let scroll = col()
        .key("settings-scroll")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            row()
                .key("settings-center")
                .w_full()
                .justify_center()
                .child(
                    col()
                        .key("settings-content")
                        .w_full()
                        .max_w(Widths::SETTINGS_CONTENT)
                        .padding(Space::XL)
                        .gap(Space::LG)
                        .child(content),
                ),
        )
        .scroll_bar(k);

    row()
        .key("screen-settings")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .fill(p.bg)
        .child(nav)
        .child(scroll)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_order_wraps_in_both_directions() {
        assert_eq!(next_tab(SettingsTab::Obs, 1), SettingsTab::Audio);
        assert_eq!(next_tab(SettingsTab::About, 1), SettingsTab::Obs);
        assert_eq!(next_tab(SettingsTab::Obs, -1), SettingsTab::About);
        assert_eq!(next_tab(SettingsTab::Playback, -1), SettingsTab::Audio);
        for tab in TAB_ORDER {
            assert_eq!(next_tab(next_tab(tab, 1), -1), tab);
            assert!(!tab_slug(tab).is_empty());
            assert!(!tab_label(tab).is_empty());
        }
    }
}
