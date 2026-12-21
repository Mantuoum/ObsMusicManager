//! Obs Music Manager's Rune UI.
//!
//! The UI is a pure projection of `CoreHandle::snapshot()`: every control sends a
//! `api::Command` through `CoreHandle::send` and nothing in this module touches audio, OBS,
//! network or library files directly (the one exception the spec allows is
//! `audio::list_output_devices()` for the Settings device picker, run on a worker thread).
//!
//! Theme application is documented in [`theme`]. Dock layout persistence lives in
//! `config/dock_layout.json` (see [`default_dock`] / [`AppState::save_layout`]).

mod bars;
mod help;
mod library;
mod playlist;
mod scenes;
mod settings;
mod theme;
mod widgets;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::{
    col, el, icon, row, text, App, AppHandle, AppSpec, CloseResponse, Cursor, Cx, DragPayload, El,
    Key, KeyEvent, MediaKey, Pixels, TextEdit, Titlebar, Tray, TrayEvent, TrayIcon, TrayItem,
    TraySpec, Tx, WindowOptions,
};
use rune_kit::shell::{
    Dock, DockDropTarget, DockEdge, DockLayout, DockOutcome, WindowTitlebar,
    DEFAULT_LEAF_SPLIT_RATIO,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, Menu, MenuItem};

use crate::api::{
    Command, CoverImage, GroupId, ItemView, Playlist, PlaylistId, Settings, Snapshot, TrackId,
    YtdlpInstallState, YtdlpInstallView,
};
use crate::audio::AudioDevice;
use crate::core::CoreHandle;

use theme::{Heights, Pal, Radius, Space};
use widgets::*;

/// Height of the in-app title bar (matches `App::titlebar(Titlebar::new(...))`).
pub const TOP_BAR_H: f32 = Heights::TOP_BAR;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelId {
    Library,
    Playlist,
    Scenes,
}

impl PanelId {
    pub fn slug(self) -> &'static str {
        match self {
            PanelId::Library => "library",
            PanelId::Playlist => "playlist",
            PanelId::Scenes => "scenes",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Main,
    Settings,
    Help,
    Shortcuts,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsTab {
    Obs,
    Audio,
    Playback,
    Youtube,
    Appearance,
    About,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LibraryFilter {
    All,
    Group(GroupId),
    Ungrouped,
}

impl LibraryFilter {
    pub fn id(self) -> String {
        match self {
            LibraryFilter::All => "all".into(),
            LibraryFilter::Group(g) => format!("g{g}"),
            LibraryFilter::Ungrouped => "ungrouped".into(),
        }
    }

    pub fn from_id(id: &str) -> Self {
        if id == "ungrouped" {
            LibraryFilter::Ungrouped
        } else if let Some(rest) = id.strip_prefix('g') {
            rest.parse::<GroupId>()
                .map(LibraryFilter::Group)
                .unwrap_or(LibraryFilter::All)
        } else {
            LibraryFilter::All
        }
    }
}

#[derive(Clone, Debug)]
pub enum DeviceList {
    Unloaded,
    Loading,
    Loaded(Vec<AudioDevice>),
    Error(String),
}

/// Pending destructive action confirmed through a kit `Dialog`.
#[derive(Clone, Debug)]
pub enum Confirm {
    RemoveTracks(Vec<TrackId>),
    DeleteGroup(GroupId),
}

pub struct AppState {
    pub handle: CoreHandle,
    pub app: AppHandle<AppState>,
    pub last_snapshot: Arc<Snapshot>,
    pub screen: Screen,
    pub settings_tab: SettingsTab,
    pub selected_scene: Option<String>,
    pub library_search: TextEdit,
    pub scene_search: TextEdit,
    pub library_selection: BTreeSet<TrackId>,
    pub library_anchor: Option<TrackId>,
    pub library_filter: LibraryFilter,
    pub url_input_open: bool,
    pub url_input: TextEdit,
    pub group_create_open: bool,
    pub group_input: TextEdit,
    pub rename_group: Option<(GroupId, TextEdit)>,
    pub rename_playlist: Option<TextEdit>,
    /// Key of the currently open rune-kit `Menu` (dropdown or row actions).
    pub open_menu: Option<String>,
    /// Key of the currently open rune-kit `Select` listbox.
    pub open_select: Option<String>,
    pub confirm: Option<Confirm>,
    pub log_open: bool,
    pub toast: Option<(String, f64)>,
    pub devices: DeviceList,
    pub device_seq: u64,
    pub theme_name: String,
    /// Theme chosen in the UI and sent to the core, not yet reflected by a snapshot.
    pub pending_theme: Option<String>,
    pub pal: Pal,
    pub kit: Kit,
    pub dock: DockLayout<PanelId>,
    // Settings drafts (text inputs apply on Enter / Save; toggles and pickers apply at once).
    pub obs_host: TextEdit,
    pub obs_port: TextEdit,
    pub obs_password: TextEdit,
    pub obs_source: TextEdit,
    pub ytdlp: TextEdit,
    /// Seek slider position in milliseconds while the user is dragging it.
    pub scrubbing_ms: Option<u64>,
    /// Volume slider position while the user is dragging it.
    pub volume_drag: Option<f32>,
    /// Scene-transition slider value while the user is dragging it in Settings → Playback.
    pub transition_ms_drag: Option<u32>,
    /// The pane selected for `~` maximize/restore (accent outline + header highlight).
    pub selected_pane: PanelId,
    /// Decoded cover images converted to GPU-ready pixels, keyed by track id (bounded cache).
    pub cover_pixels: HashMap<TrackId, Pixels>,
    /// Tracks whose cover has already been requested from the core (bounded; no re-requests).
    pub cover_requested: BTreeSet<TrackId>,
    /// Headless snapshot fixture (`--scene demo*`): keeps the demo `Snapshot` instead of
    /// following `CoreHandle::snapshot()`. Always `false` in normal runs.
    pub demo_frozen: bool,
    /// Tray / background runtime shared with the tray callback. `None` in headless runs.
    pub tray: Option<Arc<TrayShared>>,
}

impl AppState {
    fn new(handle: CoreHandle, app: AppHandle<AppState>, tray: Option<Arc<TrayShared>>) -> Self {
        let last_snapshot = handle.snapshot();
        let theme_name = last_snapshot.settings.theme.trim().to_lowercase();
        let pal = theme::palette(&theme_name);
        let kit = theme::make_kit(&pal);
        let mut s = AppState {
            handle,
            app,
            last_snapshot,
            screen: Screen::Main,
            settings_tab: SettingsTab::Obs,
            selected_scene: None,
            library_search: TextEdit::new(""),
            scene_search: TextEdit::new(""),
            library_selection: BTreeSet::new(),
            library_anchor: None,
            library_filter: LibraryFilter::All,
            url_input_open: false,
            url_input: TextEdit::new(""),
            group_create_open: false,
            group_input: TextEdit::new(""),
            rename_group: None,
            rename_playlist: None,
            open_menu: None,
            open_select: None,
            confirm: None,
            log_open: false,
            toast: None,
            devices: DeviceList::Unloaded,
            device_seq: 0,
            theme_name: theme_name.clone(),
            pending_theme: None,
            pal,
            kit,
            dock: load_dock(),
            obs_host: TextEdit::new(""),
            obs_port: TextEdit::new(""),
            obs_password: TextEdit::new(""),
            obs_source: TextEdit::new(""),
            ytdlp: TextEdit::new(""),
            scrubbing_ms: None,
            volume_drag: None,
            transition_ms_drag: None,
            selected_pane: PanelId::Playlist,
            cover_pixels: HashMap::new(),
            cover_requested: BTreeSet::new(),
            demo_frozen: false,
            tray,
        };
        fix_selected_scene(&mut s);
        sync_drafts(&mut s);
        s
    }

    pub fn snap(&self) -> &Snapshot {
        &self.last_snapshot
    }

    pub fn send(&self, cmd: Command) {
        self.handle.send(cmd);
    }

    /// Clones the current settings, applies `f`, normalizes and sends `UpdateSettings`.
    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        let mut st = self.last_snapshot.settings.clone();
        f(&mut st);
        st.normalize();
        self.send(Command::UpdateSettings(Box::new(st)));
    }

    /// Inline library selection in display order (used for Add-to-playlist and CreateGroup).
    pub fn selected_ids(&self) -> Vec<TrackId> {
        self.library_selection.iter().copied().collect()
    }

    pub fn save_layout(&self) {
        let Ok(json) = serde_json::to_string_pretty(&self.dock) else {
            return;
        };
        let path = layout_path();
        std::thread::spawn(move || {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, json);
        });
    }

    pub fn is_menu_open(&self, key: &str) -> bool {
        self.open_menu.as_deref() == Some(key)
    }

    pub fn is_select_open(&self, key: &str) -> bool {
        self.open_select.as_deref() == Some(key)
    }

    /// Decoded cover pixels for `id`, if already received from the core and converted.
    pub(super) fn cover_for(&self, id: TrackId) -> Option<&Pixels> {
        self.cover_pixels.get(&id)
    }
}

pub fn layout_path() -> std::path::PathBuf {
    crate::storage::config_dir().join("dock_layout.json")
}

/// Environment variable selecting the default dock layout preset (`v1`..`v4`, default `v2`).
pub const LAYOUT_ENV: &str = "OMM_UI_LAYOUT";

/// Stable app id for the single-instance lock and tray (reverse-DNS style).
const APP_ID: &str = "dev.obsmm.obsmusicmanager";

/// The four dock workspace presets the user can choose between (see [`default_dock_for`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LayoutPreset {
    /// V1 — Sketch: Library 28% | Scene Playlist 40% | Scenes 32%.
    V1,
    /// V2 — Scenes first: Scenes 22% | Scene Playlist 46% | Library 32%.
    V2,
    /// V3 — Playlist workbench: Library 36% | (Scene Playlist 62% above Scenes 38%).
    V3,
    /// V4 — Playlist focus: Scene Playlist 56% | (Library 58% above Scenes 42%).
    V4,
}

impl LayoutPreset {
    /// Preset used when `OMM_UI_LAYOUT` is unset or unknown (picked by the user 2026-12-21).
    pub const DEFAULT: LayoutPreset = LayoutPreset::V2;

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "v1" => LayoutPreset::V1,
            "v3" => LayoutPreset::V3,
            "v4" => LayoutPreset::V4,
            _ => LayoutPreset::DEFAULT,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            LayoutPreset::V1 => "v1",
            LayoutPreset::V2 => "v2",
            LayoutPreset::V3 => "v3",
            LayoutPreset::V4 => "v4",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LayoutPreset::V1 => "V1 — Sketch",
            LayoutPreset::V2 => "V2 — Scenes first",
            LayoutPreset::V3 => "V3 — Playlist workbench",
            LayoutPreset::V4 => "V4 — Playlist focus",
        }
    }
}

/// The preset selected by `OMM_UI_LAYOUT` (selected by default: `v2`, Scenes first).
pub fn active_layout_preset() -> LayoutPreset {
    LayoutPreset::parse(&std::env::var(LAYOUT_ENV).unwrap_or_default())
}

/// Default dock layout for a preset name (`"v1"`..`"v4"`, unknown = the default `v2`).
///
/// Every variant uses all three panels and the transport/status bars stay fixed below the dock
/// workspace; only the split tree inside the workspace differs.
pub fn default_dock_for(variant: &str) -> DockLayout<PanelId> {
    match LayoutPreset::parse(variant) {
        LayoutPreset::V1 => {
            // V1 — Sketch: Library 28% | Scene Playlist 40% | Scenes 32%.
            let mut l = DockLayout::single(PanelId::Library);
            // Library gets 28%; the rest (Playlist + Scenes) gets 72%.
            let _ = l.dock_at_leaf(PanelId::Playlist, &PanelId::Library, DockEdge::Right, 0.72);
            // Scenes takes 32% of the whole => 0.32 / 0.72 of the right-hand split.
            let _ = l.dock_at_leaf(
                PanelId::Scenes,
                &PanelId::Playlist,
                DockEdge::Right,
                0.32 / 0.72,
            );
            l
        }
        LayoutPreset::V2 => {
            // V2 — Scenes first, left to right: Scenes 22% | Scene Playlist 46% | Library 32%.
            let mut l = DockLayout::single(PanelId::Scenes);
            // Scenes gets 22%; the rest (Playlist + Library) gets 78%.
            let _ = l.dock_at_leaf(PanelId::Playlist, &PanelId::Scenes, DockEdge::Right, 0.78);
            // Library takes 32% of the whole => 0.32 / 0.78 of the right-hand split.
            let _ = l.dock_at_leaf(
                PanelId::Library,
                &PanelId::Playlist,
                DockEdge::Right,
                0.32 / 0.78,
            );
            l
        }
        LayoutPreset::V3 => {
            // V3 — Playlist workbench: Library 36% on the left; right 64% stacks Scene Playlist
            // 62% above Scenes 38%.
            let mut l = DockLayout::single(PanelId::Library);
            let _ = l.dock_at_leaf(PanelId::Playlist, &PanelId::Library, DockEdge::Right, 0.64);
            let _ = l.dock_at_leaf(PanelId::Scenes, &PanelId::Playlist, DockEdge::Bottom, 0.38);
            l
        }
        LayoutPreset::V4 => {
            // V4 — Playlist focus: Scene Playlist 56% on the left; right 44% stacks Library 58%
            // above Scenes 42%.
            let mut l = DockLayout::single(PanelId::Playlist);
            let _ = l.dock_at_leaf(PanelId::Library, &PanelId::Playlist, DockEdge::Right, 0.44);
            let _ = l.dock_at_leaf(PanelId::Scenes, &PanelId::Library, DockEdge::Bottom, 0.42);
            l
        }
    }
}

/// Default dock workspace for the active `OMM_UI_LAYOUT` preset (unknown/unset = V1).
pub fn default_dock() -> DockLayout<PanelId> {
    default_dock_for(active_layout_preset().id())
}

fn load_dock() -> DockLayout<PanelId> {
    let fallback = default_dock();
    let Ok(text) = std::fs::read_to_string(layout_path()) else {
        return fallback;
    };
    let text = text.trim_start_matches('\u{feff}');
    let Ok(mut layout) = serde_json::from_str::<DockLayout<PanelId>>(text) else {
        return fallback;
    };
    layout.sanitize();
    let panes = layout.panes();
    let complete = [PanelId::Library, PanelId::Playlist, PanelId::Scenes]
        .iter()
        .all(|id| panes.contains(&id));
    if complete {
        layout
    } else {
        fallback
    }
}

pub fn reset_docks(s: &mut AppState) {
    s.dock = default_dock();
    s.open_menu = None;
    // Remove the saved layout so the next launch starts from the default again.
    let path = layout_path();
    std::thread::spawn(move || {
        let _ = std::fs::remove_file(path);
    });
}

fn toggle_pane_maximize(s: &mut AppState, id: PanelId) {
    if s.dock.is_maximized(&id) {
        s.dock.restore();
    } else {
        s.dock.maximize(id);
    }
    s.save_layout();
}

/// Selects the pane used by `~` (maximize/restore) and the header highlight.
pub(super) fn select_pane(s: &mut AppState, id: PanelId) {
    if s.selected_pane != id {
        s.selected_pane = id;
    }
}

/// Wraps a panel root so clicking anywhere inside it (or moving keyboard focus into it)
/// selects the pane. Uses `on_background_press`, which coexists with inner interactive
/// controls; the pane under the pointer is the innermost accepting element.
pub(super) fn mark_pane(el: El, id: PanelId) -> El {
    el.on_background_press(move |s: &mut AppState, _tx: &mut Tx| select_pane(s, id))
        .on_focus_within_change(move |s: &mut AppState, within, _tx| {
            if within {
                select_pane(s, id);
            }
        })
}

/// True while any inline text edit has focus (or an inline rename is open), so single-key
/// shortcuts such as Space and `~` do not fire while the user is typing.
pub(super) fn text_editing(s: &AppState) -> bool {
    s.library_search.focused
        || s.scene_search.focused
        || (s.url_input_open && s.url_input.focused)
        || (s.group_create_open && s.group_input.focused)
        || s.rename_group.is_some()
        || s.rename_playlist.is_some()
        || s.obs_host.focused
        || s.obs_port.focused
        || s.obs_password.focused
        || s.obs_source.focused
        || s.ytdlp.focused
}

/// True while a menu, dropdown, confirmation dialog or the log dialog covers the main screen.
fn overlays_open(s: &AppState) -> bool {
    s.open_menu.is_some() || s.open_select.is_some() || s.confirm.is_some() || s.log_open
}

/// Shared pane header: drag handle (redock by dragging), title and count pill. Pressing it
/// selects the pane; the selected pane shows an accent grip/title and a 2px accent bottom edge.
pub(super) fn panel_header(
    s: &AppState,
    id: PanelId,
    title: &str,
    count: Option<String>,
    k: &Kit,
    p: &Pal,
) -> El {
    let selected = s.selected_pane == id;
    let slug = id.slug();
    let mut drag_area = row()
        .key(format!("pane-drag-{slug}"))
        .gap(Space::SM)
        .center_y()
        .grow(1.0)
        .min_w(0.0)
        .cursor(Cursor::Pointer)
        .help("Click to select, drag to redock this pane")
        .on_press(move |s: &mut AppState| select_pane(s, id))
        .on_drag_payload(move |_: &AppState| Some(DragPayload::new(id)))
        .child(icon(&widgets::GRIP, 12.0).color(if selected { p.accent } else { p.faint }))
        .child(
            text(title.to_string())
                .key(format!("pane-title-{slug}"))
                .font(k.ty.small_medium)
                .color(if selected { p.accent_text() } else { p.muted })
                .nowrap(),
        );
    if let Some(c) = count {
        drag_area = drag_area.child(pill(c, p.card, p.muted, k.ty.small));
    }
    row()
        .key(format!("header-{slug}"))
        .w_full()
        .h(Heights::PANEL_HEADER)
        .px(Space::MD)
        .gap(Space::XS)
        .center_y()
        .fill(if selected { p.panel } else { p.panel_deep })
        .border_sides(
            [0.0, 0.0, if selected { 2.0 } else { 1.0 }, 0.0],
            if selected { p.accent } else { p.border_soft },
        )
        .child(drag_area)
}

pub(super) fn apply_theme(s: &mut AppState, name: &str) {
    let name = name.trim().to_ascii_lowercase();
    let pal = theme::palette(&name);
    s.kit = theme::make_kit(&pal);
    s.pal = pal;
    s.theme_name = name;
}

fn fix_selected_scene(s: &mut AppState) {
    let snap = &s.last_snapshot;
    let valid = s
        .selected_scene
        .as_ref()
        .is_some_and(|sc| snap.obs.scenes.iter().any(|x| x == sc));
    if !valid {
        s.selected_scene = snap
            .obs
            .current_scene
            .clone()
            .filter(|c| snap.obs.scenes.iter().any(|x| x == c))
            .or_else(|| snap.obs.scenes.first().cloned());
    }
}

fn sync_drafts(s: &mut AppState) {
    let st = s.last_snapshot.settings.clone();
    if !s.obs_host.focused && s.obs_host.text != st.obs_host {
        s.obs_host = TextEdit::new(st.obs_host.clone());
    }
    let port = st.obs_port.to_string();
    if !s.obs_port.focused && s.obs_port.text != port {
        s.obs_port = TextEdit::new(port);
    }
    if !s.obs_password.focused && s.obs_password.text != st.obs_password {
        s.obs_password = TextEdit::new(st.obs_password.clone());
    }
    if !s.obs_source.focused && s.obs_source.text != st.obs_source_name {
        s.obs_source = TextEdit::new(st.obs_source_name.clone());
    }
    if !s.ytdlp.focused && s.ytdlp.text != st.ytdlp_path {
        s.ytdlp = TextEdit::new(st.ytdlp_path.clone());
    }
}

pub fn toast(s: &mut AppState, tx: &mut Tx, msg: impl Into<String>) {
    s.toast = Some((msg.into(), tx.clock() + 3.2));
}

pub fn toggle_menu(s: &mut AppState, key: &str) {
    if s.open_menu.as_deref() == Some(key) {
        s.open_menu = None;
    } else {
        s.open_menu = Some(key.to_string());
        s.open_select = None;
    }
}

pub fn toggle_select(s: &mut AppState, key: &str) {
    if s.open_select.as_deref() == Some(key) {
        s.open_select = None;
    } else {
        s.open_select = Some(key.to_string());
        s.open_menu = None;
    }
}

pub fn close_overlays(s: &mut AppState) {
    s.open_menu = None;
    s.open_select = None;
}

/// Playlist bound to `scene`, if any.
pub fn playlist_for_scene<'a>(snap: &'a Snapshot, scene: Option<&str>) -> Option<&'a Playlist> {
    let scene = scene?;
    snap.playlists
        .iter()
        .find(|p| p.scene.as_deref() == Some(scene))
}

pub fn playlist_by_id(snap: &Snapshot, id: PlaylistId) -> Option<&Playlist> {
    snap.playlists.iter().find(|p| p.id == id)
}

/// The playlist currently driving playback (or bound to the live scene when stopped).
pub fn active_playlist_id(snap: &Snapshot) -> Option<PlaylistId> {
    snap.playback.playlist_id.or_else(|| {
        let scene = snap.obs.current_scene.as_deref()?;
        playlist_for_scene(snap, Some(scene)).map(|p| p.id)
    })
}

// ---------------------------------------------------------------------------------------------
// App wiring
// ---------------------------------------------------------------------------------------------

/// Headless fixture: freeze the UI on `Snapshot::demo()` (ignores the live core).
fn load_demo(s: &mut AppState) {
    s.demo_frozen = true;
    s.last_snapshot = Arc::new(Snapshot::demo());
    let theme = s.last_snapshot.settings.theme.clone();
    apply_theme(s, &theme);
    fix_selected_scene(s);
    sync_drafts(s);
    sync_covers(s);
}

fn scene_demo(s: &mut AppState) {
    load_demo(s);
}

/// Synthetic 96×96 RGBA cover for demo snapshots: a two-colour diagonal gradient with a
/// contrasting diagonal band, distinct per track id (so headless Box/List views can prove
/// real decoded `Pixels` render).
fn demo_cover(id: TrackId) -> Arc<CoverImage> {
    const SIZE: u32 = 96;
    const HUES: [([u8; 3], [u8; 3]); 8] = [
        ([31, 90, 200], [160, 140, 255]),
        ([0, 140, 160], [120, 240, 170]),
        ([210, 70, 90], [250, 190, 90]),
        ([70, 100, 220], [130, 220, 245]),
        ([150, 80, 200], [240, 150, 200]),
        ([190, 130, 40], [245, 220, 120]),
        ([40, 120, 80], [170, 220, 110]),
        ([95, 100, 135], [220, 210, 240]),
    ];
    let (a, b) = HUES[(id as usize).wrapping_sub(1) % HUES.len()];
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let t = (x + y) as f32 / (2.0 * (SIZE - 1) as f32);
            let stripe = if (x as i32 - y as i32).abs() < 6 {
                0.7
            } else {
                0.0
            };
            let mix = (t * (1.0 - stripe) + stripe).clamp(0.0, 1.0);
            let ch = |i: usize| -> u8 {
                (a[i] as f32 + (b[i] as f32 - a[i] as f32) * mix).round() as u8
            };
            let idx = ((y * SIZE + x) * 4) as usize;
            rgba[idx] = ch(0);
            rgba[idx + 1] = ch(1);
            rgba[idx + 2] = ch(2);
            rgba[idx + 3] = 255;
        }
    }
    Arc::new(CoverImage {
        width: SIZE,
        height: SIZE,
        rgba: rgba.into(),
    })
}

/// `demo` with Box views for both panels and synthetic covers for every demo library track.
fn scene_demo_box(s: &mut AppState) {
    scene_demo(s);
    let mut snap = (*s.last_snapshot).clone();
    snap.settings.library_view = ItemView::Box;
    snap.settings.playlist_view = ItemView::Box;
    for t in &snap.library.tracks {
        snap.covers.insert(t.id, demo_cover(t.id));
    }
    s.last_snapshot = Arc::new(snap);
    sync_covers(s);
}

/// `demo` on Settings → YouTube with a synthetic yt-dlp auto-install state.
fn scene_ytdlp(s: &mut AppState, state: YtdlpInstallState, message: &str) {
    scene_demo(s);
    s.screen = Screen::Settings;
    s.settings_tab = SettingsTab::Youtube;
    let mut snap = (*s.last_snapshot).clone();
    if state == YtdlpInstallState::Done {
        snap.settings.ytdlp_path = "config/tools/yt-dlp.exe".into();
    }
    snap.ytdlp_install = Some(YtdlpInstallView {
        state,
        message: message.to_string(),
    });
    s.last_snapshot = Arc::new(snap);
    sync_drafts(s);
}

type SceneFn = fn(&mut AppState);
type SceneEntry = (&'static str, SceneFn);

const SCENES: &[SceneEntry] = &[
    ("default", |_| {}),
    ("demo", scene_demo),
    ("demo-selected", |s| {
        scene_demo(s);
        for id in [1u64, 2, 3] {
            s.library_selection.insert(id);
        }
        s.library_anchor = Some(3);
    }),
    ("demo-url", |s| {
        scene_demo(s);
        s.url_input_open = true;
        s.url_input = TextEdit::new("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    }),
    ("demo-new-group", |s| {
        scene_demo(s);
        s.library_selection.insert(1);
        s.library_selection.insert(2);
        s.group_create_open = true;
    }),
    ("demo-rename", |s| {
        scene_demo(s);
        s.rename_playlist = Some(widgets::focused_edit("Just Chatting"));
    }),
    ("demo-log", |s| {
        scene_demo(s);
        s.log_open = true;
    }),
    ("demo-confirm", |s| {
        scene_demo(s);
        s.confirm = Some(Confirm::RemoveTracks(vec![1, 2]));
    }),
    ("demo-jobs", |s| {
        scene_demo(s);
        let mut snap = (*s.last_snapshot).clone();
        snap.jobs = vec![
            crate::api::JobView {
                id: 1,
                label: "Resolving YouTube URL\u{2026}".into(),
            },
            crate::api::JobView {
                id: 2,
                label: "Expanding playlist (12/42)".into(),
            },
        ];
        s.last_snapshot = Arc::new(snap);
    }),
    ("demo-offline", |s| {
        let mut snap = Snapshot::demo();
        snap.obs.connected = false;
        snap.obs.current_scene = None;
        snap.obs.error =
            Some("Could not connect to OBS at 127.0.0.1:4455 (connection timed out)".into());
        snap.audio.device_ok = false;
        snap.audio.device_name = String::new();
        snap.audio.message = Some("Waiting for the VB-Audio cable endpoint".into());
        snap.playback.state = crate::api::PlayState::Stopped;
        snap.playback.playlist_id = None;
        snap.playback.track_id = None;
        snap.playback.title = String::new();
        snap.playback.last_error = Some("yt-dlp: video unavailable".into());
        s.demo_frozen = true;
        s.last_snapshot = Arc::new(snap);
        s.selected_scene = None;
    }),
    ("demo-settings", |s| {
        scene_demo(s);
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Obs;
    }),
    ("demo-settings-audio", |s| {
        scene_demo(s);
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Audio;
    }),
    ("demo-settings-playback", |s| {
        scene_demo(s);
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Playback;
    }),
    ("demo-settings-youtube", |s| {
        scene_demo(s);
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Youtube;
    }),
    ("demo-settings-appearance", |s| {
        scene_demo(s);
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Appearance;
    }),
    ("demo-settings-about", |s| {
        scene_demo(s);
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::About;
    }),
    ("demo-help", |s| {
        scene_demo(s);
        s.screen = Screen::Help;
    }),
    ("demo-shortcuts", |s| {
        scene_demo(s);
        s.screen = Screen::Shortcuts;
    }),
    ("demo-theme-macchiato", |s| {
        scene_demo(s);
        apply_theme(s, "macchiato");
    }),
    ("demo-theme-mocha", |s| {
        scene_demo(s);
        apply_theme(s, "mocha");
    }),
    ("demo-theme-frappe", |s| {
        scene_demo(s);
        apply_theme(s, "frappe");
    }),
    ("demo-theme-latte", |s| {
        scene_demo(s);
        apply_theme(s, "latte");
    }),
    ("demo-box", scene_demo_box),
    ("demo-box-latte", |s| {
        scene_demo_box(s);
        apply_theme(s, "latte");
    }),
    ("demo-ytdlp-downloading", |s| {
        scene_ytdlp(
            s,
            YtdlpInstallState::Downloading,
            "Downloading yt-dlp from the official GitHub release\u{2026}",
        );
    }),
    ("demo-ytdlp-done", |s| {
        scene_ytdlp(s, YtdlpInstallState::Done, "yt-dlp installed and verified");
    }),
    ("demo-ytdlp-failed", |s| {
        scene_ytdlp(
            s,
            YtdlpInstallState::Failed,
            "Download failed: connection timed out",
        );
    }),
    ("settings", |s| {
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Obs;
    }),
    ("settings-audio", |s| {
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Audio;
    }),
    ("settings-playback", |s| {
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Playback;
    }),
    ("settings-youtube", |s| {
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Youtube;
    }),
    ("settings-appearance", |s| {
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::Appearance;
    }),
    ("settings-about", |s| {
        s.screen = Screen::Settings;
        s.settings_tab = SettingsTab::About;
    }),
    ("help", |s| {
        s.screen = Screen::Help;
    }),
    ("shortcuts", |s| {
        s.screen = Screen::Shortcuts;
    }),
    ("theme-macchiato", |s| apply_theme(s, "macchiato")),
    ("theme-mocha", |s| apply_theme(s, "mocha")),
    ("theme-frappe", |s| apply_theme(s, "frappe")),
    ("theme-latte", |s| apply_theme(s, "latte")),
    ("selected", |s| {
        for id in [1u64, 2, 3] {
            s.library_selection.insert(id);
        }
        s.library_anchor = Some(3);
    }),
    ("url-input", |s| {
        s.url_input_open = true;
        s.url_input = TextEdit::new("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    }),
    ("new-group", |s| {
        s.library_selection.insert(1);
        s.library_selection.insert(2);
        s.group_create_open = true;
    }),
    ("rename-playlist", |s| {
        s.rename_playlist = Some(widgets::focused_edit("Just Chatting"));
    }),
    ("log", |s| {
        s.log_open = true;
    }),
    ("confirm-remove", |s| {
        s.confirm = Some(Confirm::RemoveTracks(vec![1, 2]));
    }),
    ("offline", |s| {
        let mut snap = (*s.last_snapshot).clone();
        snap.obs.connected = false;
        snap.obs.current_scene = None;
        snap.obs.error = Some("Connection refused (os error 10061) at 127.0.0.1:4455".into());
        snap.audio.device_ok = false;
        snap.audio.device_name = String::new();
        snap.audio.message = Some("Waiting for the VB-Audio cable endpoint".into());
        snap.playback.state = crate::api::PlayState::Stopped;
        snap.playback.playlist_id = None;
        snap.playback.track_id = None;
        snap.playback.title = String::new();
        snap.playback.last_error = Some("yt-dlp: video unavailable".into());
        s.last_snapshot = Arc::new(snap);
        s.selected_scene = None;
    }),
    ("populated-jobs", |s| {
        let mut snap = (*s.last_snapshot).clone();
        snap.jobs = vec![
            crate::api::JobView {
                id: 1,
                label: "Resolving YouTube URL…".into(),
            },
            crate::api::JobView {
                id: 2,
                label: "Expanding playlist (12/42)".into(),
            },
        ];
        s.last_snapshot = Arc::new(snap);
    }),
];

/// Runtime state shared between the UI thread and the tray callback thread.
pub struct TrayShared {
    pub app: AppHandle<AppState>,
    pub core: CoreHandle,
    /// Whether the main window is currently shown (tray labels follow this).
    pub visible: AtomicBool,
    pub tray: Mutex<Option<Tray>>,
}

impl TrayShared {
    /// True when the tray icon was actually installed.
    pub fn tray_ready(&self) -> bool {
        self.tray
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn refresh_menu(&self) {
        let menu = tray_menu(self.visible.load(Ordering::Relaxed));
        let guard = self.tray.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tray) = guard.as_ref() {
            tray.set_menu(menu);
        }
    }

    /// Show, restore and focus the main window.
    pub fn show(&self) {
        self.visible.store(true, Ordering::Relaxed);
        self.app.open();
        self.refresh_menu();
    }

    /// Hide the main window to the tray (playback keeps running).
    pub fn hide(&self) {
        self.visible.store(false, Ordering::Relaxed);
        self.app.hide();
        self.refresh_menu();
    }

    /// Send a core command from the tray and wake the UI poll so it refreshes quickly.
    fn send(&self, cmd: Command) {
        self.core.send(cmd);
        self.app.wake();
    }
}

fn tray_menu(visible: bool) -> Vec<TrayItem> {
    vec![
        TrayItem::action(
            "toggle_window",
            if visible {
                "Hide Window"
            } else {
                "Show Window"
            },
        ),
        TrayItem::Separator,
        TrayItem::action("play_pause", "Play / Pause"),
        TrayItem::Separator,
        TrayItem::action("exit", "Exit"),
    ]
}

/// 32×32 RGBA tray icon: the bundled colored app icon (dark tile, blue border, beamed
/// note) downscaled with alpha, matching the window/taskbar artwork. Colored rather
/// than a monochrome template, like the other apps in the family.
fn tray_icon() -> TrayIcon {
    let size = crate::icon::TRAY_SIZE;
    TrayIcon::rgba(size, size, crate::icon::tray_pixels())
}

/// Installs the tray icon if it is not already present and wires its menu. Called on the UI
/// thread: once from `run` before the event loop starts (so "start minimized" can create the
/// window hidden), and again from `App::on_ready` as a retry.
fn install_tray(shared: &Arc<TrayShared>) {
    if shared.tray_ready() {
        return;
    }
    let spec = TraySpec::new(APP_ID, "Obs Music Manager", tray_icon())
        .tooltip("Obs Music Manager")
        .menu(tray_menu(shared.visible.load(Ordering::Relaxed)));
    let cb = Arc::clone(shared);
    match Tray::new(spec, move |event: TrayEvent| match event {
        TrayEvent::Activate { token } => {
            if let Some(token) = token {
                cb.visible.store(true, Ordering::Relaxed);
                cb.app.activate(token);
                cb.refresh_menu();
            } else {
                cb.show();
            }
        }
        TrayEvent::MenuOpened => cb.refresh_menu(),
        TrayEvent::Menu(id) => match id.as_str() {
            "toggle_window" => {
                if cb.visible.load(Ordering::Relaxed) {
                    cb.hide();
                } else {
                    cb.show();
                }
            }
            "play_pause" => cb.send(Command::TogglePause),
            "exit" => cb.app.quit(),
            _ => {}
        },
        _ => {}
    }) {
        Ok(tray) => {
            *shared.tray.lock().unwrap_or_else(|e| e.into_inner()) = Some(tray);
        }
        Err(err) => eprintln!("[omm] tray unavailable: {err}"),
    }
}

/// User-initiated window close (caption close button, Alt+F4, window menu Close):
/// with "Minimize to tray when closing" on (and a tray icon present), the window hides to the
/// tray and the app keeps running; otherwise the app quits.
fn on_close_request(s: &mut AppState, _tx: &mut Tx) -> CloseResponse {
    s.save_layout();
    if s.snap().settings.minimize_to_tray {
        if let Some(tray) = &s.tray {
            if tray.tray_ready() {
                tray.hide();
                return CloseResponse::Defer;
            }
        }
    }
    s.app.quit();
    CloseResponse::Defer
}

/// The core engine loads `settings.json` on its own thread right after `spawn_core` returns, so
/// the first snapshot this UI sees can still be the empty default. Wait (bounded) for the engine's
/// first real publish before deciding whether to start hidden in the tray.
fn startup_settings(handle: &CoreHandle) -> Settings {
    let initial = handle.snapshot();
    let deadline = std::time::Instant::now() + Duration::from_millis(400);
    loop {
        let snap = handle.snapshot();
        if !Arc::ptr_eq(&snap, &initial) || std::time::Instant::now() >= deadline {
            return snap.settings.clone();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Entry point called from `main.rs`.
pub fn run(handle: CoreHandle) {
    let headless = rune::is_headless();
    rune::set_app_id(APP_ID);
    // One running copy: a second launch hands over to the first and exits.
    if !headless && !rune::single_instance(APP_ID) {
        return;
    }
    // Window + taskbar icon from the embedded colored PNG (headless snapshots need no
    // window icon). Must run before the window is created inside `app.run()`.
    if !headless {
        crate::icon::apply_window_icon();
    }

    // Headless snapshots always render with the window shown and never wait for engine startup.
    let start_settings = if headless {
        handle.snapshot().settings.clone()
    } else {
        startup_settings(&handle)
    };
    let mut start_hidden = !headless && start_settings.start_minimized;

    let spec = AppSpec::<AppState> {
        min_size: Some((960.0, 600.0)),
        scenes: SCENES,
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::without_init("Obs Music Manager", (1280.0, 800.0), view)
    };
    let mut app = App::new(spec);
    let app_handle = app.handle();
    // Low-memory default: keep the window on Rune's CPU painter unless the user overrides it
    // with RUNE_CPU_FIRST (e.g. "auto"/"gpu" for the GPU renderer). Measured on this app:
    // ~18 MB private working set on the CPU painter vs ~54 MB on the GPU path.
    if !headless && std::env::var_os("RUNE_CPU_FIRST").is_none() {
        app = app.cpu_first(rune::CpuFirst::Only);
    }
    // Global Play/Pause hotkey and hardware media keys (headless runs register no OS hooks).
    if !headless {
        app = app
            .media_keys()
            .global_shortcut("ctrl+alt+p", global_play_pause);
    }

    let tray_state = Arc::new(TrayShared {
        app: app_handle.clone(),
        core: handle.clone(),
        visible: AtomicBool::new(!start_hidden),
        tray: Mutex::new(None),
    });
    // Install the tray before the window is created: Windows/Linux trays run on their own thread,
    // so this works before the event loop, and it lets "Start minimized" create the window hidden
    // without ever flashing on screen. `on_ready` retries if this attempt failed.
    if !headless {
        install_tray(&tray_state);
        if !tray_state.tray_ready() {
            // No tray icon to restore from: always start with the window visible.
            start_hidden = false;
            tray_state.visible.store(true, Ordering::Relaxed);
        }
    }

    let ready_tray = Arc::clone(&tray_state);
    let init_handle = handle.clone();
    let init_app = app_handle.clone();
    let init_tray = Arc::clone(&tray_state);

    app = app
        .titlebar(Titlebar::new(TOP_BAR_H))
        .keep_running()
        .on_close_request(on_close_request)
        .on_close(|s, _| s.save_layout())
        .on_quit(|s: &mut AppState, _: &mut Tx| s.save_layout())
        .on_reopen(|s: &mut AppState, _has_visible: bool, _tx: &mut Tx| {
            // A second launch (single-instance hand-off) reopens the window: keep the tray label
            // in sync; return false so Rune's default shows/activates the main window.
            if let Some(tray) = &s.tray {
                tray.visible.store(true, Ordering::Relaxed);
                tray.refresh_menu();
            }
            false
        })
        .on_ready(move |_| {
            if !headless {
                install_tray(&ready_tray);
            }
        })
        .init(move || {
            AppState::new(
                init_handle.clone(),
                init_app.clone(),
                if headless {
                    None
                } else {
                    Some(init_tray.clone())
                },
            )
        });
    if start_hidden {
        // "Start minimized": create the window hidden; the tray shows it on demand.
        app = app.window_options(WindowOptions::default().visible(false));
    }
    app.run();

    // Break the Tray -> callback -> Arc<TrayShared> reference cycle so the icon is removed now.
    let tray = tray_state
        .tray
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    drop(tray);
    drop(tray_state);
    if !headless {
        rune::release_instance();
    }
}

fn spawn_devices(s: &mut AppState) {
    s.device_seq = s.device_seq.wrapping_add(1);
    let seq = s.device_seq;
    s.devices = DeviceList::Loading;
    let app = s.app.clone();
    let _ = rune::task::spawn("omm-list-output-devices", move || {
        let res = crate::audio::list_output_devices();
        app.update(move |st, tx| {
            if st.device_seq != seq {
                return;
            }
            st.devices = match res {
                Ok(list) => DeviceList::Loaded(list),
                Err(e) => DeviceList::Error(e),
            };
            tx.request_poll();
        });
    });
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.demo_frozen {
        tx.wake_after(Duration::from_millis(200));
        return false;
    }
    let snap = s.handle.snapshot();
    if !Arc::ptr_eq(&snap, &s.last_snapshot) {
        s.last_snapshot = snap;
        changed = true;

        // Theme: follow settings.theme unless an optimistic UI choice is still pending.
        let desired = s.last_snapshot.settings.theme.trim().to_ascii_lowercase();
        match s.pending_theme.as_deref() {
            Some(p) if p == desired => {
                s.pending_theme = None;
                if s.theme_name != desired {
                    apply_theme(s, &desired);
                }
            }
            Some(_) => {}
            None => {
                if s.theme_name != desired {
                    apply_theme(s, &desired);
                }
            }
        }

        fix_selected_scene(s);
        sync_drafts(s);

        // Drop selections that no longer exist in the library.
        let ids: BTreeSet<TrackId> = s
            .last_snapshot
            .library
            .tracks
            .iter()
            .map(|t| t.id)
            .collect();
        s.library_selection.retain(|id| ids.contains(id));
        if let Some(a) = s.library_anchor {
            if !ids.contains(&a) {
                s.library_anchor = None;
            }
        }
        if let Some((gid, _)) = &s.rename_group {
            if s.last_snapshot.library.group(*gid).is_none() {
                s.rename_group = None;
            }
        }
        if s.rename_playlist.is_some()
            && playlist_for_scene(&s.last_snapshot, s.selected_scene.as_deref()).is_none()
        {
            s.rename_playlist = None;
        }
        // Finish a scrubbing gesture once the core reports the seeked position close by.
        if let Some(target) = s.scrubbing_ms {
            let pos = s.last_snapshot.playback.position_ms;
            if pos.abs_diff(target) < 1500 {
                s.scrubbing_ms = None;
            }
        }
        if let Some(v) = s.volume_drag {
            if (s.last_snapshot.settings.volume - v).abs() < 0.01 {
                s.volume_drag = None;
            }
        }
    }

    // Finish a scene-transition slider drag once the saved setting matches the dragged value
    // (or the user released it back on the current value).
    if let Some(ms) = s.transition_ms_drag {
        if ms == s.last_snapshot.settings.scene_transition_ms {
            s.transition_ms_drag = None;
            changed = true;
        }
    }

    // Cover cache: convert newly received covers, prune removed tracks and request the next
    // batch of wanted covers (bounded so memory and in-flight requests stay small).
    let covers_changed = sync_covers(s);
    request_missing_covers(s);
    if covers_changed {
        changed = true;
    }

    if matches!(s.devices, DeviceList::Unloaded) {
        spawn_devices(s);
        changed = true;
    }

    if let Some((_, until)) = &s.toast {
        if now >= *until {
            s.toast = None;
            changed = true;
        }
    }

    // Keep polling for new snapshots (the core publishes every 250 ms while playing).
    tx.wake_after(Duration::from_millis(200));
    changed
}

/// Maximum number of cover images kept in memory and requested from the core.
const COVER_LIMIT: usize = 64;

/// Converts covers delivered in the snapshot into GPU-ready `Pixels` and drops cached entries
/// for tracks that left the library. Does not send commands (safe for frozen demo snapshots).
/// Returns true when `cover_pixels` changed.
fn sync_covers(s: &mut AppState) -> bool {
    let mut changed = false;

    // Convert covers the core has delivered since the last poll (bounded).
    for (id, cover) in &s.last_snapshot.covers {
        if s.cover_pixels.contains_key(id) {
            continue;
        }
        if s.cover_pixels.len() >= COVER_LIMIT {
            continue;
        }
        let (w, h) = (cover.width, cover.height);
        if w == 0 || h == 0 {
            continue;
        }
        if cover.rgba.len() != (w as usize) * (h as usize) * 4 {
            continue;
        }
        s.cover_pixels
            .insert(*id, Pixels::from_rgba(w, h, cover.rgba.to_vec()));
        changed = true;
    }

    // Drop cached/requested entries for tracks that left the library.
    let lib_ids: BTreeSet<TrackId> = s
        .last_snapshot
        .library
        .tracks
        .iter()
        .map(|t| t.id)
        .collect();
    let before = s.cover_pixels.len();
    s.cover_pixels.retain(|id, _| lib_ids.contains(id));
    if s.cover_pixels.len() != before {
        changed = true;
    }
    s.cover_requested.retain(|id| lib_ids.contains(id));

    changed
}

/// Sends at most `COVER_LIMIT` `RequestCover` commands for tracks without a cover yet,
/// prioritising the selected scene's playlist before the visible library.
fn request_missing_covers(s: &mut AppState) {
    let mut wanted: Vec<TrackId> = Vec::new();
    if let Some(pl) = playlist_for_scene(&s.last_snapshot, s.selected_scene.as_deref()) {
        wanted.extend(pl.items.iter().copied());
    }
    wanted.extend(s.visible_track_ids());
    for id in wanted {
        if s.cover_requested.len() >= COVER_LIMIT {
            break;
        }
        if s.cover_pixels.contains_key(&id) || s.cover_requested.contains(&id) {
            continue;
        }
        s.cover_requested.insert(id);
        s.send(Command::RequestCover(id));
    }
}

/// Global Play/Pause shortcut (`Ctrl+Alt+P`) and media Play/Pause handler.
fn global_play_pause(s: &mut AppState, _tx: &mut Tx) {
    s.app.wake();
    s.send(Command::TogglePause);
}

fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Command('q') {
        // Ctrl+Q on Windows/Linux (Cmd+Q on macOS): quit for real, even when close hides to tray.
        s.save_layout();
        tx.quit();
        return true;
    }
    // Hardware media transport keys (text fields ignore them, so they reach here while typing).
    if ev.key == Key::Media(MediaKey::PlayPause) {
        s.app.wake();
        s.send(Command::TogglePause);
        return true;
    }
    if ev.key == Key::Media(MediaKey::Next) {
        s.app.wake();
        s.send(Command::Next);
        return true;
    }
    if ev.key == Key::Media(MediaKey::Previous) {
        s.app.wake();
        s.send(Command::Prev);
        return true;
    }
    // Ctrl+, opens Settings from anywhere; F1 opens Help & Guide.
    if ev.is_command(',') {
        close_overlays(s);
        sync_drafts(s);
        s.settings_tab = SettingsTab::Obs;
        s.screen = Screen::Settings;
        return true;
    }
    if ev.key == Key::Function(1) {
        close_overlays(s);
        s.screen = Screen::Help;
        return true;
    }
    if ev.key == Key::Escape {
        if s.open_menu.is_some() || s.open_select.is_some() {
            close_overlays(s);
            return true;
        }
        if s.confirm.take().is_some() {
            return true;
        }
        if s.log_open {
            s.log_open = false;
            return true;
        }
        if s.screen != Screen::Main {
            s.screen = Screen::Main;
            return true;
        }
        return false;
    }
    // Single-key shortcuts only on the main screen, with no overlay/dialog and not typing.
    let no_chord_mods = !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo;
    if s.screen == Screen::Main && !overlays_open(s) && !text_editing(s) && no_chord_mods {
        if matches!(&ev.key, Key::Text(t) if t == " ") && !ev.mods.shift {
            s.app.wake();
            s.send(Command::TogglePause);
            return true;
        }
        // `~` arrives with Shift held on most layouts, so Shift is allowed here.
        if matches!(&ev.key, Key::Text(t) if t == "~") {
            let id = s.selected_pane;
            toggle_pane_maximize(s, id);
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------------------------

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let k = &s.kit;
    let p = &s.pal;
    let mut layer: Vec<El> = Vec::new();

    let body = match s.screen {
        Screen::Main => main_screen(s, k, p, cx, &mut layer),
        Screen::Settings => settings::view(s, k, p, &mut layer),
        Screen::Help => help::view(s, k, p),
        Screen::Shortcuts => help::shortcuts_view(s, k, p),
    };
    let top = top_bar(s, k, p, cx, &mut layer);

    let main_col = col()
        .key("window")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg)
        .child(top)
        .child(body);

    let mut root = el().key("app").w_full().h_full().fill(p.bg).child(main_col);

    // Toast (transient confirmation) floats at the top-right.
    if let Some((msg, _)) = &s.toast {
        let (ww, _) = cx.window_size();
        let x = (ww - 336.0).max(Space::LG);
        root = root.child(
            row()
                .key("toast")
                .role("status")
                .label(msg.clone())
                .absolute(x, TOP_BAR_H + Space::MD)
                .w(324.0)
                .px(Space::LG)
                .py(Space::MD)
                .radius(Radius::LG)
                .fill(p.card)
                .border(1.0, p.accent)
                .center_y()
                .gap(Space::MD)
                .child(icon(&widgets::CHECK, 14.0).color(p.accent))
                .child(text(msg.clone()).font(k.ty.ui).color(p.text).wrap()),
        );
    }

    if s.log_open {
        bars::log_dialog(s, k, p, &mut layer);
    }
    if let Some(confirm) = s.confirm.clone() {
        confirm_dialog(s.snap(), confirm, k, p, &mut layer);
    }

    rune_kit::root(root, layer)
}

fn top_bar(s: &AppState, k: &Kit, p: &Pal, cx: &mut Cx<AppState>, layer: &mut Vec<El>) -> El {
    let insets = cx.chrome_insets();
    let mut bar = WindowTitlebar::from_insets(insets)
        .key("titlebar")
        .height(TOP_BAR_H)
        .fill(p.panel_deep)
        .leading_padding(Space::LG)
        .trailing_padding(Space::SM)
        .gap(Space::XS);

    if s.screen == Screen::Main {
        let file = top_menu(
            "menu-file",
            "File",
            s,
            k,
            vec![
                MenuItem::new("Settings")
                    .shortcut("Ctrl+,")
                    .on_select(|s: &mut AppState| {
                        s.open_menu = None;
                        s.screen = Screen::Settings;
                        s.settings_tab = SettingsTab::Obs;
                        sync_drafts(s);
                    }),
                MenuItem::new("Help")
                    .shortcut("F1")
                    .on_select(|s: &mut AppState| {
                        s.open_menu = None;
                        s.screen = Screen::Help;
                    }),
                MenuItem::new("Keyboard shortcuts").on_select(|s: &mut AppState| {
                    s.open_menu = None;
                    s.screen = Screen::Shortcuts;
                }),
                MenuItem::new("Exit").on_select_tx(|s: &mut AppState, tx: &mut Tx| {
                    s.open_menu = None;
                    tx.quit();
                }),
            ],
            layer,
        );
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
                MenuItem::new("Fullscreen selected pane")
                    .shortcut("~")
                    .on_select(|s: &mut AppState| {
                        s.open_menu = None;
                        let id = s.selected_pane;
                        toggle_pane_maximize(s, id);
                    }),
                MenuItem::new("Guide").on_select(|s: &mut AppState| {
                    s.open_menu = None;
                    s.screen = Screen::Help;
                }),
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
                .child(icon(&widgets::MUSIC, 14.0).color(p.accent))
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
            bar = bar.trailing(window_buttons(k, p));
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
                .icon(&widgets::BACK)
                .on_press(|s: &mut AppState| {
                    s.screen = Screen::Main;
                    close_overlays(s);
                })
                .build(k)
                .key("back"),
        );
        bar = bar.title(title);
        if insets.trailing <= 0.0 {
            bar = bar.trailing(window_buttons(k, p));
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

fn window_buttons(_k: &Kit, p: &Pal) -> El {
    row().key("window-buttons").center_y().children([
        caption_button(&widgets::MINIMIZE, "win-min", "Minimize", p, |_, tx| {
            tx.minimize()
        }),
        caption_button(
            &widgets::MAXIMIZE,
            "win-max",
            "Maximize or restore",
            p,
            |_, tx| tx.toggle_maximized(),
        ),
        caption_button(&widgets::CLOSE, "win-close", "Close", p, |_, tx| {
            tx.close_window()
        }),
    ])
}

fn caption_button(
    glyph: &'static rune::Icon,
    key: &'static str,
    label: &'static str,
    p: &Pal,
    action: fn(&mut AppState, &mut Tx),
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(40.0, Heights::BUTTON_MD)
        .center()
        .radius(Radius::SM)
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| action(s, tx))
        .child(icon(glyph, 14.0).color(p.muted))
}

fn main_screen(s: &AppState, k: &Kit, p: &Pal, _cx: &mut Cx<AppState>, layer: &mut Vec<El>) -> El {
    let cell: RefCell<Vec<El>> = RefCell::new(Vec::new());
    let dock = {
        let cell_ref = &cell;
        Dock::new(&s.dock, move |id: &PanelId| match id {
            PanelId::Library => library::panel(s, k, p, cell_ref),
            PanelId::Playlist => playlist::panel(s, k, p, cell_ref),
            PanelId::Scenes => scenes::panel(s, k, p, cell_ref),
        })
        .key("dock")
        .pane_key(|id| format!("pane-{}", id.slug()))
        .min_pane_size(Heights::MIN_PANE)
        .divider_width(3.0)
        .divider_color(p.border_soft)
        .active_divider_color(p.accent)
        .preview_fill(p.accent.alpha(0.18))
        .preview_border(2.0, p.accent)
        .on_ratio_change(|s: &mut AppState, path, ratio| {
            if s.dock.set_ratio(&path, ratio) {
                s.save_layout();
            }
        })
        .on_divider_double_press(|s: &mut AppState, path| {
            if s.dock.reset_ratio(&path) {
                s.save_layout();
            }
        })
        .on_pane_drop(
            |s: &mut AppState, dragged: &PanelId, target: DockDropTarget<PanelId>, _tx: &mut Tx| {
                let outcome = s
                    .dock
                    .apply_drop(*dragged, &target, DEFAULT_LEAF_SPLIT_RATIO);
                if !matches!(outcome, DockOutcome::NoOp | DockOutcome::TargetNotFound(_)) {
                    s.save_layout();
                }
            },
        )
        .build(k)
    };
    layer.extend(cell.into_inner());
    col()
        .key("screen-main")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(
            el().key("workspace")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(dock),
        )
        .child(bars::transport(s, k, p, layer))
        .child(bars::status(s, k, p))
}

fn confirm_dialog(snap: &Snapshot, confirm: Confirm, k: &Kit, p: &Pal, layer: &mut Vec<El>) {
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
            )
        }
    };
    let (key, title, desc, ok_label) = tracked;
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
                .on_press(move |s: &mut AppState| {
                    match &action {
                        Confirm::RemoveTracks(ids) => {
                            for id in ids {
                                s.send(Command::RemoveTrack(*id));
                            }
                        }
                        Confirm::DeleteGroup(gid) => s.send(Command::DeleteGroup(*gid)),
                    }
                    s.confirm = None;
                })
                .build(k),
        );
    Dialog::new(key, title)
        .description(desc)
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|s: &mut AppState| s.confirm = None)
        .close_label("Cancel")
        .footer(buttons)
        .build(k, layer);
    let _ = p;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune_kit::shell::{DockAxis, DockBranch, DockNode};

    #[test]
    fn default_dock_is_three_columns_28_40_32() {
        let l = default_dock_for("v1");
        assert_eq!(
            l.panes(),
            vec![&PanelId::Library, &PanelId::Playlist, &PanelId::Scenes]
        );
        let left = l.split_ratio(&[]).expect("root split");
        assert!((left - 0.28).abs() < 1e-4, "library share {left}");
        let right = l.split_ratio(&[DockBranch::Second]).expect("right split");
        let total_right = 1.0 - left;
        assert!((right * total_right - 0.40).abs() < 1e-3, "playlist share");
        assert!(
            ((1.0 - right) * total_right - 0.32).abs() < 1e-3,
            "scenes share"
        );
    }

    #[test]
    fn dock_layout_round_trips_json_and_rejects_bad_input() {
        let mut l = default_dock_for("v1");
        assert!(l.maximize(PanelId::Scenes));
        let json = serde_json::to_string(&l).unwrap();
        let back: DockLayout<PanelId> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, l);
        assert_eq!(back.maximized(), Some(&PanelId::Scenes));
        assert!(serde_json::from_str::<DockLayout<PanelId>>("not json").is_err());
    }

    #[test]
    fn every_theme_palette_builds_a_kit() {
        for (id, _) in theme::THEMES {
            let p = theme::palette(id);
            let k = theme::make_kit(&p);
            assert_eq!(k.c.bg_base, p.bg, "{id}: page background");
            assert_eq!(k.c.text_base, p.text, "{id}: base ink");
            assert_eq!(k.c.border_base, p.border, "{id}: borders");
            assert_eq!(k.c.bg_accent, p.accent, "{id}: accent");
        }
        assert_eq!(
            theme::palette("nonexistent").bg,
            theme::palette("graphite").bg
        );
        assert!(theme::palette("latte").light);
        assert!(!theme::palette("graphite").light);
    }

    fn assert_sane_ratios(node: Option<&DockNode<PanelId>>, variant: &str) -> usize {
        match node {
            None => 0,
            Some(DockNode::Leaf(_)) => 1,
            Some(DockNode::Split {
                ratio,
                first,
                second,
                ..
            }) => {
                assert!(
                    ratio.is_finite() && *ratio > 0.15 && *ratio < 0.85,
                    "{variant}: split ratio {ratio} is not sane"
                );
                assert_sane_ratios(Some(first), variant) + assert_sane_ratios(Some(second), variant)
            }
        }
    }

    #[test]
    fn every_layout_preset_has_all_three_panes_with_sane_ratios() {
        for (variant, expected_preset) in [
            ("v1", LayoutPreset::V1),
            ("v2", LayoutPreset::V2),
            ("v3", LayoutPreset::V3),
            ("v4", LayoutPreset::V4),
        ] {
            assert_eq!(LayoutPreset::parse(variant), expected_preset);
            let l = default_dock_for(variant);
            assert_eq!(l.pane_count(), 3, "{variant}: three panes");
            assert_eq!(
                assert_sane_ratios(l.root(), variant),
                3,
                "{variant}: three leaves"
            );
            for pane in [PanelId::Library, PanelId::Playlist, PanelId::Scenes] {
                assert!(l.contains(&pane), "{variant}: missing {pane:?}");
            }
        }
    }

    #[test]
    fn layout_presets_are_distinct_shapes_with_expected_shares() {
        let v1 = default_dock_for("v1");
        let v2 = default_dock_for("v2");
        let v3 = default_dock_for("v3");
        let v4 = default_dock_for("v4");

        // Unknown/absent variants fall back to the default preset (V2, picked by the user).
        assert_eq!(LayoutPreset::DEFAULT, LayoutPreset::V2);
        assert_eq!(default_dock_for("nope"), v2);
        assert_eq!(default_dock_for(""), v2);
        assert_eq!(LayoutPreset::parse(" V1 "), LayoutPreset::V1);
        assert_eq!(LayoutPreset::parse(" V3 "), LayoutPreset::V3);
        assert_eq!(LayoutPreset::V1.id(), "v1");

        // V2 — Scenes | Playlist | Library = 22 / 46 / 32.
        assert_eq!(
            v2.panes(),
            vec![&PanelId::Scenes, &PanelId::Playlist, &PanelId::Library]
        );
        let scenes = v2.split_ratio(&[]).expect("root");
        let playlist = v2.split_ratio(&[DockBranch::Second]).expect("right");
        let rest = 1.0 - scenes;
        assert!((scenes - 0.22).abs() < 1e-4, "v2 scenes {scenes}");
        assert!((playlist * rest - 0.46).abs() < 1e-3, "v2 playlist");
        assert!(((1.0 - playlist) * rest - 0.32).abs() < 1e-3, "v2 library");

        // V3 — Library 36% | (Playlist 58% above Scenes 42%).
        assert_eq!(
            v3.panes(),
            vec![&PanelId::Library, &PanelId::Playlist, &PanelId::Scenes]
        );
        assert!((v3.split_ratio(&[]).unwrap() - 0.36).abs() < 1e-4);
        match v3.node_at(&[DockBranch::Second]) {
            Some(DockNode::Split {
                axis: DockAxis::Vertical,
                ratio,
                first,
                second,
            }) => {
                assert_eq!(**first, DockNode::Leaf(PanelId::Playlist));
                assert_eq!(**second, DockNode::Leaf(PanelId::Scenes));
                assert!((*ratio - 0.62).abs() < 1e-4, "v3 playlist share {ratio}");
            }
            other => panic!("v3 right side should be a vertical split, got {other:?}"),
        }

        // V4 — Playlist 56% | (Library 58% above Scenes 42%).
        assert_eq!(
            v4.panes(),
            vec![&PanelId::Playlist, &PanelId::Library, &PanelId::Scenes]
        );
        assert!((v4.split_ratio(&[]).unwrap() - 0.56).abs() < 1e-4);
        match v4.node_at(&[DockBranch::Second]) {
            Some(DockNode::Split {
                axis: DockAxis::Vertical,
                ratio,
                first,
                second,
            }) => {
                assert_eq!(**first, DockNode::Leaf(PanelId::Library));
                assert_eq!(**second, DockNode::Leaf(PanelId::Scenes));
                assert!((*ratio - 0.58).abs() < 1e-4, "v4 library share {ratio}");
            }
            other => panic!("v4 right side should be a vertical split, got {other:?}"),
        }

        // All four are genuinely different layouts.
        assert_ne!(v1, v2);
        assert_ne!(v1, v3);
        assert_ne!(v1, v4);
        assert_ne!(v2, v3);
        assert_ne!(v2, v4);
        assert_ne!(v3, v4);
    }
}
