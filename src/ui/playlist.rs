//! Scene Playlist panel: edits the playlist of the selected scene (on-enter behaviour,
//! items in List or Box layout with cover thumbnails, drag reorder, remove, add selection).
//! The playlist name follows its OBS scene and is shown read-only in the panel header.

use std::cell::RefCell;

use rune::{col, el, icon, row, text, Color, Cursor, DragPayload, El, ScrollSpec, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Select, SelectAppearance};

use super::library::LibraryDrag;
use super::theme::{Heights, Pal, Radius, Space};
use super::widgets::{self, *};
use super::{panel_header, playlist_for_scene, toggle_select, AppState, PanelId};
use crate::api::{Command, ItemView, OnEnter, PlayState, Playlist, PlaylistId, TrackId};
use rune_kit::ScrollBar as _;

/// Payload of an in-app drag that reorders an item inside the Scene Playlist panel.
#[derive(Clone, Debug)]
pub struct PlaylistItemDrag {
    pub playlist_id: PlaylistId,
    pub from: usize,
}

/// Width of a playlist box-view card (fits `Heights::COVER_GRID` art plus padding/border).
const CARD_W: f32 = 124.0;

/// Selects a playlist item (accent border/fill) and marks the pane selected.
fn select_item(s: &mut AppState, tid: TrackId) {
    s.selected_pane = PanelId::Playlist;
    s.selected_playlist_item = Some(tid);
}

/// Clears the playlist item selection and marks the pane selected (blank click).
fn clear_item_selection(s: &mut AppState) {
    s.selected_playlist_item = None;
    s.selected_pane = PanelId::Playlist;
}

/// Root wrapper: clicking blank space clears the item selection and selects the pane;
/// focusing any control inside selects the pane. Replaces `mark_pane` for this panel.
fn mark_playlist_pane(el: El) -> El {
    el.on_background_press(|s: &mut AppState, _tx: &mut Tx| clear_item_selection(s))
        .on_focus_within_change(|s: &mut AppState, within, _tx| {
            if within {
                s.selected_pane = PanelId::Playlist;
            }
        })
}

/// `true` when this playlist is the one currently producing audio.
fn is_live_playlist(s: &AppState, pl: &Playlist) -> bool {
    let pb = &s.snap().playback;
    pb.playlist_id == Some(pl.id)
}

/// Shared display bits for one playlist item.
struct ItemParts {
    title: String,
    tag: El,
    duration: String,
    /// `true` when this item's track is the live (playing or paused) one.
    is_playing: bool,
    /// Play/pause glyph for box cards; list rows rely on the highlight fill only.
    indicator: Option<El>,
    /// `true` when the track is missing from the library.
    missing: bool,
}

fn item_parts(s: &AppState, tid: TrackId, k: &Kit, p: &Pal) -> ItemParts {
    let snap = s.snap();
    let pb = &snap.playback;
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
    ItemParts {
        title,
        tag,
        duration,
        is_playing,
        indicator,
        missing: track.is_none(),
    }
}

fn playlist_item_row(
    s: &AppState,
    pl_id: PlaylistId,
    idx: usize,
    len: usize,
    tid: TrackId,
    k: &Kit,
    p: &Pal,
) -> El {
    let ItemParts {
        title,
        tag,
        duration,
        is_playing,
        missing,
        ..
    } = item_parts(s, tid, k, p);
    let selected = s.selected_playlist_item == Some(tid);
    let up = icon_btn_ghost(&widgets::UP, "Move up")
        .disabled(idx == 0)
        .on_press(move |s: &mut AppState| {
            s.selected_pane = PanelId::Playlist;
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
            s.selected_pane = PanelId::Playlist;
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
            s.selected_pane = PanelId::Playlist;
            s.send(Command::RemoveFromPlaylist {
                playlist_id: pl_id,
                index: idx,
            });
        })
        .build(k)
        .key(format!("pl-item-{idx}-remove"));
    let row_bg = if selected || is_playing {
        p.selected_fill()
    } else {
        Color::TRANSPARENT
    };
    let row_border = if selected {
        p.accent_text()
    } else {
        Color::TRANSPARENT
    };
    let drag_label = title.clone();

    row()
        .key(format!("pl-item-{idx}"))
        .w_full()
        .min_w(0.0)
        .h(Heights::ROW)
        .px(Space::XS)
        .gap(Space::SM)
        .center_y()
        .radius(Radius::MD)
        .fill(row_bg)
        .border(1.0, row_border)
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .help("Drag to reorder")
        .on_press(move |s: &mut AppState, _tx: &mut Tx| select_item(s, tid))
        .on_drag_payload(move |_: &AppState| {
            Some(DragPayload::new(PlaylistItemDrag {
                playlist_id: pl_id,
                from: idx,
            }))
        })
        .drag_preview_label(drag_label)
        .on_payload_drop_as::<AppState, PlaylistItemDrag>(
            move |s: &mut AppState,
                  payload: &PlaylistItemDrag,
                  _pt: rune::PointerEvent,
                  _tx: &mut Tx| {
                if payload.playlist_id == pl_id && payload.from != idx {
                    s.selected_pane = PanelId::Playlist;
                    s.send(Command::MovePlaylistItem {
                        playlist_id: pl_id,
                        from: payload.from,
                        to: idx,
                    });
                }
            },
        )
        .child(
            text(format!("{}", idx + 1))
                .key("index")
                .font(k.ty.mono)
                .color(p.faint)
                .w(22.0)
                .nowrap(),
        )
        .child(cover_el(
            s.cover_for(tid),
            Heights::COVER_LIST,
            Radius::SM,
            k,
            p,
        ))
        .child(tag)
        .child(
            text(title.clone())
                .key("title")
                .font(k.ty.ui)
                .color(if missing { p.red_text() } else { p.text })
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
        .child(remove)
}

fn playlist_item_card(
    s: &AppState,
    pl_id: PlaylistId,
    idx: usize,
    tid: TrackId,
    k: &Kit,
    p: &Pal,
) -> El {
    let ItemParts {
        title,
        tag,
        duration,
        is_playing,
        indicator,
        missing,
    } = item_parts(s, tid, k, p);
    let selected = s.selected_playlist_item == Some(tid);
    let remove = icon_btn_ghost(&widgets::CLOSE, "Remove from playlist")
        .on_press(move |s: &mut AppState| {
            s.selected_pane = PanelId::Playlist;
            s.send(Command::RemoveFromPlaylist {
                playlist_id: pl_id,
                index: idx,
            });
        })
        .build(k)
        .key(format!("pl-card-{idx}-remove"));
    let drag_label = title.clone();
    let mut meta = row()
        .key(format!("pl-card-meta-{idx}"))
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .center_y();
    if let Some(ind) = indicator {
        meta = meta.child(ind);
    }
    meta = meta.child(tag).child(el().grow(1.0)).child(
        text(duration)
            .key("duration")
            .font(k.ty.small)
            .color(p.muted)
            .nowrap(),
    );

    col()
        .key(format!("pl-card-{idx}"))
        .w(CARD_W)
        .gap(Space::XS)
        .padding(Space::SM)
        .radius(Radius::LG)
        .fill(if selected || is_playing {
            p.selected_fill()
        } else {
            p.card
        })
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected {
                p.accent_text()
            } else if is_playing {
                p.accent.alpha(0.55)
            } else {
                p.border_soft
            },
        )
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .help("Drag to reorder")
        .on_press(move |s: &mut AppState, _tx: &mut Tx| select_item(s, tid))
        .on_drag_payload(move |_: &AppState| {
            Some(DragPayload::new(PlaylistItemDrag {
                playlist_id: pl_id,
                from: idx,
            }))
        })
        .drag_preview_label(drag_label)
        .on_payload_drop_as::<AppState, PlaylistItemDrag>(
            move |s: &mut AppState,
                  payload: &PlaylistItemDrag,
                  _pt: rune::PointerEvent,
                  _tx: &mut Tx| {
                if payload.playlist_id == pl_id && payload.from != idx {
                    s.selected_pane = PanelId::Playlist;
                    s.send(Command::MovePlaylistItem {
                        playlist_id: pl_id,
                        from: payload.from,
                        to: idx,
                    });
                }
            },
        )
        .child(
            row()
                .key(format!("pl-card-cover-{idx}"))
                .w_full()
                .justify_center()
                .child(cover_el(
                    s.cover_for(tid),
                    Heights::COVER_GRID,
                    Radius::MD,
                    k,
                    p,
                )),
        )
        .child(
            row()
                .key(format!("pl-card-title-row-{idx}"))
                .w_full()
                .min_w(0.0)
                .gap(Space::XXS)
                .center_y()
                .child(
                    text(title.clone())
                        .key("title")
                        .font(k.ty.ui_medium)
                        .color(if missing { p.red_text() } else { p.text })
                        .max_lines(2)
                        .grow(1.0)
                        .min_w(0.0)
                        .help(title),
                )
                .child(remove),
        )
        .child(meta)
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
        ))
        .on_payload_drop_as::<AppState, LibraryDrag>(
            move |s: &mut AppState,
                  payload: &LibraryDrag,
                  _pt: rune::PointerEvent,
                  _tx: &mut Tx| {
                s.selected_pane = PanelId::Playlist;
                let Some(pid) =
                    playlist_for_scene(s.snap(), s.selected_scene.as_deref()).map(|pl| pl.id)
                else {
                    return;
                };
                if payload.track_ids.is_empty() {
                    return;
                }
                s.send(Command::AddToPlaylist {
                    playlist_id: pid,
                    track_ids: payload.track_ids.clone(),
                });
            },
        );

    let Some(pl) = pl else {
        let (title, body) = match &scene {
            Some(sc) => (
                format!("Playlist for \u{201c}{sc}\u{201d} is not ready yet"),
                "Each OBS scene gets one playlist automatically. Connect OBS or refresh scenes in Settings \u{2192} OBS to load it.".to_string(),
            ),
            None => (
                "No scene selected".to_string(),
                "Connect OBS and select a scene in the Scenes panel to edit its playlist."
                    .to_string(),
            ),
        };
        return mark_playlist_pane(
            root.child(
                col()
                    .key("playlist-empty")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .center()
                    .gap(Space::LG)
                    .px(Space::XXL)
                    .child(icon(&widgets::MUSIC, 28.0).color(p.faint))
                    .child(text(title).font(k.ty.ui_medium).color(p.text))
                    .child(
                        text(body)
                            .font(k.ty.small)
                            .color(p.muted)
                            .wrap()
                            .align(rune::Align::Center),
                    ),
            ),
        );
    };

    let pl_id = pl.id;
    let live = is_live_playlist(s, pl);

    // ---- Header block: read-only scene/playlist name ----------------------------------
    let name = pl.name.clone();
    let mut name_row = row()
        .key("playlist-name-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(
            text(name.clone())
                .key("playlist-name")
                .font(k.ty.ui_medium)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(format!("Playlist for OBS scene \u{201c}{name}\u{201d}")),
        );
    if live {
        name_row = name_row.child(live_pill(k, p));
    }

    // ---- Controls: on-enter behaviour (mode and paused live in the transport bar) ---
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
        .width(210.0)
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

    let controls = row()
        .key("playlist-controls")
        .w_full()
        .min_w(0.0)
        .px(Space::LG)
        .py(Space::SM)
        .gap(Space::MD)
        .flex_wrap()
        .center_y()
        .child(
            row()
                .key("playlist-onenter-row")
                .gap(Space::SM)
                .center_y()
                .child(text("On enter").font(k.ty.small).color(p.faint).nowrap())
                .child(on_enter_select),
        );

    // ---- Items: list or box grid --------------------------------------------------
    let items: El = if pl.items.is_empty() {
        col()
            .key("playlist-empty-items")
            .w_full()
            .py(Space::XXL)
            .gap(Space::SM)
            .center()
            .child(icon(&widgets::MUSIC, 22.0).color(p.faint))
            .child(
                text("This playlist is empty")
                    .font(k.ty.ui_medium)
                    .color(p.muted),
            )
            .child(
                text("Drag tracks here from the Library, or select tracks and use \u{201c}Add selected\u{201d} below.")
                    .font(k.ty.small)
                    .color(p.faint)
                    .wrap()
                    .align(rune::Align::Center),
            )
    } else if snap.settings.playlist_view == ItemView::Box {
        let mut grid = row()
            .key("playlist-item-rows")
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_start()
            .gap(Space::MD);
        for (idx, tid) in pl.items.iter().copied().enumerate() {
            grid = grid.child(playlist_item_card(s, pl_id, idx, tid, k, p));
        }
        grid
    } else {
        let len = pl.items.len();
        let mut rows = col()
            .key("playlist-item-rows")
            .w_full()
            .min_w(0.0)
            .gap(Space::XXS);
        for (idx, tid) in pl.items.iter().copied().enumerate() {
            rows = rows.child(playlist_item_row(s, pl_id, idx, len, tid, k, p));
        }
        rows
    };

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
        .px(Space::LG)
        .py(Space::MD)
        .gap(Space::MD)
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

    mark_playlist_pane(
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
                        .px(Space::LG)
                        .pt(Space::LG)
                        .gap(Space::MD)
                        .child(name_row),
                )
                .child(controls)
                .child(
                    col()
                        .key("playlist-items")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(Space::MD)
                        .py(Space::XS)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(items)
                        .scroll_bar(k),
                )
                .child(footer),
        ),
    )
}
