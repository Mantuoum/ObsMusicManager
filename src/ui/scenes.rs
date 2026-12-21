//! Scenes panel: live OBS scene list with the playlist bound to each scene, active-scene
//! highlight, click to select for editing, and per-scene assign / create / unassign actions.

use std::cell::RefCell;

use rune::{col, el, icon, row, text, Align, Cursor, El, ScrollSpec};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuItem, TextInput};

use super::theme::Pal;
use super::widgets::{self, *};
use super::{
    panel_header, playlist_for_scene, sync_drafts, toggle_menu, AppState, PanelId, Screen,
    SettingsTab,
};
use crate::api::Command;
use rune_kit::ScrollBar as _;

pub fn panel(s: &AppState, k: &Kit, p: &Pal, layer: &RefCell<Vec<El>>) -> El {
    let snap = s.snap();
    let obs = &snap.obs;

    let mut root = col()
        .key("panel-scenes")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.panel)
        .child(panel_header(
            s,
            PanelId::Scenes,
            "Scenes",
            Some(format!("{}", obs.scenes.len())),
            k,
            p,
        ));

    // Search
    root = root.child(
        row()
            .key("scenes-search-row")
            .w_full()
            .px(8.0)
            .pt(8.0)
            .gap(6.0)
            .center_y()
            .child(
                el().key("scene-search-wrap").grow(1.0).min_w(0.0).child(
                    TextInput::new(&s.scene_search)
                        .placeholder("Search scenes\u{2026}")
                        .label("Search scenes")
                        .leading_icon(&widgets::SEARCH)
                        .clear_button()
                        .width(None)
                        .on_edit(|s: &mut AppState| &mut s.scene_search)
                        .build(k)
                        .key("scene-search"),
                ),
            ),
    );

    // Connection indicator
    let conn_text = if obs.connected {
        if obs.version.is_empty() {
            "OBS connected".to_string()
        } else {
            format!("OBS connected \u{00b7} {}", obs.version)
        }
    } else {
        "OBS offline".to_string()
    };
    let mut conn = row()
        .key("scenes-status")
        .w_full()
        .px(10.0)
        .pt(8.0)
        .pb(4.0)
        .gap(6.0)
        .center_y()
        .child(dot(if obs.connected { p.accent } else { p.red }, 8.0))
        .child(
            text(conn_text)
                .key("scenes-connection")
                .font(k.ty.small_medium)
                .color(if obs.connected { p.text } else { p.red_text() })
                .nowrap(),
        );
    if let Some(err) = &obs.error {
        conn = conn.child(
            text(err.clone())
                .key("scenes-error")
                .font(k.ty.small)
                .color(p.red_text())
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(err.clone()),
        );
    } else {
        conn = conn.child(el().grow(1.0));
    }
    root = root.child(conn);

    // Empty state: OBS offline (or no scenes)
    if obs.scenes.is_empty() {
        let title = if obs.connected {
            "OBS reported no scenes"
        } else {
            "OBS is offline"
        };
        let body = if obs.connected {
            "Create scenes in OBS; they appear here automatically with the playlist bound to each one."
        } else {
            "Start OBS and enable its WebSocket server (Tools \u{2192} WebSocket Server Settings, port 4455), then connect in Settings \u{2192} OBS."
        };
        root = root.child(
            col()
                .key("scenes-empty")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(8.0)
                .px(22.0)
                .child(icon(&widgets::MUSIC, 26.0).color(p.faint))
                .child(text(title).font(k.ty.ui_medium).color(p.text))
                .child(
                    text(body)
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap()
                        .align(Align::Center),
                )
                .child(
                    Button::new("Open OBS settings")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .icon(&widgets::GEAR)
                        .on_press(|s: &mut AppState| {
                            s.screen = Screen::Settings;
                            s.settings_tab = SettingsTab::Obs;
                            sync_drafts(s);
                        })
                        .build(k)
                        .key("scenes-open-settings"),
                ),
        );
        return root;
    }

    let q = s.scene_search.text.trim().to_lowercase();
    let matching: Vec<&String> = obs
        .scenes
        .iter()
        .filter(|sc| q.is_empty() || sc.to_lowercase().contains(&q))
        .collect();

    let mut rows = col().key("scene-rows").w_full().min_w(0.0).gap(4.0);

    if matching.is_empty() {
        rows = rows.child(
            row()
                .key("scenes-no-match")
                .w_full()
                .h(48.0)
                .center()
                .child(
                    text(format!(
                        "No scenes match \u{201c}{}\u{201d}",
                        s.scene_search.text.trim()
                    ))
                    .font(k.ty.small)
                    .color(p.muted),
                ),
        );
    }

    for (i, scene) in matching.iter().enumerate() {
        let scene_name: String = (*scene).clone();
        let bound = playlist_for_scene(snap, Some(&scene_name));
        let live = obs.current_scene.as_deref() == Some(scene_name.as_str());
        let selected = s.selected_scene.as_deref() == Some(scene_name.as_str());

        let select_scene = {
            let name = scene_name.clone();
            move |s: &mut AppState| {
                s.selected_scene = Some(name.clone());
            }
        };

        let mut title_row = row()
            .key("scene-title-row")
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(
                text(scene_name.clone())
                    .key("scene-name")
                    .font(k.ty.ui_medium)
                    .color(p.text)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0)
                    .help(scene_name.clone()),
            );
        if live {
            title_row = title_row.child(live_pill(k, p));
        }

        let playlist_line = match bound {
            Some(pl) => text(format!("\u{266a} {}", pl.name))
                .key("scene-playlist")
                .font(k.ty.small)
                .color(p.accent_text())
                .truncate()
                .help(format!("Bound playlist: {}", pl.name)),
            None => text("No music")
                .key("scene-playlist")
                .font(k.ty.small)
                .color(p.faint)
                .nowrap(),
        };

        let card = row()
            .key(format!("scene-card-{i}"))
            .grow(1.0)
            .min_w(0.0)
            .min_h(42.0)
            .px(8.0)
            .py(5.0)
            .gap(8.0)
            .center_y()
            .radius(7.0)
            .fill(if live {
                p.accent.alpha(if p.light { 0.12 } else { 0.14 })
            } else {
                p.card
            })
            .border(
                if selected { 1.5 } else { 1.0 },
                if selected {
                    p.accent
                } else if live {
                    p.accent.alpha(0.5)
                } else {
                    p.border_soft
                },
            )
            .hover(p.hover())
            .press(p.press())
            .cursor(Cursor::Pointer)
            .role("button")
            .label(format!(
                "Scene {}{}",
                scene_name,
                if live { " (live)" } else { "" }
            ))
            .a11y_selected(selected)
            .on_press(select_scene)
            .child(dot(if live { p.accent } else { p.faint }, 8.0))
            .child(
                col()
                    .key("scene-text")
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(title_row)
                    .child(playlist_line),
            );

        // Per-scene actions menu
        let menu_key = format!("scene-menu-{i}");
        let open = s.is_menu_open(&menu_key);
        let toggle_key = menu_key.clone();
        let trigger = icon_btn(&widgets::DOTS, "Scene actions")
            .expanded(open)
            .on_press(move |s: &mut AppState| toggle_menu(s, &toggle_key))
            .build(k);
        let close_key = menu_key.clone();
        let mut menu =
            Menu::new(menu_key)
                .trigger(trigger)
                .open(open)
                .on_close(move |s: &mut AppState| {
                    if s.open_menu.as_deref() == Some(close_key.as_str()) {
                        s.open_menu = None;
                    }
                });
        if snap.playlists.is_empty() {
            menu = menu.item(MenuItem::new("No playlists yet").disabled(true));
        } else {
            for pl in &snap.playlists {
                let pid = pl.id;
                let target = scene_name.clone();
                let is_bound = pl.scene.as_deref() == Some(scene_name.as_str());
                let label = if is_bound {
                    format!("Assigned: {}", pl.name)
                } else {
                    format!("Assign \u{201c}{}\u{201d}", pl.name)
                };
                menu = menu.item(MenuItem::new(label).checked(is_bound).on_select(
                    move |s: &mut AppState| {
                        s.open_menu = None;
                        s.send(Command::SetPlaylistScene {
                            id: pid,
                            scene: Some(target.clone()),
                        });
                    },
                ));
            }
        }
        menu = menu.separator();
        {
            let target = scene_name.clone();
            menu = menu.item(MenuItem::new("New playlist for this scene").on_select(
                move |s: &mut AppState| {
                    s.open_menu = None;
                    s.selected_scene = Some(target.clone());
                    s.send(Command::CreatePlaylist {
                        name: target.clone(),
                        scene: Some(target.clone()),
                    });
                },
            ));
        }
        if let Some(bound_pl) = bound {
            let pid = bound_pl.id;
            menu = menu.item(
                MenuItem::new("Unassign playlist")
                    .danger(true)
                    .disabled(bound_pl.scene.is_none())
                    .on_select(move |s: &mut AppState| {
                        s.open_menu = None;
                        s.send(Command::SetPlaylistScene {
                            id: pid,
                            scene: None,
                        });
                    }),
            );
        }
        let menu_el = menu.build(k, &mut layer.borrow_mut());

        rows = rows.child(
            row()
                .key(format!("scene-row-{i}"))
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .center_y()
                .child(card)
                .child(menu_el),
        );
    }

    root = root.child(
        col()
            .key("scenes-list")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(8.0)
            .py(6.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
            .scroll_bar(k),
    );

    // Bindings whose scene no longer exists in OBS are kept by the core; surface them.
    let missing: Vec<String> = snap
        .playlists
        .iter()
        .filter_map(|pl| pl.scene.as_ref())
        .filter(|sc| !obs.scenes.iter().any(|x| x == *sc))
        .cloned()
        .collect();
    if !missing.is_empty() {
        root = root.child(
            col()
                .key("scenes-missing")
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(2.0)
                .fill(p.panel_deep)
                .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
                .child(
                    text("Playlists bound to missing scenes")
                        .font(k.ty.small_medium)
                        .color(p.amber_text()),
                )
                .child(
                    text(missing.join(", "))
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap(),
                ),
        );
    }
    root
}
