//! Library panel: search, filters, Discord-style collapsible groups, multi-select rows/cards,
//! footer actions (add to playlist / new group / delete) and inline URL + group inputs.

use std::cell::RefCell;
use std::collections::BTreeSet;

use rune::{
    col, el, icon, row, text, Color, Cursor, DragPayload, El, FileDialogOptions, Mods, ScrollSpec,
    TextEdit, Tx,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize as CS, Kit, Menu, MenuItem, Select, SelectAppearance,
    SelectOption, TextInput,
};

use super::theme::{Heights, Pal, Radius, Space};
use super::widgets::{self, *};
use super::{
    panel_header, playlist_for_scene, toast, toast_error, toast_info, toast_warn, toggle_select,
    AppState, Confirm, LibraryFilter, PanelId,
};
use crate::api::{Command, Group, GroupId, ItemView, PlayState, Track, TrackId};
use crate::core::library::SUPPORTED_EXTENSIONS;
use rune_kit::ScrollBar as _;

/// Payload of an in-app drag from the Library panel (a track row/card or the current
/// selection) so the Scene Playlist panel can add those tracks on drop.
#[derive(Clone, Debug)]
pub struct LibraryDrag {
    pub track_ids: Vec<TrackId>,
}

/// Width of a library box-view card (fits `Heights::COVER_GRID` art plus padding/border).
const CARD_W: f32 = 124.0;

/// One displayed section of the library (a group, or `Ungrouped` when `group` is `None`).
pub(super) struct Section<'a> {
    pub group: Option<&'a Group>,
    pub tracks: Vec<&'a Track>,
}

pub(super) fn matches_query(t: &Track, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if t.title.to_lowercase().contains(query_lower) {
        return true;
    }
    if let Some(ch) = &t.channel {
        if ch.to_lowercase().contains(query_lower) {
            return true;
        }
    }
    false
}

impl AppState {
    pub(super) fn library_query(&self) -> String {
        self.library_search.text.trim().to_lowercase()
    }

    /// Sections in display order after applying the active group filter and search box.
    pub(super) fn library_sections(&self) -> Vec<Section<'_>> {
        let lib = &self.snap().library;
        let q = self.library_query();
        let searching = !q.is_empty();
        let known: BTreeSet<GroupId> = lib.groups.iter().map(|g| g.id).collect();
        let is_ungrouped = |t: &Track| t.group_id.is_none_or(|g| !known.contains(&g));
        let mut out: Vec<Section<'_>> = Vec::new();
        match self.library_filter {
            LibraryFilter::All => {
                for g in &lib.groups {
                    let tracks: Vec<&Track> = lib
                        .tracks
                        .iter()
                        .filter(|t| t.group_id == Some(g.id) && matches_query(t, &q))
                        .collect();
                    if searching && tracks.is_empty() {
                        continue;
                    }
                    out.push(Section {
                        group: Some(g),
                        tracks,
                    });
                }
                let ug: Vec<&Track> = lib
                    .tracks
                    .iter()
                    .filter(|t| is_ungrouped(t) && matches_query(t, &q))
                    .collect();
                if !ug.is_empty() {
                    out.push(Section {
                        group: None,
                        tracks: ug,
                    });
                }
            }
            LibraryFilter::Group(gid) => {
                if let Some(g) = lib.group(gid) {
                    let tracks: Vec<&Track> = lib
                        .tracks
                        .iter()
                        .filter(|t| t.group_id == Some(gid) && matches_query(t, &q))
                        .collect();
                    out.push(Section {
                        group: Some(g),
                        tracks,
                    });
                }
            }
            LibraryFilter::Ungrouped => {
                let ug: Vec<&Track> = lib
                    .tracks
                    .iter()
                    .filter(|t| is_ungrouped(t) && matches_query(t, &q))
                    .collect();
                out.push(Section {
                    group: None,
                    tracks: ug,
                });
            }
        }
        out
    }

    /// Track ids currently displayed, in row order (used for Shift-click ranges).
    pub(super) fn visible_track_ids(&self) -> Vec<TrackId> {
        let searching = !self.library_query().is_empty();
        let mut ids = Vec::new();
        for sec in self.library_sections() {
            if let Some(g) = sec.group {
                if g.collapsed && !searching {
                    continue;
                }
            }
            for t in sec.tracks {
                ids.push(t.id);
            }
        }
        ids
    }

    /// Click selection: plain = only this row, Ctrl/Cmd = toggle, Shift = range from anchor.
    pub(super) fn select_track(&mut self, id: TrackId, mods: Mods) {
        let toggle = mods.ctrl || mods.cmd;
        let shift = mods.shift;
        if shift {
            let order = self.visible_track_ids();
            if let Some(anchor) = self.library_anchor {
                let a = order.iter().position(|x| *x == anchor);
                let b = order.iter().position(|x| *x == id);
                if let (Some(a), Some(b)) = (a, b) {
                    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                    self.library_selection = order[lo..=hi].iter().copied().collect();
                    return;
                }
            }
            self.library_selection.insert(id);
            self.library_anchor = Some(id);
        } else if toggle {
            if !self.library_selection.remove(&id) {
                self.library_selection.insert(id);
            }
            self.library_anchor = Some(id);
        } else {
            self.library_selection.clear();
            self.library_selection.insert(id);
            self.library_anchor = Some(id);
        }
    }
}

fn submit_url(s: &mut AppState, tx: &mut Tx) {
    let url = s.url_input.text.trim().to_string();
    if url.is_empty() {
        toast_warn(s, tx, "Enter a YouTube video or playlist URL first");
        return;
    }
    s.send(Command::AddYoutubeUrl(url));
    s.url_input_open = false;
    s.url_input = TextEdit::new("");
    toast_info(
        s,
        tx,
        "YouTube URL queued \u{2014} yt-dlp resolves it in the background",
    );
}

fn submit_new_group(s: &mut AppState, tx: &mut Tx) {
    let name = s.group_input.text.trim().to_string();
    let ids = s.selected_ids();
    if name.is_empty() {
        toast_warn(s, tx, "Enter a name for the new group");
        return;
    }
    if ids.is_empty() {
        toast_warn(s, tx, "Select at least one track to put in the group");
        return;
    }
    let n = ids.len();
    s.send(Command::CreateGroup {
        name: name.clone(),
        track_ids: ids,
    });
    s.group_create_open = false;
    s.group_input = TextEdit::new("");
    toast(
        s,
        tx,
        format!("Created group \u{201c}{name}\u{201d} with {n} track(s)"),
    );
}

fn commit_rename_group(s: &mut AppState, tx: &mut Tx) {
    let Some((gid, edit)) = s.rename_group.take() else {
        return;
    };
    let name = edit.text.trim().to_string();
    if name.is_empty() {
        toast_warn(s, tx, "Group name cannot be empty");
        return;
    }
    s.send(Command::RenameGroup { id: gid, name });
}

fn open_files_dialog(_s: &mut AppState, tx: &mut Tx) {
    let extensions: Vec<String> = SUPPORTED_EXTENSIONS
        .iter()
        .map(|ext| (*ext).to_string())
        .collect();
    let options = FileDialogOptions {
        title: "Import audio files".into(),
        confirm_label: Some("Import".into()),
        filters: vec![("Audio files".into(), extensions)],
        ..Default::default()
    };
    tx.open_files(options, |s: &mut AppState, result, tx| match result {
        Ok(Some(files)) if !files.is_empty() => {
            let n = files.len();
            s.send(Command::ImportLocalFiles(files));
            toast_info(s, tx, format!("Importing {n} file(s)\u{2026}"));
        }
        Ok(_) => {}
        Err(e) => toast_error(s, tx, format!("File dialog failed: {e}")),
    });
}

fn open_folders_dialog(_s: &mut AppState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Import music folders".into(),
        confirm_label: Some("Import".into()),
        ..Default::default()
    };
    tx.open_folders(options, |s: &mut AppState, result, tx| match result {
        Ok(Some(folders)) if !folders.is_empty() => {
            let n = folders.len();
            s.send(Command::ImportLocalFiles(folders));
            toast_info(s, tx, format!("Importing from {n} folder(s)\u{2026}"));
        }
        Ok(_) => {}
        Err(e) => toast_error(s, tx, format!("File dialog failed: {e}")),
    });
}

/// Payload for dragging a library track: the whole selection when the dragged track is part of
/// it, otherwise just the dragged track.
fn library_drag(s: &AppState, id: TrackId) -> DragPayload {
    let track_ids = if s.library_selection.contains(&id) {
        s.selected_ids()
    } else {
        vec![id]
    };
    DragPayload::new(LibraryDrag { track_ids })
}

/// Drag preview label: the selection count when dragging a multi-selection, else the title.
fn drag_label(s: &AppState, selected: bool, title: &str) -> String {
    if selected && s.library_selection.len() > 1 {
        format!("{} tracks", s.library_selection.len())
    } else {
        title.to_string()
    }
}

fn track_help(t: &Track) -> String {
    let mut help = format!(
        "{}\n{}",
        t.title,
        if t.is_youtube() {
            "YouTube"
        } else {
            "Local file"
        }
    );
    if let Some(ch) = &t.channel {
        help.push_str(&format!("\nChannel: {ch}"));
    }
    if let Some(path) = t.local_path() {
        help.push_str(&format!("\n{}", path.display()));
    }
    if let Some(url) = t.youtube_url() {
        help.push_str(&format!("\n{url}"));
    }
    help.push_str("\nDrag to a playlist to add");
    help
}

fn kind_tag(t: &Track, k: &Kit, p: &Pal) -> El {
    if t.is_youtube() {
        pill("YT", p.red.alpha(0.16), p.red_text(), k.ty.small_medium)
    } else {
        pill(
            "FILE",
            p.purple.alpha(0.16),
            p.purple_text(),
            k.ty.small_medium,
        )
    }
}

fn playing_indicator(s: &AppState, t: &Track, p: &Pal) -> Option<El> {
    let pb = &s.snap().playback;
    if pb.track_id == Some(t.id) && pb.state != PlayState::Stopped {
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
    }
}

pub fn panel(s: &AppState, k: &Kit, p: &Pal, layer: &RefCell<Vec<El>>) -> El {
    let snap = s.snap();
    let lib = &snap.library;
    let selected_scene = s.selected_scene.clone();
    let scene_pl = playlist_for_scene(snap, selected_scene.as_deref());
    let box_view = snap.settings.library_view == ItemView::Box;

    let mut root = col()
        .key("panel-library")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.panel)
        .child(panel_header(
            s,
            PanelId::Library,
            "Library",
            Some(format!("{}", lib.tracks.len())),
            k,
            p,
        ));

    // Toolbar row 1: search + group filter
    let mut filter_opts = vec![SelectOption::new("all", "All music")];
    for g in &lib.groups {
        filter_opts.push(SelectOption::new(format!("g{}", g.id), g.name.clone()));
    }
    filter_opts.push(SelectOption::new("ungrouped", "Ungrouped"));
    let cur_filter = s.library_filter.id();
    let filter_select = Select::options("lib-filter", filter_opts)
        .appearance(SelectAppearance::Inline)
        .label("Show")
        .current(Some(cur_filter.as_str()))
        .open(s.is_select_open("lib-filter"))
        .on_toggle(|s: &mut AppState| toggle_select(s, "lib-filter"))
        .on_close(|s: &mut AppState| {
            if s.open_select.as_deref() == Some("lib-filter") {
                s.open_select = None;
            }
        })
        .on_choose(|s: &mut AppState, v, _| {
            s.library_filter = LibraryFilter::from_id(v);
            s.open_select = None;
        })
        .build(k, &mut layer.borrow_mut());

    let search_wrap = el().key("library-search-wrap").grow(1.0).min_w(0.0).child(
        TextInput::new(&s.library_search)
            .placeholder("Search title or channel\u{2026}")
            .label("Search library")
            .leading_icon(&widgets::SEARCH)
            .width(None)
            .on_edit(|s: &mut AppState| &mut s.library_search)
            .build(k)
            .key("library-search"),
    );
    root = root.child(
        row()
            .key("library-toolbar-top")
            .w_full()
            .px(Space::MD)
            .pt(Space::MD)
            .gap(Space::XS)
            .center_y()
            .child(search_wrap)
            .child(filter_select),
    );

    // Toolbar row 2: Import / Add URL / New group
    let actions = row()
        .key("library-actions")
        .w_full()
        .px(Space::MD)
        .pt(Space::SM)
        .gap(Space::SM)
        .flex_wrap()
        .center_y()
        .child(
            Button::new("Import")
                .variant(ButtonVariant::Neutral)
                .control_size(CS::Small)
                .icon(&widgets::IMPORT)
                .help("Import local audio files (also: drop files or folders anywhere on the window)")
                .on_press(open_files_dialog)
                .build(k)
                .key("library-import"),
        )
        .child(
            Button::new("Import folder")
                .variant(ButtonVariant::Neutral)
                .control_size(CS::Small)
                .icon(&widgets::FOLDER)
                .help("Import every supported audio file inside one or more folders (folders are scanned recursively)")
                .on_press(open_folders_dialog)
                .build(k)
                .key("library-import-folder"),
        )
        .child(
            Button::new("Add URL")
                .variant(ButtonVariant::Ghost)
                .control_size(CS::Small)
                .icon(&widgets::LINK)
                .expanded(s.url_input_open)
                .help("Add a YouTube video or playlist URL (needs yt-dlp)")
                .on_press(|s: &mut AppState| {
                    s.url_input_open = !s.url_input_open;
                    if s.url_input_open {
                        s.url_input = TextEdit::new("");
                        s.url_input.focused = true;
                    }
                })
                .build(k)
                .key("library-add-url"),
        )
        .child(
            Button::new("New group")
                .variant(ButtonVariant::Ghost)
                .control_size(CS::Small)
                .icon(&widgets::FOLDER)
                .disabled(s.library_selection.is_empty())
                .help(if s.library_selection.is_empty() {
                    "Select tracks first, then group them"
                } else {
                    "Create a group from the selected tracks"
                })
                .on_press(|s: &mut AppState| {
                    s.group_create_open = true;
                    s.group_input = TextEdit::new("");
                    s.group_input.focused = true;
                })
                .build(k)
                .key("library-new-group"),
        );
    root = root.child(actions);

    // Inline URL input
    if s.url_input_open {
        root = root.child(
            row()
                .key("url-row")
                .w_full()
                .px(Space::MD)
                .pt(Space::SM)
                .gap(Space::SM)
                .center_y()
                .child(
                    el().key("url-input-wrap").grow(1.0).min_w(0.0).child(
                        TextInput::new(&s.url_input)
                            .placeholder("https://www.youtube.com/watch?v=\u{2026}")
                            .label("YouTube URL")
                            .width(None)
                            .on_edit(|s: &mut AppState| &mut s.url_input)
                            .on_submit(|s: &mut AppState, tx: &mut Tx| submit_url(s, tx))
                            .build(k),
                    ),
                )
                .child(
                    Button::new("Add")
                        .variant(ButtonVariant::Submit)
                        .control_size(CS::Small)
                        .on_press(submit_url)
                        .build(k)
                        .key("url-add"),
                )
                .child(
                    icon_btn(&widgets::CLOSE, "Cancel URL input")
                        .on_press(|s: &mut AppState| {
                            s.url_input_open = false;
                            s.url_input = TextEdit::new("");
                        })
                        .build(k)
                        .key("url-cancel"),
                ),
        );
    }

    // Inline new-group input
    if s.group_create_open {
        root = root.child(
            row()
                .key("group-create-row")
                .w_full()
                .px(Space::MD)
                .pt(Space::SM)
                .gap(Space::SM)
                .center_y()
                .child(
                    el().key("group-input-wrap").grow(1.0).min_w(0.0).child(
                        TextInput::new(&s.group_input)
                            .placeholder("Group name")
                            .label("New group name")
                            .width(None)
                            .on_edit(|s: &mut AppState| &mut s.group_input)
                            .on_submit(|s: &mut AppState, tx: &mut Tx| submit_new_group(s, tx))
                            .build(k)
                            .key("group-name-input"),
                    ),
                )
                .child(
                    Button::new("Create")
                        .variant(ButtonVariant::Submit)
                        .control_size(CS::Small)
                        .on_press(submit_new_group)
                        .build(k)
                        .key("group-create"),
                )
                .child(
                    icon_btn(&widgets::CLOSE, "Cancel new group")
                        .on_press(|s: &mut AppState| {
                            s.group_create_open = false;
                            s.group_input = TextEdit::new("");
                        })
                        .build(k)
                        .key("group-create-cancel"),
                ),
        );
    }

    // Body: list/grid or empty state
    let query = s.library_query();
    let searching = !query.is_empty();
    let sections = s.library_sections();
    let shown: usize = sections.iter().map(|sec| sec.tracks.len()).sum();

    if lib.tracks.is_empty() && !searching && matches!(s.library_filter, LibraryFilter::All) {
        root = root.child(
            col()
                .key("library-empty")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(Space::MD)
                .px(Space::XL)
                .child(icon(&widgets::MUSIC, 28.0).color(p.faint))
                .child(text("Your library is empty").font(k.ty.ui_medium).color(p.text))
                .child(
                    text("Import local audio files or add a YouTube video / playlist URL above. Groups and playlists stay in the Library and Scenes panels.")
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap(),
                ),
        );
    } else {
        let mut rows = col()
            .key("library-rows")
            .w_full()
            .min_w(0.0)
            .gap(Space::XXS);

        if shown == 0 && searching {
            rows = rows.child(
                row()
                    .key("library-no-match")
                    .w_full()
                    .py(Space::XL)
                    .center()
                    .child(
                        text(format!(
                            "No tracks match \u{201c}{}\u{201d}",
                            s.library_search.text.trim()
                        ))
                        .font(k.ty.small)
                        .color(p.muted),
                    ),
            );
        }

        for sec in sections {
            match sec.group {
                Some(g) => {
                    rows = rows.child(group_header(s, g, sec.tracks.len(), k, p, layer));
                    if !g.collapsed || searching {
                        if sec.tracks.is_empty() && !searching {
                            rows = rows.child(
                                text("Empty group \u{2014} select tracks and use New group, or rename / delete it.")
                                    .key(format!("group-empty-{}", g.id))
                                    .font(k.ty.small)
                                    .color(p.faint)
                                    .wrap()
                                    .px(Space::MD)
                                    .py(Space::XS),
                            );
                        }
                        rows = push_tracks(
                            rows,
                            &sec.tracks,
                            box_view,
                            format!("library-grid-g{}", g.id),
                            s,
                            k,
                            p,
                        );
                    }
                }
                None => {
                    if searching && sec.tracks.is_empty() {
                        continue;
                    }
                    if !lib.groups.is_empty() || !sec.tracks.is_empty() {
                        rows = rows.child(ungrouped_header(sec.tracks.len(), k, p));
                    }
                    rows = push_tracks(
                        rows,
                        &sec.tracks,
                        box_view,
                        "library-grid-ungrouped".to_string(),
                        s,
                        k,
                        p,
                    );
                }
            }
        }
        root = root.child(
            col()
                .key("library-list")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(Space::SM)
                .py(Space::SM)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(rows)
                .scroll_bar(k),
        );
    }

    // Selection footer
    if !s.library_selection.is_empty() {
        let ids = s.selected_ids();
        let count = ids.len();
        let mut top = row()
            .key("sel-top")
            .w_full()
            .gap(Space::SM)
            .center_y()
            .child(
                text(format!("{count} selected"))
                    .key("sel-count")
                    .font(k.ty.small_medium)
                    .color(p.text)
                    .nowrap(),
            )
            .child(el().grow(1.0));
        if let Some(pl) = scene_pl {
            let pid = pl.id;
            top = top.child(
                Button::new(format!("Add to {}", shorten(&pl.name, 18)))
                    .variant(ButtonVariant::Submit)
                    .control_size(CS::Small)
                    .help(format!(
                        "Add the selected tracks to \u{201c}{}\u{201d}",
                        pl.name
                    ))
                    .on_press(move |s: &mut AppState| {
                        let ids = s.selected_ids();
                        s.send(Command::AddToPlaylist {
                            playlist_id: pid,
                            track_ids: ids,
                        });
                    })
                    .build(k)
                    .key("sel-add-scene"),
            );
        }

        let mut bottom = row()
            .key("sel-bottom")
            .w_full()
            .gap(Space::SM)
            .flex_wrap()
            .center_y();
        // "Add to..." menu listing every playlist
        let add_open = s.is_menu_open("lib-add-menu");
        let trigger = Button::new("Add to\u{2026}")
            .variant(ButtonVariant::Outline)
            .control_size(CS::Small)
            .expanded(add_open)
            .on_press(|s: &mut AppState| super::toggle_menu(s, "lib-add-menu"))
            .build(k);
        let mut add_menu = Menu::new("lib-add-menu")
            .trigger(trigger)
            .open(add_open)
            .on_close(|s: &mut AppState| {
                if s.open_menu.as_deref() == Some("lib-add-menu") {
                    s.open_menu = None;
                }
            });
        if snap.playlists.is_empty() {
            add_menu = add_menu.item(MenuItem::new("No playlists yet").disabled(true));
        } else {
            for pl in &snap.playlists {
                let pid = pl.id;
                let mut label = format!("Add to {}", pl.name);
                if let Some(sc) = &pl.scene {
                    label.push_str(&format!("  ({sc})"));
                }
                add_menu =
                    add_menu.item(MenuItem::new(label).on_select(move |s: &mut AppState| {
                        s.open_menu = None;
                        let ids = s.selected_ids();
                        s.send(Command::AddToPlaylist {
                            playlist_id: pid,
                            track_ids: ids,
                        });
                    }));
            }
        }
        bottom = bottom
            .child(add_menu.build(k, &mut layer.borrow_mut()))
            .child(
                Button::new("New group")
                    .variant(ButtonVariant::Outline)
                    .control_size(CS::Small)
                    .icon(&widgets::FOLDER)
                    .on_press(|s: &mut AppState| {
                        s.group_create_open = true;
                        s.group_input = TextEdit::new("");
                        s.group_input.focused = true;
                    })
                    .build(k)
                    .key("sel-new-group"),
            )
            .child(
                Button::new("Delete")
                    .variant(ButtonVariant::Danger)
                    .control_size(CS::Small)
                    .icon(&widgets::TRASH)
                    .help("Remove the selected tracks from the library (files are not touched)")
                    .on_press(|s: &mut AppState| {
                        s.confirm = Some(Confirm::RemoveTracks(s.selected_ids()));
                    })
                    .build(k)
                    .key("sel-delete"),
            );

        root = root.child(
            col()
                .key("selection-footer")
                .w_full()
                .px(Space::MD)
                .py(Space::SM)
                .gap(Space::SM)
                .fill(p.panel_deep)
                .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
                .child(top)
                .child(bottom),
        );
    }

    root.on_background_press(|s: &mut AppState, _tx: &mut Tx| {
        s.library_selection.clear();
        s.library_anchor = None;
        s.selected_pane = PanelId::Library;
    })
    .on_focus_within_change(|s: &mut AppState, within, _tx| {
        if within {
            s.selected_pane = PanelId::Library;
        }
    })
}

/// Appends one section's tracks to `rows`: either a wrapping grid of box cards or list rows.
fn push_tracks(
    rows: El,
    tracks: &[&Track],
    box_view: bool,
    grid_key: String,
    s: &AppState,
    k: &Kit,
    p: &Pal,
) -> El {
    if box_view {
        if tracks.is_empty() {
            return rows;
        }
        let mut grid = row()
            .key(grid_key)
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_start()
            .gap(Space::MD);
        for t in tracks {
            grid = grid.child(track_card(s, t, k, p));
        }
        rows.child(grid)
    } else {
        let mut rows = rows;
        for t in tracks {
            rows = rows.child(track_row(s, t, k, p));
        }
        rows
    }
}

fn group_header(
    s: &AppState,
    g: &Group,
    count: usize,
    k: &Kit,
    p: &Pal,
    layer: &RefCell<Vec<El>>,
) -> El {
    let gid = g.id;
    let collapsed = g.collapsed;
    let renaming = matches!(&s.rename_group, Some((id, _)) if *id == gid);

    let outer = row()
        .key(format!("lib-group-{}", g.id))
        .w_full()
        .min_w(0.0)
        .h(Heights::BUTTON_SM)
        .gap(Space::XS)
        .center_y();

    if renaming {
        let wrap = el()
            .key(format!("group-rename-wrap-{}", g.id))
            .grow(1.0)
            .min_w(0.0)
            .child(
                TextInput::new(&s.rename_group.as_ref().unwrap().1)
                    .label("Group name")
                    .width(None)
                    .on_edit(|s: &mut AppState| &mut s.rename_group.as_mut().unwrap().1)
                    .on_submit(|s: &mut AppState, tx: &mut Tx| commit_rename_group(s, tx))
                    .build(k)
                    .key(format!("group-rename-input-{}", g.id)),
            );
        return outer
            .px(Space::XXS)
            .child(wrap)
            .child(
                icon_btn(&widgets::CHECK, "Save group name")
                    .on_press(commit_rename_group)
                    .build(k)
                    .key(format!("group-rename-save-{}", g.id)),
            )
            .child(
                icon_btn(&widgets::CLOSE, "Cancel rename")
                    .on_press(|s: &mut AppState| s.rename_group = None)
                    .build(k)
                    .key(format!("group-rename-cancel-{}", g.id)),
            );
    }

    let name = g.name.clone();
    let toggle = row()
        .key(format!("lib-group-toggle-{}", g.id))
        .grow(1.0)
        .min_w(0.0)
        .h(Heights::BUTTON_SM)
        .px(Space::XS)
        .gap(Space::XS)
        .center_y()
        .radius(Radius::MD)
        .cursor(Cursor::Pointer)
        .hover(p.hover())
        .press(p.press())
        .role("button")
        .label(format!(
            "{} group {}, {} tracks",
            if collapsed { "Expand" } else { "Collapse" },
            g.name,
            count
        ))
        .on_press(move |s: &mut AppState| {
            s.send(Command::SetGroupCollapsed {
                id: gid,
                collapsed: !collapsed,
            });
        })
        .child(
            icon(
                if collapsed {
                    &widgets::CHEVRON_RIGHT
                } else {
                    &widgets::CHEVRON_DOWN
                },
                11.0,
            )
            .color(p.faint),
        )
        .child(
            text(name.clone())
                .font(k.ty.small_medium)
                .color(p.text)
                .truncate()
                .help(name.clone()),
        )
        .child(pill(format!("{count}"), p.card, p.muted, k.ty.small));

    let menu_key = format!("group-menu-{}", g.id);
    let open = s.is_menu_open(&menu_key);
    let menu_trigger = icon_btn(&widgets::DOTS, "Group actions")
        .expanded(open)
        .on_press({
            let menu_key = menu_key.clone();
            move |s: &mut AppState| super::toggle_menu(s, &menu_key)
        })
        .build(k);
    let real_key = menu_key.clone();
    let menu = Menu::new(menu_key)
        .trigger(menu_trigger)
        .open(open)
        .on_close({
            let key = real_key.clone();
            move |s: &mut AppState| {
                if s.open_menu.as_deref() == Some(key.as_str()) {
                    s.open_menu = None;
                }
            }
        })
        .item(MenuItem::new("Rename").on_select(move |s: &mut AppState| {
            s.open_menu = None;
            let name = s
                .snap()
                .library
                .group(gid)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            s.rename_group = Some((gid, focused_edit(name)));
        }))
        .item(
            MenuItem::new("Delete group")
                .danger(true)
                .on_select(move |s: &mut AppState| {
                    s.open_menu = None;
                    s.confirm = Some(Confirm::DeleteGroup(gid));
                }),
        );
    let menu_el = menu.build(k, &mut layer.borrow_mut());

    outer.child(toggle).child(menu_el)
}

fn ungrouped_header(count: usize, k: &Kit, p: &Pal) -> El {
    row()
        .key("lib-group-ungrouped")
        .w_full()
        .h(Heights::BUTTON_SM)
        .px(Space::XS)
        .gap(Space::XS)
        .center_y()
        .child(el().w(11.0))
        .child(text("Ungrouped").font(k.ty.small_medium).color(p.muted))
        .child(pill(format!("{count}"), p.card, p.muted, k.ty.small))
        .child(el().grow(1.0))
}

fn track_row(s: &AppState, t: &Track, k: &Kit, p: &Pal) -> El {
    let selected = s.library_selection.contains(&t.id);
    let id = t.id;
    let tag = kind_tag(t, k, p);
    let help = track_help(t);
    let label = drag_label(s, selected, &t.title);

    pressable_row(format!("lib-track-{}", t.id), p)
        .h(Heights::ROW)
        .px(Space::SM)
        .gap(Space::SM)
        .center_y()
        .fill(if selected {
            p.selected_fill()
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                p.accent.alpha(0.55)
            } else {
                Color::TRANSPARENT
            },
        )
        .role("option")
        .label(t.title.clone())
        .a11y_selected(selected)
        .help(help)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.selected_pane = PanelId::Library;
            let mods = tx.mods();
            s.select_track(id, mods);
        })
        .on_drag_payload(move |s: &AppState| Some(library_drag(s, id)))
        .drag_preview_label(label)
        .child(cover_el(
            s.cover_for(t.id),
            Heights::COVER_LIST,
            Radius::SM,
            k,
            p,
        ))
        .child(tag)
        .child(
            text(t.title.clone())
                .key("title")
                .font(k.ty.ui)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(
                t.duration_ms
                    .map(format_ms)
                    .unwrap_or_else(|| "--:--".to_string()),
            )
            .key("duration")
            .font(k.ty.small)
            .color(p.muted)
            .w(42.0)
            .nowrap(),
        )
}

fn track_card(s: &AppState, t: &Track, k: &Kit, p: &Pal) -> El {
    let selected = s.library_selection.contains(&t.id);
    let id = t.id;
    let indicator = playing_indicator(s, t, p);
    let tag = kind_tag(t, k, p);
    let help = track_help(t);
    let label = drag_label(s, selected, &t.title);

    let mut meta = row()
        .key(format!("lib-card-meta-{}", t.id))
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .center_y();
    if let Some(ind) = indicator {
        meta = meta.child(ind);
    }
    meta = meta.child(tag).child(el().grow(1.0)).child(
        text(
            t.duration_ms
                .map(format_ms)
                .unwrap_or_else(|| "--:--".to_string()),
        )
        .key("duration")
        .font(k.ty.small)
        .color(p.muted)
        .nowrap(),
    );

    col()
        .key(format!("lib-card-{}", t.id))
        .w(CARD_W)
        .gap(Space::XS)
        .padding(Space::SM)
        .radius(Radius::LG)
        .fill(if selected { p.selected_fill() } else { p.card })
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected {
                p.accent.alpha(0.55)
            } else {
                p.border_soft
            },
        )
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("option")
        .label(t.title.clone())
        .a11y_selected(selected)
        .help(help)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.selected_pane = PanelId::Library;
            let mods = tx.mods();
            s.select_track(id, mods);
        })
        .on_drag_payload(move |s: &AppState| Some(library_drag(s, id)))
        .drag_preview_label(label)
        .child(
            row()
                .key(format!("lib-card-cover-{}", t.id))
                .w_full()
                .justify_center()
                .child(cover_el(
                    s.cover_for(t.id),
                    Heights::COVER_GRID,
                    Radius::MD,
                    k,
                    p,
                )),
        )
        .child(
            text(t.title.clone())
                .key("title")
                .font(k.ty.ui_medium)
                .color(p.text)
                .w_full()
                .min_w(0.0)
                .max_lines(2)
                .help(t.title.clone()),
        )
        .child(meta)
}
