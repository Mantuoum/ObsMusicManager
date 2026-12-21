//! Scene Playlist panel: edits the playlist bound to the selected scene (rename, delete,
//! pause, shuffle/ordered, on-enter behaviour, item list with reorder/remove, add selection).

use std::cell::RefCell;

use rune::{col, el, icon, row, text, Color, El, ScrollSpec, Tx};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, SegmentedControl, Select, SelectAppearance, Switch,
    TextInput,
};

use super::theme::Pal;
use super::widgets::{self, *};
use super::{panel_header, playlist_for_scene, toast, toggle_select, AppState, Confirm, PanelId};
use crate::api::{Command, OnEnter, PlayState, PlaybackMode, Playlist};
use rune_kit::ScrollBar as _;

fn commit_rename(s: &mut AppState, tx: &mut Tx) {
    let Some(edit) = s.rename_playlist.take() else {
        return;
    };
    let name = edit.text.trim().to_string();
    if name.is_empty() {
        toast(s, tx, "Playlist name cannot be empty");
        return;
    }
    let Some(pl) = playlist_for_scene(s.snap(), s.selected_scene.as_deref()) else {
        return;
    };
    let id = pl.id;
    s.send(Command::RenamePlaylist { id, name });
}

/// `true` when this playlist is the one currently producing audio.
fn is_live_playlist(s: &AppState, pl: &Playlist) -> bool {
    let pb = &s.snap().playback;
    pb.playlist_id == Some(pl.id)
}

pub fn panel(s: &AppState, k: &Kit, p: &Pal, layer: &RefCell<Vec<El>>) -> El {
    let snap = s.snap();
    let scene = s.selected_scene.clone();
    let pl = playlist_for_scene(snap, scene.as_deref());

    let count = pl.map(|pl| format!("{}", pl.items.len()));
    let root = col()
        .key("panel-playlist")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.panel)
        .child(panel_header(
            s,
            PanelId::Playlist,
            "Scene Playlist",
            count,
            k,
            p,
        ));

    let Some(pl) = pl else {
        let can_create = scene.is_some();
        let scene_label = scene.clone().unwrap_or_else(|| "this scene".to_string());
        let create_btn = Button::new("Create playlist for this scene")
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .icon(&widgets::PLUS)
            .disabled(!can_create)
            .on_press({
                let scene = scene.clone();
                move |s: &mut AppState| {
                    if let Some(sc) = scene.clone() {
                        s.send(Command::CreatePlaylist {
                            name: sc.clone(),
                            scene: Some(sc),
                        });
                    }
                }
            })
            .build(k)
            .key("playlist-create");
        return root.child(
            col()
                .key("playlist-empty")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(10.0)
                .px(24.0)
                .child(icon(&widgets::MUSIC, 28.0).color(p.faint))
                .child(
                    text(format!("No playlist for {scene_label}"))
                        .font(k.ty.ui_medium)
                        .color(p.text),
                )
                .child(
                    text(match &scene {
                        Some(sc) => format!(
                            "Create a playlist and the app will start it whenever OBS switches to \u{201c}{sc}\u{201d}."
                        ),
                        None => "Select a scene in the Scenes panel (or connect OBS) to create its playlist.".to_string(),
                    })
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap()
                    .align(rune::Align::Center),
                )
                .child(create_btn),
        );
    };

    let pl_id = pl.id;
    let live = is_live_playlist(s, pl);

    // ---- Header block: name / rename ------------------------------------------------
    let mut name_row = row()
        .key("playlist-name-row")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y();
    if let Some(edit) = &s.rename_playlist {
        name_row = name_row
            .child(
                el().key("playlist-rename-wrap").grow(1.0).min_w(0.0).child(
                    TextInput::new(edit)
                        .label("Playlist name")
                        .width(None)
                        .on_edit(|s: &mut AppState| {
                            s.rename_playlist.as_mut().expect("rename edit present")
                        })
                        .on_submit(|s: &mut AppState, tx: &mut Tx| commit_rename(s, tx))
                        .build(k)
                        .key("playlist-rename-input"),
                ),
            )
            .child(
                icon_btn(&widgets::CHECK, "Save playlist name")
                    .on_press(commit_rename)
                    .build(k)
                    .key("playlist-rename-save"),
            )
            .child(
                icon_btn(&widgets::CLOSE, "Cancel rename")
                    .on_press(|s: &mut AppState| s.rename_playlist = None)
                    .build(k)
                    .key("playlist-rename-cancel"),
            );
    } else {
        let name = pl.name.clone();
        name_row = name_row.child(
            text(name.clone())
                .key("playlist-name")
                .font(k.ty.ui_medium)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(name),
        );
        if live {
            name_row = name_row.child(live_pill(k, p));
        }
        if pl.paused {
            name_row = name_row.child(paused_pill(k, p));
        }
        name_row = name_row
            .child(
                icon_btn(&widgets::PENCIL, "Rename playlist")
                    .on_press({
                        let name = pl.name.clone();
                        move |s: &mut AppState| s.rename_playlist = Some(focused_edit(name.clone()))
                    })
                    .build(k)
                    .key("playlist-rename"),
            )
            .child(
                icon_btn(&widgets::TRASH, "Delete playlist")
                    .on_press(move |s: &mut AppState| {
                        s.confirm = Some(Confirm::DeletePlaylist(pl_id));
                    })
                    .build(k)
                    .key("playlist-delete"),
            );
    }

    // ---- Scene binding row ---------------------------------------------------------
    let mut binding = row().key("playlist-binding").w_full().gap(6.0).center_y();
    match &pl.scene {
        Some(sc) => {
            binding = binding
                .child(text("OBS scene").font(k.ty.small).color(p.faint).nowrap())
                .child(
                    text(sc.clone())
                        .key("playlist-scene")
                        .font(k.ty.small_medium)
                        .color(p.accent_text())
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new("Unassign")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Unbind this playlist from its scene")
                        .on_press(move |s: &mut AppState| {
                            s.send(Command::SetPlaylistScene {
                                id: pl_id,
                                scene: None,
                            });
                        })
                        .build(k)
                        .key("playlist-unassign"),
                );
        }
        None => {
            let sc = scene.clone();
            binding = binding
                .child(
                    text("Not bound to a scene")
                        .font(k.ty.small)
                        .color(p.muted)
                        .grow(1.0),
                )
                .child(
                    Button::new(match &sc {
                        Some(sc) => format!("Assign to {sc}"),
                        None => "Assign to selected scene".into(),
                    })
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(sc.is_none())
                    .on_press(move |s: &mut AppState| {
                        if let Some(sc) = sc.clone() {
                            s.send(Command::SetPlaylistScene {
                                id: pl_id,
                                scene: Some(sc),
                            });
                        }
                    })
                    .build(k)
                    .key("playlist-assign"),
                );
        }
    }

    // ---- Controls: pause, mode, on-enter --------------------------------------------
    let paused = pl.paused;
    let pause_switch = Switch::new(paused)
        .label("Paused")
        .on_toggle(move |s: &mut AppState| {
            s.send(Command::SetPlaylistPaused {
                id: pl_id,
                paused: !paused,
            });
        })
        .build(k)
        .key("playlist-paused");
    let mode = pl.mode;
    let mode_idx = if mode == PlaybackMode::Ordered { 1 } else { 0 };
    let mode_seg = SegmentedControl::new(&["Shuffle", "Ordered"], Some(mode_idx))
        .label("Playlist mode")
        .on_pick(move |s: &mut AppState, i, _| {
            let mode = if i == 1 {
                PlaybackMode::Ordered
            } else {
                PlaybackMode::Shuffle
            };
            s.send(Command::SetPlaylistMode { id: pl_id, mode });
        })
        .build(k)
        .key("playlist-mode");

    let enter_labels = [
        "Fresh track",
        "Resume where it left off",
        "Restart playlist",
    ];
    let cur_enter = pl.on_enter.label();
    let on_enter_select = Select::new("pl-onenter", &enter_labels)
        .appearance(SelectAppearance::Field)
        .label("When this scene becomes active")
        .current(Some(cur_enter))
        .width(220.0)
        .open(s.is_select_open("pl-onenter"))
        .on_toggle(|s: &mut AppState| toggle_select(s, "pl-onenter"))
        .on_close(|s: &mut AppState| {
            if s.open_select.as_deref() == Some("pl-onenter") {
                s.open_select = None;
            }
        })
        .on_choose(move |s: &mut AppState, v, _| {
            let on_enter = match v {
                "Resume where it left off" => OnEnter::Resume,
                "Restart playlist" => OnEnter::Restart,
                _ => OnEnter::Fresh,
            };
            s.open_select = None;
            s.send(Command::SetPlaylistOnEnter {
                id: pl_id,
                on_enter,
            });
        })
        .build(k, &mut layer.borrow_mut());

    let controls = col()
        .key("playlist-controls")
        .w_full()
        .gap(8.0)
        .px(10.0)
        .pt(8.0)
        .pb(8.0)
        .child(
            row()
                .key("playlist-controls-row1")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(pause_switch)
                .child(el().grow(1.0))
                .child(mode_seg),
        )
        .child(
            row()
                .key("playlist-controls-row2")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text("On enter").font(k.ty.small).color(p.faint).nowrap())
                .child(on_enter_select)
                .child(el().grow(1.0)),
        );

    // ---- Items list ---------------------------------------------------------------
    let pb = &snap.playback;
    let mut rows = col().key("playlist-item-rows").w_full().min_w(0.0).gap(2.0);

    if pl.items.is_empty() {
        rows = rows.child(
            col()
                .key("playlist-empty-items")
                .w_full()
                .py(28.0)
                .gap(6.0)
                .center()
                .child(icon(&widgets::MUSIC, 22.0).color(p.faint))
                .child(text("This playlist is empty").font(k.ty.ui_medium).color(p.muted))
                .child(
                    text("Select tracks in the Library, then use \u{201c}Add selected\u{201d} below.")
                        .font(k.ty.small)
                        .color(p.faint)
                        .wrap()
                        .align(rune::Align::Center),
                ),
        );
    } else {
        let len = pl.items.len();
        for (idx, tid) in pl.items.iter().copied().enumerate() {
            let track = snap.library.track(tid);
            let is_playing = pb.track_id == Some(tid) && pb.state != PlayState::Stopped;
            let indicator = if is_playing {
                Some(
                    icon(
                        if pb.state == PlayState::Paused {
                            &widgets::PAUSE
                        } else {
                            &widgets::PLAY
                        },
                        10.0,
                    )
                    .color(p.accent),
                )
            } else {
                None
            };
            let title = track
                .map(|t| t.title.clone())
                .unwrap_or_else(|| format!("(missing track #{tid})"));
            let is_yt = track.map(|t| t.is_youtube()).unwrap_or(false);
            let tag = if track.is_none() {
                pill("?", p.red.alpha(0.16), p.red_text(), k.ty.small_medium)
            } else if is_yt {
                pill("YT", p.red.alpha(0.16), p.red_text(), k.ty.small_medium)
            } else {
                pill(
                    "FILE",
                    p.purple.alpha(0.16),
                    p.purple_text(),
                    k.ty.small_medium,
                )
            };
            let duration = track
                .and_then(|t| t.duration_ms)
                .map(format_ms)
                .unwrap_or_else(|| "--:--".to_string());

            let up = icon_btn_ghost(&widgets::UP, "Move up")
                .disabled(idx == 0)
                .on_press(move |s: &mut AppState| {
                    s.send(Command::MovePlaylistItem {
                        playlist_id: pl_id,
                        from: idx,
                        to: idx.saturating_sub(1),
                    });
                })
                .build(k)
                .key(format!("pl-item-{idx}-up"));
            let down = icon_btn_ghost(&widgets::DOWN, "Move down")
                .disabled(idx + 1 >= len)
                .on_press(move |s: &mut AppState| {
                    s.send(Command::MovePlaylistItem {
                        playlist_id: pl_id,
                        from: idx,
                        to: idx + 1,
                    });
                })
                .build(k)
                .key(format!("pl-item-{idx}-down"));
            let remove = icon_btn(&widgets::CLOSE, "Remove from playlist")
                .on_press(move |s: &mut AppState| {
                    s.send(Command::RemoveFromPlaylist {
                        playlist_id: pl_id,
                        index: idx,
                    });
                })
                .build(k)
                .key(format!("pl-item-{idx}-remove"));

            let row_bg = if is_playing {
                p.selected_fill()
            } else {
                Color::TRANSPARENT
            };
            rows = rows.child(
                row()
                    .key(format!("pl-item-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .h(32.0)
                    .px(4.0)
                    .gap(5.0)
                    .center_y()
                    .radius(6.0)
                    .fill(row_bg)
                    .hover(p.hover())
                    .child(
                        text(format!("{}", idx + 1))
                            .key("index")
                            .font(k.ty.mono)
                            .color(p.faint)
                            .w(22.0)
                            .nowrap(),
                    )
                    .child(indicator_slot(indicator))
                    .child(tag)
                    .child(
                        text(title.clone())
                            .key("title")
                            .font(k.ty.ui)
                            .color(if track.is_none() {
                                p.red_text()
                            } else {
                                p.text
                            })
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0)
                            .help(title),
                    )
                    .child(
                        text(duration)
                            .key("duration")
                            .font(k.ty.small)
                            .color(p.muted)
                            .w(42.0)
                            .nowrap(),
                    )
                    .child(up)
                    .child(down)
                    .child(remove),
            );
        }
    }

    // ---- Footer: add selected -------------------------------------------------------
    let sel_count = s.library_selection.len();
    let add_ids = s.selected_ids();
    let add_btn = Button::new(format!("Add selected ({sel_count})"))
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .icon(&widgets::PLUS)
        .disabled(sel_count == 0)
        .help(if sel_count == 0 {
            "Select tracks in the Library first"
        } else {
            "Add the selected library tracks to this playlist"
        })
        .on_press(move |s: &mut AppState| {
            if !add_ids.is_empty() {
                s.send(Command::AddToPlaylist {
                    playlist_id: pl_id,
                    track_ids: add_ids.clone(),
                });
            }
        })
        .build(k)
        .key("playlist-add-selected");
    let footer = row()
        .key("playlist-footer")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(p.panel_deep)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(
            text(format!(
                "{} track{}",
                pl.items.len(),
                if pl.items.len() == 1 { "" } else { "s" }
            ))
            .font(k.ty.small)
            .color(p.muted)
            .grow(1.0),
        )
        .child(add_btn);

    root.child(
        col()
            .key("playlist-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(
                col()
                    .key("playlist-head")
                    .w_full()
                    .px(10.0)
                    .pt(10.0)
                    .gap(8.0)
                    .child(name_row)
                    .child(binding),
            )
            .child(controls)
            .child(
                col()
                    .key("playlist-items")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .px(8.0)
                    .py(4.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(rows)
                    .scroll_bar(k),
            )
            .child(footer),
    )
}
