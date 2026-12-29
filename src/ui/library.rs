//! Library panel: search, filters, Discord-style collapsible groups, multi-select rows/cards,
//! footer actions (add to playlist / new group / delete) and inline URL + group inputs.

use std::cell::RefCell;
use std::collections::BTreeSet;

use rune::{
    col, el, icon, row, text, Cursor, DragPayload, El, FileDialogOptions, Mods, ScrollSpec,
    TextEdit, Tx,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize as CS, Kit, Menu, MenuItem, Select, SelectAppearance,
    SelectOption, TextInput,
};

use super::theme::{Heights, ItemMetrics, Pal, Radius, Space, Widths};
use super::track_widgets::{cover_block, kind_tag, meta_row, track_surface, ItemCtx};
use super::widgets::{self, *};
use super::{
    note_cover_visible, panel_header, playlist_is_excluded, selected_playlist, toast_error,
    toast_info, toast_warn, toggle_select, AppState, Confirm, CoverPanel, LibraryFilter, PanelId,
};
use crate::api::{
    Command, Group, GroupId, ItemView, PlayState, Playlist, PreviewView, Settings, Track, TrackId,
};
use crate::core::library::SUPPORTED_EXTENSIONS;
use rune_kit::ScrollBar as _;

/// Playlists offered in the Library's "Add to…" menu: every saved playlist whose scene is
/// not excluded (excluded scenes stay out of the main interface).
fn add_menu_playlists<'a>(settings: &Settings, playlists: &'a [Playlist]) -> Vec<&'a Playlist> {
    playlists
        .iter()
        .filter(|pl| !playlist_is_excluded(settings, pl))
        .collect()
}

/// Disabled placeholder shown when the Library "Add to…" menu has no visible entries: say
/// when playlists exist but every scene playlist is hidden by scene exclusions.
fn add_menu_placeholder(
    all_playlists: &[Playlist],
    visible_playlists: &[&Playlist],
) -> &'static str {
    if visible_playlists.is_empty() && !all_playlists.is_empty() {
        "No visible scene playlists"
    } else {
        "No playlists yet"
    }
}

/// Payload of an in-app drag from the Library panel (a track row/card or the current
/// selection) so the Scene Playlist panel can add those tracks on drop.
#[derive(Clone, Debug)]
pub struct LibraryDrag {
    pub track_ids: Vec<TrackId>,
}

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

/// Command for a plain (unmodified) Library selection of `id`: choosing the track that is
/// already previewing stops its preview; choosing any other track starts previewing it.
pub(super) fn preview_command_on_select(preview: &PreviewView, id: TrackId) -> Command {
    if preview.state == PlayState::Playing && preview.track_id == Some(id) {
        Command::StopPreview
    } else {
        Command::PreviewTrack(id)
    }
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
    /// A plain selection also previews the track (or stops it when it is already previewing);
    /// Ctrl/Cmd/Shift selections change selection only and never start or stop a preview.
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
            let cmd = preview_command_on_select(&self.snap().preview, id);
            self.send(cmd);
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
    s.send(Command::CreateGroup {
        name,
        track_ids: ids,
    });
    s.group_create_open = false;
    s.group_input = TextEdit::new("");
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
            toast_info(s, tx, format!("Importing {}\u{2026}", plural(n, "file")));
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
            toast_info(
                s,
                tx,
                format!("Importing from {}\u{2026}", plural(n, "folder")),
            );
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
        plural(s.library_selection.len(), "track")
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

/// `true` when this track is the one currently playing (or held paused) in the transport.
fn is_playing(s: &AppState, id: TrackId) -> bool {
    let pb = &s.snap().playback;
    pb.track_id == Some(id) && pb.state != PlayState::Stopped
}

/// Assistive-technology label for a track row/card: appends `(playing)` so screen readers
/// announce the currently playing track alongside its selection state.
pub(super) fn a11y_playing_label(title: &str, playing: bool) -> String {
    if playing {
        format!("{title} (playing)")
    } else {
        title.to_string()
    }
}

pub fn panel(s: &AppState, k: &Kit, p: &Pal, layer: &RefCell<Vec<El>>) -> El {
    let snap = s.snap();
    let lib = &snap.library;
    let scene_pl = selected_playlist(s);
    let box_view = s.settings().library_view == ItemView::Box;
    let m = ItemMetrics::new(s.settings().item_scale.factor());
    let ctx = ItemCtx { k, p, m: &m };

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
    let stale_group_filter =
        matches!(s.library_filter, LibraryFilter::Group(gid) if lib.group(gid).is_none());
    let empty_library = lib.tracks.is_empty() && !searching;
    let no_sections = sections.is_empty();

    if empty_library || (!searching && (stale_group_filter || no_sections)) {
        let (title, body) = if empty_library {
            (
                "Your library is empty",
                "Import local audio files or add a YouTube video / playlist URL above. Groups appear in the Library panel; each OBS scene's playlist appears in the Scene Playlist panel.",
            )
        } else if stale_group_filter {
            (
                "Nothing to show here",
                "The selected group no longer exists. Choose another filter in Show above.",
            )
        } else {
            (
                "Nothing to show here",
                "There are no tracks for this filter. Choose another filter in Show above.",
            )
        };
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
                .child(text(title).font(k.ty.ui_medium).color(p.text))
                .child(text(body).font(k.ty.small).color(p.muted).wrap()),
        );
    } else {
        let mut rows = col()
            .key("library-rows")
            .w_full()
            .min_w(0.0)
            .gap(m.size(Space::XXS));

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
                            &ctx,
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
                    if sec.tracks.is_empty() && !searching {
                        rows = rows.child(
                            text("No ungrouped tracks \u{2014} every track is in a group.")
                                .key("ungrouped-empty")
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
                        "library-grid-ungrouped".to_string(),
                        s,
                        &ctx,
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
        let visible_playlists = add_menu_playlists(s.settings(), &snap.playlists);
        if visible_playlists.is_empty() {
            let placeholder = add_menu_placeholder(&snap.playlists, &visible_playlists);
            add_menu = add_menu.item(MenuItem::new(placeholder).disabled(true));
        } else {
            for pl in visible_playlists {
                let pid = pl.id;
                add_menu = add_menu.item(MenuItem::new(format!("Add to {}", pl.name)).on_select(
                    move |s: &mut AppState| {
                        s.open_menu = None;
                        let ids = s.selected_ids();
                        s.send(Command::AddToPlaylist {
                            playlist_id: pid,
                            track_ids: ids,
                        });
                    },
                ));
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
        if s.snap().preview.state != PlayState::Stopped {
            s.send(Command::StopPreview);
        }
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
    ctx: &ItemCtx,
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
            .gap(ctx.m.gap);
        for t in tracks {
            grid = grid.child(track_card(s, t, ctx));
        }
        rows.child(grid)
    } else {
        let mut rows = rows;
        for t in tracks {
            rows = rows.child(track_row(s, t, ctx));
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
        .focusable(true)
        .role("button")
        .label(format!(
            "{} group {}, {}",
            if collapsed { "Expand" } else { "Collapse" },
            g.name,
            plural(count, "track")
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
    let toggle = key_activate(toggle, move |s: &mut AppState, _tx: &mut Tx| {
        s.send(Command::SetGroupCollapsed {
            id: gid,
            collapsed: !collapsed,
        });
    });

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
        .child(el().w(Widths::GROUP_INDENT))
        .child(text("Ungrouped").font(k.ty.small_medium).color(p.muted))
        .child(pill(format!("{count}"), p.card, p.muted, k.ty.small))
        .child(el().grow(1.0))
}

fn track_row(s: &AppState, t: &Track, ctx: &ItemCtx) -> El {
    let (k, p, m) = (ctx.k, ctx.p, ctx.m);
    let selected = s.library_selection.contains(&t.id);
    let id = t.id;
    let playing = is_playing(s, id);
    let tag = kind_tag(
        t.is_youtube(),
        false,
        p,
        m.text(k.ty.small_medium),
        m.pill_height,
    );
    let help = track_help(t);
    let label = drag_label(s, selected, &t.title);
    let (fill, border_w, border) = track_surface(selected, playing, false, p);
    let title = t.title.clone();
    let a11y_label = a11y_playing_label(&title, playing);
    let duration = t
        .duration_ms
        .map(format_ms)
        .unwrap_or_else(|| "--:--".to_string());

    let row_el = pressable_row(format!("lib-track-{}", t.id), p)
        .h(m.row_height)
        .px(m.gap)
        .gap(m.gap)
        .center_y()
        .fill(fill)
        .border(border_w, border)
        .role("option")
        .label(a11y_label)
        .a11y_selected(selected)
        .help(help)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.selected_pane = PanelId::Library;
            let mods = tx.mods();
            s.select_track(id, mods);
        })
        .on_drag_payload(move |s: &AppState| Some(library_drag(s, id)))
        .drag_preview_label(label)
        .on_visible(move |s: &mut AppState, visible, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Library, id, visible, tx);
        })
        .on_unmount(move |s: &mut AppState, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Library, id, false, tx);
        })
        .child(cover_el(s.cover_for(t.id), m.cover_list, Radius::SM, p))
        .child(tag)
        .child(
            text(title)
                .key("title")
                .font(m.text(k.ty.ui))
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(duration)
                .key("duration")
                .font(m.text(k.ty.small))
                .color(p.muted)
                .w(m.duration_width)
                .nowrap(),
        );
    key_activate(row_el, move |s: &mut AppState, tx: &mut Tx| {
        s.selected_pane = PanelId::Library;
        let mods = tx.mods();
        s.select_track(id, mods);
    })
}

fn track_card(s: &AppState, t: &Track, ctx: &ItemCtx) -> El {
    let (k, p, m) = (ctx.k, ctx.p, ctx.m);
    let selected = s.library_selection.contains(&t.id);
    let id = t.id;
    let playing = is_playing(s, id);
    let tag = kind_tag(
        t.is_youtube(),
        false,
        p,
        m.text(k.ty.small_medium),
        m.pill_height,
    );
    let help = track_help(t);
    let label = drag_label(s, selected, &t.title);
    let (fill, border_w, border) = track_surface(selected, playing, true, p);
    let duration = t
        .duration_ms
        .map(format_ms)
        .unwrap_or_else(|| "--:--".to_string());
    let meta = meta_row(
        format!("lib-card-meta-{}", t.id),
        tag,
        &duration,
        m.text(k.ty.small),
        p,
        m.inner_gap,
    );
    let title = t.title.clone();
    let a11y_label = a11y_playing_label(&title, playing);

    let card = col()
        .key(format!("lib-card-{}", t.id))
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
        .help(help)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.selected_pane = PanelId::Library;
            let mods = tx.mods();
            s.select_track(id, mods);
        })
        .on_drag_payload(move |s: &AppState| Some(library_drag(s, id)))
        .drag_preview_label(label)
        .on_visible(move |s: &mut AppState, visible, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Library, id, visible, tx);
        })
        .on_unmount(move |s: &mut AppState, tx: &mut Tx| {
            note_cover_visible(s, CoverPanel::Library, id, false, tx);
        })
        .child(
            cover_block(s.cover_for(t.id), m.cover_grid, Radius::MD, p)
                .key(format!("lib-card-cover-{}", t.id)),
        )
        .child(
            col()
                .key(format!("lib-card-title-{}", t.id))
                .w_full()
                .min_w(0.0)
                .h(m.title_height)
                .child(
                    text(title.clone())
                        .key("title")
                        .font(m.text(k.ty.ui_medium))
                        .color(p.text)
                        .w_full()
                        .min_w(0.0)
                        .max_lines(2)
                        .help(title),
                ),
        )
        .child(meta);
    key_activate(card, move |s: &mut AppState, tx: &mut Tx| {
        s.selected_pane = PanelId::Library;
        let mods = tx.mods();
        s.select_track(id, mods);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a11y_label_announces_playing_only_when_playing() {
        assert_eq!(a11y_playing_label("Neon Skyline", false), "Neon Skyline");
        assert_eq!(
            a11y_playing_label("Neon Skyline", true),
            "Neon Skyline (playing)"
        );
    }

    #[test]
    fn add_menu_skips_excluded_scene_playlists() {
        let pl = |id: u64, scene: Option<&str>| Playlist {
            id,
            name: scene.unwrap_or("Unnamed").to_string(),
            scene: scene.map(str::to_string),
            mode: Default::default(),
            on_enter: Default::default(),
            items: Vec::new(),
            paused: false,
        };
        let playlists = vec![
            pl(1, Some("Scene 1")),
            pl(2, Some("Scene 2")),
            pl(3, Some("Scene 3")),
            pl(4, None),
        ];
        let settings = Settings {
            source_excluded_scenes: vec!["Scene 2".into()],
            ..Settings::default()
        };
        let ids: Vec<u64> = add_menu_playlists(&settings, &playlists)
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, vec![1, 3, 4]);
        // Exclusion is exact and case-sensitive.
        let lower = Settings {
            source_excluded_scenes: vec!["scene 2".into()],
            ..Settings::default()
        };
        assert_eq!(add_menu_playlists(&lower, &playlists).len(), 4);
        // Every scene-bearing playlist excluded -> only unbound test data remains (real
        // normalized data has no unbound playlists, so the caller shows the placeholder).
        let all = Settings {
            source_excluded_scenes: vec!["Scene 1".into(), "Scene 2".into(), "Scene 3".into()],
            ..Settings::default()
        };
        let remaining: Vec<u64> = add_menu_playlists(&all, &playlists)
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(remaining, vec![4]);

        // Placeholder copy distinguishes truly no playlists from all hidden by exclusions.
        assert_eq!(add_menu_placeholder(&[], &[]), "No playlists yet");
        let scene_playlists = vec![pl(1, Some("Scene 1"))];
        let all_excluded = Settings {
            source_excluded_scenes: vec!["Scene 1".into()],
            ..Settings::default()
        };
        let visible = add_menu_playlists(&all_excluded, &scene_playlists);
        assert!(visible.is_empty());
        assert_eq!(
            add_menu_placeholder(&scene_playlists, &visible),
            "No visible scene playlists"
        );
    }

    #[test]
    fn preview_command_toggles_only_the_currently_playing_track() {
        let stopped = PreviewView {
            track_id: None,
            title: String::new(),
            state: PlayState::Stopped,
        };
        assert!(matches!(
            preview_command_on_select(&stopped, 4),
            Command::PreviewTrack(4)
        ));
        let playing = PreviewView {
            track_id: Some(4),
            title: "Track".into(),
            state: PlayState::Playing,
        };
        assert!(matches!(
            preview_command_on_select(&playing, 4),
            Command::StopPreview
        ));
        assert!(matches!(
            preview_command_on_select(&playing, 5),
            Command::PreviewTrack(5)
        ));
        // A preview held paused is not Playing, so a plain select restarts it.
        let paused = PreviewView {
            track_id: Some(4),
            title: "Track".into(),
            state: PlayState::Paused,
        };
        assert!(matches!(
            preview_command_on_select(&paused, 4),
            Command::PreviewTrack(4)
        ));
    }
}
