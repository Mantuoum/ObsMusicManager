//! Window chrome: custom title bar (menus, app title, caption buttons), the confirmation
//! dialog and the floating toast overlay.

use rune::{el, icon, row, text, Color, Cursor, Cx, El, Tx};
use rune_kit::shell::WindowTitlebar;
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, Menu, MenuItem};

use super::theme::{Heights, Pal, Radius, Space, Widths};
use super::widgets::{self, BACK, CHECK, CLOSE, ERROR, MAXIMIZE, MINIMIZE, MUSIC, WARNING};
use super::{
    close_overlays, dismiss_toast, reset_docks, shortcut_display, sync_drafts, toast_info,
    toggle_menu, toggle_pane_maximize, AppState, Confirm, Screen, SettingsTab, ToastKind,
    TOP_BAR_H,
};
use crate::api::{obs_source_name, Command, ShortcutAction, Snapshot};

/// Custom in-app title bar: File/Docks menus and app title on the main screen, a Back button
/// and screen title elsewhere, plus either the native trailing inset or our caption buttons.
pub(super) fn top_bar(
    s: &AppState,
    k: &Kit,
    p: &Pal,
    cx: &mut Cx<AppState>,
    layer: &mut Vec<El>,
) -> El {
    let insets = cx.chrome_insets();
    let mut bar = WindowTitlebar::from_insets(insets)
        .key("titlebar")
        .height(TOP_BAR_H)
        .fill(p.panel_deep)
        .leading_padding(Space::LG)
        .trailing_padding(Space::SM)
        .gap(Space::XS);

    if s.screen == Screen::Main {
        let sc_settings = shortcut_display(s, ShortcutAction::Settings);
        let sc_help = shortcut_display(s, ShortcutAction::Help);
        let sc_shortcuts = shortcut_display(s, ShortcutAction::Shortcuts);
        let sc_quit = shortcut_display(s, ShortcutAction::Quit);
        let sc_fullscreen = shortcut_display(s, ShortcutAction::Fullscreen);
        let mut settings_item = MenuItem::new("Settings").on_select(|s: &mut AppState| {
            s.open_menu = None;
            s.recording_shortcut = None;
            s.shortcut_error = None;
            s.screen = Screen::Settings;
            s.settings_tab = SettingsTab::Obs;
            sync_drafts(s);
        });
        if !sc_settings.is_empty() {
            settings_item = settings_item.shortcut(sc_settings);
        }
        let mut help_item = MenuItem::new("Help").on_select(|s: &mut AppState| {
            s.open_menu = None;
            s.screen = Screen::Help;
        });
        if !sc_help.is_empty() {
            help_item = help_item.shortcut(sc_help);
        }
        let mut shortcuts_item =
            MenuItem::new("Keyboard shortcuts").on_select(|s: &mut AppState| {
                s.open_menu = None;
                s.recording_shortcut = None;
                s.screen = Screen::Shortcuts;
            });
        if !sc_shortcuts.is_empty() {
            shortcuts_item = shortcuts_item.shortcut(sc_shortcuts);
        }
        let mut exit_item = MenuItem::new("Exit").on_select_tx(|s: &mut AppState, tx: &mut Tx| {
            s.open_menu = None;
            s.flush_and_shutdown();
            tx.quit();
        });
        if !sc_quit.is_empty() {
            exit_item = exit_item.shortcut(sc_quit);
        }
        let file = top_menu(
            "menu-file",
            "File",
            s,
            k,
            vec![settings_item, help_item, shortcuts_item, exit_item],
            layer,
        );
        let mut fullscreen_item =
            MenuItem::new("Fullscreen selected pane").on_select(|s: &mut AppState| {
                s.open_menu = None;
                let id = s.selected_pane;
                toggle_pane_maximize(s, id);
            });
        if !sc_fullscreen.is_empty() {
            fullscreen_item = fullscreen_item.shortcut(sc_fullscreen);
        }
        let docks = top_menu(
            "menu-docks",
            "Docks",
            s,
            k,
            vec![
                MenuItem::new("Reset docks").on_select(|s: &mut AppState| {
                    s.open_menu = None;
                    reset_docks(s);
                }),
                fullscreen_item,
            ],
            layer,
        );
        bar = bar.leading(
            row()
                .key("menus")
                .gap(Space::XXS)
                .center_y()
                .child(file)
                .child(docks),
        );
        bar = bar.center(
            row()
                .key("app-title")
                .center_y()
                .gap(Space::SM)
                .child(icon(&MUSIC, 14.0).color(p.accent))
                .child(
                    text("Obs Music Manager")
                        .font(k.ty.ui_medium)
                        .color(p.text)
                        .nowrap(),
                ),
        );
        // On Windows with `App::titlebar` Rune draws the caption buttons over the trailing inset.
        // Headless runs and native-frame platforms get our own three buttons instead.
        if insets.trailing <= 0.0 {
            bar = bar.trailing(window_buttons(p));
        }
    } else {
        let title = match s.screen {
            Screen::Settings => "Settings",
            Screen::Help => "Help & Guide",
            Screen::Shortcuts => "Keyboard shortcuts",
            Screen::Main => "Obs Music Manager",
        };
        bar = bar.leading(
            Button::new("Back")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .icon(&BACK)
                .on_press(|s: &mut AppState| {
                    s.screen = Screen::Main;
                    close_overlays(s);
                    s.recording_shortcut = None;
                    s.shortcut_error = None;
                })
                .build(k)
                .key("back"),
        );
        bar = bar.title(title);
        if insets.trailing <= 0.0 {
            bar = bar.trailing(window_buttons(p));
        }
    }
    bar.build(k)
}

fn top_menu(
    key: &'static str,
    label: &str,
    s: &AppState,
    k: &Kit,
    items: Vec<MenuItem>,
    layer: &mut Vec<El>,
) -> El {
    let open = s.is_menu_open(key);
    let trigger = Button::new(label)
        .variant(if open {
            ButtonVariant::Ghost
        } else {
            ButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .expanded(open)
        .on_press(move |s: &mut AppState| toggle_menu(s, key))
        .build(k);
    let mut menu = Menu::new(key)
        .trigger(trigger)
        .open(open)
        .on_close(move |s: &mut AppState| {
            if s.open_menu.as_deref() == Some(key) {
                s.open_menu = None;
            }
        });
    for item in items {
        menu = menu.item(item);
    }
    menu.build(k, layer)
}

fn window_buttons(p: &Pal) -> El {
    row().key("window-buttons").center_y().children([
        caption_button(&MINIMIZE, "win-min", "Minimize", p, |_, tx| tx.minimize()),
        caption_button(&MAXIMIZE, "win-max", "Maximize or restore", p, |_, tx| {
            tx.toggle_maximized()
        }),
        caption_button(&CLOSE, "win-close", "Close", p, |_, tx| tx.close_window()),
    ])
}

fn caption_button(
    glyph: &'static rune::Icon,
    key: &'static str,
    label: &'static str,
    p: &Pal,
    action: fn(&mut AppState, &mut Tx),
) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(Widths::CAPTION_BUTTON, Heights::BUTTON_MD)
        .center()
        .radius(Radius::SM)
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| action(s, tx))
        .child(icon(glyph, 14.0).color(p.muted));
    widgets::key_activate(button, move |s: &mut AppState, tx: &mut Tx| action(s, tx))
}

/// Floating toast below the titlebar at the top-right: responsive width (max 560 px), always
/// on-screen inside margins at the 960 px minimum window width, wrapping long messages.
pub(super) fn toast_overlay(s: &AppState, k: &Kit, p: &Pal, cx: &Cx<AppState>) -> Option<El> {
    let t = s.toast.as_ref()?;
    let (ww, _) = cx.window_size();
    let max_w = Widths::TOAST_MAX;
    let w = (ww - Space::XXL * 2.0).min(max_w).max(240.0);
    let x = (ww - w - Space::XL).max(Space::LG);
    let y = TOP_BAR_H + Heights::DIVIDER + Space::MD;
    let (glyph, tone, border_w, fill): (&'static rune::Icon, Color, f32, Color) = match t.kind {
        ToastKind::Success => (&CHECK, p.accent, 1.0, p.card),
        ToastKind::Info => (&MUSIC, p.purple, 1.0, p.card),
        ToastKind::Warning => (&WARNING, p.amber, 1.0, p.card.mix(p.amber, 0.08)),
        ToastKind::Error => (&ERROR, p.red, 1.5, p.card.mix(p.red, 0.16)),
    };
    let close_button = el()
        .key("toast-close")
        .role("button")
        .label("Dismiss notification")
        .focusable(true)
        .size(Heights::BUTTON_SM, Heights::BUTTON_SM)
        .center()
        .radius(Radius::SM)
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState, tx: &mut Tx| dismiss_toast(s, tx))
        .child(icon(&CLOSE, 12.0).color(p.muted));
    let close_button = widgets::key_activate(close_button, |s: &mut AppState, tx: &mut Tx| {
        dismiss_toast(s, tx);
    });
    Some(
        row()
            .key("toast")
            .role("status")
            .label(t.message.clone())
            .absolute(x, y)
            .w(w)
            .px(Space::LG)
            .py(Space::MD)
            .radius(Radius::LG)
            .fill(fill)
            .border(border_w, tone)
            .items_start()
            .gap(Space::MD)
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut AppState, tx: &mut Tx| dismiss_toast(s, tx))
            .child(icon(glyph, 16.0).color(tone).shrink_by(0.0))
            .child(
                text(t.message.clone())
                    .key("toast-message")
                    .font(k.ty.ui)
                    .color(p.text)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(close_button),
    )
}

/// Pending destructive-action confirmation (remove tracks / delete group / delete theme) as a
/// kit `Dialog`.
pub(super) fn confirm_dialog(
    snap: &Snapshot,
    confirm: Confirm,
    k: &Kit,
    _p: &Pal,
    layer: &mut Vec<El>,
) {
    let tracked = match &confirm {
        Confirm::RemoveTracks(ids) => {
            let names: Vec<String> = ids
                .iter()
                .map(|id| {
                    snap.library
                        .track(*id)
                        .map(|t| t.title.clone())
                        .unwrap_or_else(|| format!("#{id}"))
                })
                .collect();
            let list = if names.len() <= 3 {
                names.join(", ")
            } else {
                format!("{}, {} and {} more", names[0], names[1], names.len() - 2)
            };
            (
                "confirm-remove-tracks",
                "Remove from library?".to_string(),
                format!(
                    "Remove {list} from the library? The tracks are also removed from every playlist. Files on disk are not touched."
                ),
                "Remove",
                "confirm-remove-tracks-ok",
            )
        }
        Confirm::DeleteGroup(gid) => {
            let name = snap
                .library
                .group(*gid)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| format!("#{gid}"));
            (
                "confirm-delete-group",
                "Delete group?".to_string(),
                format!(
                    "Delete the group \"{name}\"? Its tracks stay in the library as ungrouped."
                ),
                "Delete group",
                "confirm-delete-group-ok",
            )
        }
        Confirm::DeleteTheme { id, name } => (
            "confirm-delete-theme",
            "Delete theme?".to_string(),
            format!(
                "Delete the custom theme \"{name}\"? Its file config/themes/{id}.json will be removed from disk."
            ),
            "Delete theme",
            "confirm-delete-theme-ok",
        ),
        Confirm::UninstallPlugin => (
            "confirm-uninstall-plugin",
            "Uninstall the OBS plugin?".to_string(),
            "Remove the Obs Music Manager plugin files from OBS? Direct audio to OBS stops until you reinstall the plugin or switch Settings \u{2192} OBS \u{2192} Audio route to VB-Cable. OBS scenes and other plugins are not touched.".to_string(),
            "Uninstall plugin",
            "confirm-uninstall-plugin-ok",
        ),
        Confirm::RemoveObsSource { route, base } => {
            let name = obs_source_name(base, *route);
            let auto_note = if snap.settings.auto_manage_obs_source {
                " Automatic source management is on: after this removal, automatic placement stays paused until you click Set up OBS source, switch the audio route, or toggle automatic management."
            } else {
                ""
            };
            (
                "confirm-remove-obs-source",
                "Remove OBS source?".to_string(),
                format!(
                    "Remove the OBS source \"{name}\" from every scene? This removes its top-level scene items only (items inside OBS groups are left in place). Other sources and inputs are left alone, and nothing is deleted from disk.{auto_note}"
                ),
                "Remove from all scenes",
                "confirm-remove-obs-source-ok",
            )
        }
    };
    let (key, title, desc, ok_label, ok_key) = tracked;
    let action = confirm.clone();
    let buttons = row()
        .w_full()
        .padding(Space::LG)
        .gap(Space::MD)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| s.confirm = None)
                .build(k),
        )
        .child(
            Button::new(ok_label)
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    match &action {
                        Confirm::RemoveTracks(ids) => {
                            for id in ids {
                                s.send(Command::RemoveTrack(*id));
                            }
                        }
                        Confirm::DeleteGroup(gid) => s.send(Command::DeleteGroup(*gid)),
                        Confirm::DeleteTheme { id, .. } => {
                            s.send(Command::DeleteCustomTheme { id: id.clone() })
                        }
                        Confirm::UninstallPlugin => {
                            s.send(Command::UninstallPlugin);
                            toast_info(s, tx, "Uninstalling the OBS plugin\u{2026}");
                        }
                        Confirm::RemoveObsSource { route, .. } => {
                            s.send(Command::RemoveObsSource { route: *route });
                            toast_info(s, tx, "Removing the OBS source\u{2026}");
                        }
                    }
                    s.confirm = None;
                })
                .build(k)
                .key(ok_key),
        );
    Dialog::new(key, title)
        .description(desc)
        .width(Widths::DIALOG_SM)
        .fit()
        .open(true)
        .on_close(|s: &mut AppState| s.confirm = None)
        .close_label("Cancel")
        .footer(buttons)
        .build(k, layer);
}
