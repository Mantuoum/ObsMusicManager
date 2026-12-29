//! Scenes panel: live OBS scene list with the playlist of each scene, active-scene highlight,
//! click to select for editing (playlist editing happens in the Scene Playlist panel).

use std::cell::RefCell;

use rune::{col, el, icon, row, text, Align, Cursor, El, ScrollSpec, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};

use super::theme::{Heights, Pal, Radius, Space};
use super::widgets::{self, *};
use super::{
    mark_pane, panel_header, playlist_for_scene, scene_is_excluded, sync_drafts,
    visible_scene_names, AppState, PanelId, Screen, SettingsTab,
};
use rune_kit::ScrollBar as _;

/// Selects a scene for playlist editing and marks the Scenes pane selected. Changing the
/// selected scene clears any Scene Playlist item selection so it cannot leak into another
/// scene's playlist (even when both playlists share a track). Excluded scenes are never
/// selectable from the Scenes panel.
fn select_scene(s: &mut AppState, name: &str) {
    if scene_is_excluded(s.settings(), name) {
        return;
    }
    if s.selected_scene.as_deref() != Some(name) {
        s.selected_playlist_item = None;
    }
    s.selected_scene = Some(name.to_string());
    s.selected_pane = PanelId::Scenes;
}

/// Centered empty-state card shared by the OBS-offline/no-scenes and all-scenes-excluded
/// states (keeps the `scenes-empty` / `scenes-open-settings` keys stable).
fn scenes_empty_state(title: &str, body: String, k: &Kit, p: &Pal) -> El {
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
        )
}

pub fn panel(s: &AppState, k: &Kit, p: &Pal, _layer: &RefCell<Vec<El>>) -> El {
    let snap = s.snap();
    let obs = &snap.obs;
    let settings = s.settings();
    let visible = visible_scene_names(settings, &obs.scenes);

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
            Some(format!("{}", visible.len())),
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
                        .width(None)
                        .on_edit(|s: &mut AppState| &mut s.scene_search)
                        .build(k)
                        .key("scene-search"),
                ),
            ),
    );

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
        root = root.child(scenes_empty_state(title, body.to_string(), k, p));
        return mark_pane(root, PanelId::Scenes);
    }

    // OBS reported scenes, but every one of them is excluded from the main interface.
    if visible.is_empty() {
        root = root.child(scenes_empty_state(
            "All scenes are excluded",
            "Every scene OBS reported is excluded: excluded scenes are hidden here, skipped during playback and their source is removed from OBS. Manage exclusions in Settings \u{2192} OBS to bring scenes back.".to_string(),
            k,
            p,
        ));
        return mark_pane(root, PanelId::Scenes);
    }

    let q = s.scene_search.text.trim().to_lowercase();
    let matching: Vec<&String> = visible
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
        let live = obs.connected && obs.current_scene.as_deref() == Some(scene_name.as_str());
        let selected = s.selected_scene.as_deref() == Some(scene_name.as_str());

        let select_scene_press = {
            let name = scene_name.clone();
            move |s: &mut AppState| select_scene(s, &name)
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
                    widgets::plural(pl.items.len(), "track")
                };
                // The playlist is named after its scene, so don't repeat the scene name; the
                // card already shows the scene name above.
                let detail = if pl.items.is_empty() {
                    "No tracks yet \u{2014} drag tracks from the Library or use \u{201c}Add selected\u{201d} in Scene Playlist.".to_string()
                } else {
                    format!("{count_text} in this scene's playlist")
                };
                let help = if pl.name == scene_name {
                    detail
                } else {
                    format!("Playlist: {}\n{}", pl.name, detail)
                };
                (
                    text(format!("\u{266a} {count_text}"))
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
            .focusable(true)
            .role("button")
            .label(format!(
                "Scene {}{}",
                scene_name,
                if live { " (live)" } else { "" }
            ))
            .a11y_selected(selected)
            .help(format!("Scene: {scene_name}\n{playlist_help}"))
            .on_press(select_scene_press)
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
        let card = widgets::key_activate(card, {
            let name = scene_name.clone();
            move |s: &mut AppState, _tx: &mut Tx| select_scene(s, &name)
        });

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
    // Excluded scenes and their saved playlists live only in Settings → OBS.
    let missing: Vec<String> = snap
        .playlists
        .iter()
        .filter_map(|pl| pl.scene.as_ref())
        .filter(|sc| {
            !obs.scenes.iter().any(|x| x == *sc) && !scene_is_excluded(settings, sc.as_str())
        })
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
