//! Scene Playlist panel: edits the playlist of the selected scene (on-enter behaviour,
//! items in List or Box layout with cover thumbnails, drag reorder, remove, add selection).
//! The playlist name follows its OBS scene and is shown read-only in the panel header.

use std::cell::RefCell;

use rune::{col, icon, row, text, Cursor, DragPayload, El, Key, KeyEvent, ScrollSpec, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Select, SelectAppearance};

use super::library::{a11y_playing_label, LibraryDrag};
use super::theme::{ItemMetrics, Pal, Radius, Space, Widths};
use super::track_widgets::{cover_block, kind_tag, meta_row, track_surface, ItemCtx};
use super::widgets::{self, *};
use super::{
    note_cover_visible, panel_header, playlist_for_scene, playlist_is_excluded, scene_is_excluded,
    selected_playlist, toggle_select, AppState, CoverPanel, PanelId,
};
use crate::api::{
    Command, ItemView, OnEnter, PlayState, PlaybackView, Playlist, PlaylistId, Settings, TrackId,
};
use rune_kit::ScrollBar as _;

/// Payload of an in-app drag that reorders an item inside the Scene Playlist panel.
#[derive(Clone, Debug)]
pub struct PlaylistItemDrag {
    pub playlist_id: PlaylistId,
    pub from: usize,
}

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

/// `true` when `pl` is the playback playlist and its scene is not excluded.
fn is_live_playlist_for(pb: &PlaybackView, settings: &Settings, pl: &Playlist) -> bool {
    !playlist_is_excluded(settings, pl) && pb.playlist_id == Some(pl.id)
}

/// `true` when this playlist is the one currently producing audio.
fn is_live_playlist(s: &AppState, pl: &Playlist) -> bool {
    is_live_playlist_for(&s.snap().playback, s.settings(), pl)
}

/// `true` when `tid` is the live (playing or paused) voice of playlist `pl_id`. A selected
/// non-live playlist must not highlight a shared track that is playing in the live playlist,
/// so both the live flag and the playlist id must match.
fn item_is_playing(pb: &PlaybackView, pl_id: PlaylistId, live: bool, tid: TrackId) -> bool {
    live && pb.playlist_id == Some(pl_id)
        && pb.track_id == Some(tid)
        && pb.state != PlayState::Stopped
}

/// Target index for a keyboard reorder chord (`Alt+↑` / `Alt+↓`) on the item at `idx`, or
/// `None` when the event is not that chord or the move would leave the playlist.
fn reorder_target(ev: &KeyEvent, idx: usize, len: usize) -> Option<usize> {
    let only_alt = ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.shift && !ev.mods.logo;
    if !only_alt {
        return None;
    }
    match ev.key {
        Key::Up if idx > 0 => Some(idx - 1),
        Key::Down if idx + 1 < len => Some(idx + 1),
        _ => None,
    }
}

/// Keyboard handler for a focused playlist item: Enter/Space selects it, `Alt+↑` / `Alt+↓`
/// reorders it one slot and keeps keyboard focus on the moved item. Returns `true` when the
/// key was consumed, `false` otherwise (so scrolling and activation stay unaffected).
#[allow(clippy::too_many_arguments)]
fn item_key(
    s: &mut AppState,
    ev: &KeyEvent,
    tx: &mut Tx,
    focus_prefix: &'static str,
    pl_id: PlaylistId,
    idx: usize,
    len: usize,
    tid: TrackId,
) -> bool {
    if let Some(to) = reorder_target(ev, idx, len) {
        if !tx.key_repeat() {
            s.selected_pane = PanelId::Playlist;
            s.send(Command::MovePlaylistItem {
                playlist_id: pl_id,
                from: idx,
                to,
            });
            // Once the engine's snapshot lands, the key `{prefix}{to}` is the moved item;
            // focus stays keyed to that index so repeated presses keep moving the same item.
            tx.focus(format!("{focus_prefix}{to}"), true);
        }
        return true;
    }
    if is_activate_key(ev) {
        select_item(s, tid);
        return true;
    }
    false
}

const REORDER_HELP: &str = "Drag to reorder, or focus and press Alt+↑/↓";

/// Shared display bits for one playlist item.
struct ItemParts {
    title: String,
    tag: El,
    duration: String,
    /// `true` when this item is the live playlist's playing (or held paused) track.
    is_playing: bool,
    /// `true` when the track is missing from the library.
    missing: bool,
}

fn item_parts(
    s: &AppState,
    pl_id: PlaylistId,
    live: bool,
    tid: TrackId,
    ctx: &ItemCtx,
) -> ItemParts {
    let (k, p, m) = (ctx.k, ctx.p, ctx.m);
    let snap = s.snap();
    let pb = &snap.playback;
    let track = snap.library.track(tid);
    let is_playing = item_is_playing(pb, pl_id, live, tid);
    let title = track
        .map(|t| t.title.clone())
        .unwrap_or_else(|| format!("(missing track #{tid})"));
    let is_yt = track.map(|t| t.is_youtube()).unwrap_or(false);
    let missing = track.is_none();
    let tag = kind_tag(is_yt, missing, p, m.text(k.ty.small_medium), m.pill_height);
    let duration = track
        .and_then(|t| t.duration_ms)
        .map(format_ms)
        .unwrap_or_else(|| "--:--".to_string());
    ItemParts {
        title,
        tag,
        duration,
        is_playing,
        missing,
    }
}

fn playlist_item_row(
    s: &AppState,
    pl_id: PlaylistId,
    live: bool,
    idx: usize,
    len: usize,
    tid: TrackId,
    ctx: &ItemCtx,
) -> El {
    let (k, p, m) = (ctx.k, ctx.p, ctx.m);
    let ItemParts {
        title,
        tag,
        duration,
        is_playing,
        missing,
    } = item_parts(s, pl_id, live, tid, ctx);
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
    let (fill, border_w, border) = track_surface(selected, is_playing, false, p);
    let drag_label = title.clone();
    let help_title = title.clone();
    let a11y_label = a11y_playing_label(&title, is_playing);

    let row_el = row()
        .key(format!("pl-item-{idx}"))
        .w_full()
        .min_w(0.0)
        .h(m.row_height)
        .px(m.inner_gap)
        .gap(m.gap)
        .center_y()
        .radius(Radius::MD)
        .fill(fill)
        .border(border_w, border)
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("option")
        .label(a11y_label)
        .a11y_selected(selected)
        .help(REORDER_HELP)
        .on_press(move |s: &mut AppState, _tx: &mut Tx| select_item(s, tid))
        .on_visible(move |s: &mut AppState, visible, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Playlist, tid, visible, tx);
        })
        .on_unmount(move |s: &mut AppState, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Playlist, tid, false, tx);
        })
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
                if payload.playlist_id == pl_id
                    && payload.from != idx
                    && selected_playlist(s).is_some_and(|pl| pl.id == pl_id)
                {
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
                .font(m.text(k.ty.mono))
                .color(p.faint)
                .w(m.index_width)
                .nowrap(),
        )
        .child(cover_el(s.cover_for(tid), m.cover_list, Radius::SM, p))
        .child(tag)
        .child(
            text(title)
                .key("title")
                .font(m.text(k.ty.ui))
                .color(if missing { p.red_text() } else { p.text })
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(help_title),
        )
        .child(
            text(duration)
                .key("duration")
                .font(m.text(k.ty.small))
                .color(p.muted)
                .w(m.duration_width)
                .nowrap(),
        )
        .child(up)
        .child(down)
        .child(remove);
    row_el.on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
        item_key(s, ev, tx, "pl-item-", pl_id, idx, len, tid)
    })
}

fn playlist_item_card(
    s: &AppState,
    pl_id: PlaylistId,
    live: bool,
    idx: usize,
    len: usize,
    tid: TrackId,
    ctx: &ItemCtx,
) -> El {
    let (k, p, m) = (ctx.k, ctx.p, ctx.m);
    let ItemParts {
        title,
        tag,
        duration,
        is_playing,
        missing,
    } = item_parts(s, pl_id, live, tid, ctx);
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
    let a11y_label = a11y_playing_label(&title, is_playing);
    let meta = meta_row(
        format!("pl-card-meta-{idx}"),
        tag,
        &duration,
        m.text(k.ty.small),
        p,
        m.inner_gap,
    );
    let (fill, border_w, border) = track_surface(selected, is_playing, true, p);

    let card = col()
        .key(format!("pl-card-{idx}"))
        .w(m.card_width)
        .gap(m.inner_gap)
        .padding(m.card_pad)
        .radius(Radius::XL)
        .fill(fill)
        .border(border_w, border)
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("option")
        .label(a11y_label)
        .a11y_selected(selected)
        .help(REORDER_HELP)
        .on_press(move |s: &mut AppState, _tx: &mut Tx| select_item(s, tid))
        .on_visible(move |s: &mut AppState, visible, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Playlist, tid, visible, tx);
        })
        .on_unmount(move |s: &mut AppState, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Playlist, tid, false, tx);
        })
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
                if payload.playlist_id == pl_id
                    && payload.from != idx
                    && selected_playlist(s).is_some_and(|pl| pl.id == pl_id)
                {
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
            cover_block(s.cover_for(tid), m.cover_grid, Radius::MD, p)
                .key(format!("pl-card-cover-{idx}")),
        )
        .child(
            row()
                .key(format!("pl-card-title-row-{idx}"))
                .w_full()
                .min_w(0.0)
                .h(m.title_height)
                .items_start()
                .gap(m.size(Space::XXS))
                .child(
                    text(title.clone())
                        .key("title")
                        .font(m.text(k.ty.ui_medium))
                        .color(if missing { p.red_text() } else { p.text })
                        .max_lines(2)
                        .grow(1.0)
                        .min_w(0.0)
                        .help(title),
                )
                .child(remove),
        )
        .child(meta);
    card.on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
        item_key(s, ev, tx, "pl-card-", pl_id, idx, len, tid)
    })
}

pub fn panel(s: &AppState, k: &Kit, p: &Pal, layer: &RefCell<Vec<El>>) -> El {
    let snap = s.snap();
    // An excluded selected scene (e.g. toggled just now) behaves like no selection until the
    // engine/poll fallback moves the selection to a visible scene.
    let scene = s
        .selected_scene
        .clone()
        .filter(|sc| !scene_is_excluded(s.settings(), sc));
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
                let Some(pid) = selected_playlist(s).map(|pl| pl.id) else {
                    return;
                };
                if payload.track_ids.is_empty() {
                    return;
                }
                s.selected_pane = PanelId::Playlist;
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
                "Select a scene in the Scenes panel to edit its playlist. Excluded scenes are managed in Settings \u{2192} OBS."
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
    let m = ItemMetrics::new(s.settings().item_scale.factor());
    let ctx = ItemCtx { k, p, m: &m };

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
        .width(Widths::PLAYLIST_ON_ENTER)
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
    } else if s.settings().playlist_view == ItemView::Box {
        let len = pl.items.len();
        let mut grid = row()
            .key("playlist-item-rows")
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_start()
            .gap(m.gap);
        for (idx, tid) in pl.items.iter().copied().enumerate() {
            grid = grid.child(playlist_item_card(s, pl_id, live, idx, len, tid, &ctx));
        }
        grid
    } else {
        let len = pl.items.len();
        let mut rows = col()
            .key("playlist-item-rows")
            .w_full()
            .min_w(0.0)
            .gap(m.size(Space::XXS));
        for (idx, tid) in pl.items.iter().copied().enumerate() {
            rows = rows.child(playlist_item_row(s, pl_id, live, idx, len, tid, &ctx));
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
            text(plural(pl.items.len(), "track"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn key_ev(key: Key, alt: bool) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods {
                alt,
                ..Mods::default()
            },
        }
    }

    #[test]
    fn playing_highlight_only_in_live_playlist_and_not_when_stopped() {
        // Track 3 is playing from playlist 1 (Scene 1) and is also shared with playlist 2.
        let pb = PlaybackView {
            state: PlayState::Playing,
            playlist_id: Some(1),
            track_id: Some(3),
            ..PlaybackView::default()
        };
        assert!(
            item_is_playing(&pb, 1, true, 3),
            "live playlist highlights its playing track"
        );
        assert!(
            !item_is_playing(&pb, 2, false, 3),
            "selected non-live playlist must not highlight a shared playing track"
        );
        assert!(!item_is_playing(&pb, 2, true, 3), "playlist id must match");
        assert!(!item_is_playing(&pb, 1, false, 3), "live flag must match");
        assert!(
            !item_is_playing(&pb, 1, true, 4),
            "other tracks are not playing"
        );
        let paused = PlaybackView {
            state: PlayState::Paused,
            ..pb.clone()
        };
        assert!(
            item_is_playing(&paused, 1, true, 3),
            "held-paused track stays highlighted"
        );
        let stopped = PlaybackView {
            state: PlayState::Stopped,
            ..pb
        };
        assert!(
            !item_is_playing(&stopped, 1, true, 3),
            "Stopped clears the playing highlight"
        );
    }

    #[test]
    fn live_playlist_is_ignored_when_its_scene_is_excluded() {
        let pl = Playlist {
            id: 7,
            name: "Scene 3".into(),
            scene: Some("Scene 3".into()),
            mode: Default::default(),
            on_enter: Default::default(),
            items: vec![1],
            paused: false,
        };
        let pb = PlaybackView {
            state: PlayState::Playing,
            playlist_id: Some(7),
            ..PlaybackView::default()
        };
        assert!(is_live_playlist_for(&pb, &Settings::default(), &pl));
        let excluded = Settings {
            source_excluded_scenes: vec!["Scene 3".into()],
            ..Settings::default()
        };
        assert!(!is_live_playlist_for(&pb, &excluded, &pl));
        let other_playing = PlaybackView {
            playlist_id: Some(8),
            ..pb
        };
        assert!(!is_live_playlist_for(
            &other_playing,
            &Settings::default(),
            &pl
        ));
    }

    #[test]
    fn reorder_keys_move_within_bounds_only() {
        assert_eq!(reorder_target(&key_ev(Key::Up, true), 2, 4), Some(1));
        assert_eq!(reorder_target(&key_ev(Key::Down, true), 2, 4), Some(3));
        assert_eq!(reorder_target(&key_ev(Key::Up, true), 0, 4), None);
        assert_eq!(reorder_target(&key_ev(Key::Down, true), 3, 4), None);
        assert_eq!(reorder_target(&key_ev(Key::Up, false), 2, 4), None);
        assert_eq!(reorder_target(&key_ev(Key::Enter, true), 2, 4), None);
        let shift_alt = KeyEvent {
            key: Key::Down,
            mods: Mods {
                alt: true,
                shift: true,
                ..Mods::default()
            },
        };
        assert_eq!(reorder_target(&shift_alt, 1, 4), None);
    }
}
