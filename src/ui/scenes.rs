//! Scenes panel: live OBS scene list with the playlist of each scene, active-scene highlight,
//! click to select for editing (playlist editing happens in the Scene Playlist panel).

use std::cell::RefCell;

use rune::{col, el, icon, row, text, Align, Cursor, El, ScrollSpec};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};

use super::theme::{Heights, Pal, Radius, Space};
use super::widgets::{self, *};
use super::{
    mark_pane, panel_header, playlist_for_scene, sync_drafts, AppState, PanelId, Screen,
    SettingsTab,
};
use rune_kit::ScrollBar as _;

pub fn panel(s: &AppState, k: &Kit, p: &Pal, _layer: &RefCell<Vec<El>>) -> El {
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
            .px(Space::MD)
            .pt(Space::MD)
            .gap(Space::SM)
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
        .px(Space::LG)
        .pt(Space::MD)
        .pb(Space::XS)
        .gap(Space::SM)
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
            "Create scenes in OBS; they appear here automatically with their own playlist."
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
                .gap(Space::MD)
                .px(Space::XXL)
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
        return mark_pane(root, PanelId::Scenes);
    }

    let q = s.scene_search.text.trim().to_lowercase();
    let matching: Vec<&String> = obs
        .scenes
        .iter()
        .filter(|sc| q.is_empty() || sc.to_lowercase().contains(&q))
        .collect();

    let mut rows = col().key("scene-rows").w_full().min_w(0.0).gap(Space::XS);

    if matching.is_empty() {
        rows = rows.child(
            row()
                .key("scenes-no-match")
                .w_full()
                .py(Space::XXL)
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
                s.selected_pane = PanelId::Scenes;
            }
        };

        let mut title_row = row()
            .key("scene-title-row")
            .w_full()
            .min_w(0.0)
            .gap(Space::SM)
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

        let (playlist_line, playlist_help) = match bound {
            Some(pl) => {
                let count_text = if pl.items.is_empty() {
                    "Empty".to_string()
                } else {
                    format!(
                        "{} track{}",
                        pl.items.len(),
                        if pl.items.len() == 1 { "" } else { "s" }
                    )
                };
                let line = format!("\u{266a} {} \u{00b7} {}", pl.name, count_text);
                let help = format!(
                    "Playlist: {}\n{}",
                    pl.name,
                    if pl.items.is_empty() {
                        "No tracks yet \u{2014} drag tracks from the Library or use \u{201c}Add selected\u{201d} in Scene Playlist.".to_string()
                    } else {
                        format!("{count_text} in this playlist")
                    }
                );
                (
                    text(line)
                        .key("scene-playlist")
                        .font(k.ty.small)
                        .color(p.accent_text())
                        .truncate()
                        .help(help.clone()),
                    help,
                )
            }
            None => {
                let help = "Each scene gets one playlist automatically once OBS reports the scene."
                    .to_string();
                (
                    text("Playlist pending\u{2026}")
                        .key("scene-playlist")
                        .font(k.ty.small)
                        .color(p.faint)
                        .truncate()
                        .help(help.clone()),
                    help,
                )
            }
        };

        let card = row()
            .key(format!("scene-card-{i}"))
            .grow(1.0)
            .min_w(0.0)
            .min_h(Heights::ROW + Space::MD)
            .px(Space::MD)
            .py(Space::SM)
            .gap(Space::MD)
            .center_y()
            .radius(Radius::LG)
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
            .help(format!("Scene: {scene_name}\n{playlist_help}"))
            .on_press(select_scene)
            .child(dot(if live { p.accent } else { p.faint }, 8.0))
            .child(
                col()
                    .key("scene-text")
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(Space::XXS)
                    .child(title_row)
                    .child(playlist_line),
            );

        rows = rows.child(
            row()
                .key(format!("scene-row-{i}"))
                .w_full()
                .min_w(0.0)
                .child(card),
        );
    }

    root = root.child(
        col()
            .key("scenes-list")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(Space::MD)
            .py(Space::SM)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
            .scroll_bar(k),
    );

    // Playlists for scenes no longer reported by OBS are kept by the core; surface them.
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
                .px(Space::LG)
                .py(Space::SM)
                .gap(Space::XXS)
                .fill(p.panel_deep)
                .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
                .child(
                    text("Saved playlists for scenes not in OBS")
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
    mark_pane(root, PanelId::Scenes)
}
