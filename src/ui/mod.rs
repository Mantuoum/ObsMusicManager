//! Obs Music Manager's Rune UI.
//!
//! The UI is a pure projection of `CoreHandle::snapshot()`: every control sends a
//! `api::Command` through `CoreHandle::send` and nothing in this module touches audio, OBS,
//! network or library files directly (the one exception the spec allows is
//! `audio::list_output_devices()` for the Settings device picker, run on a worker thread).
//!
//! `mod.rs` holds the shared state (`AppState`), the UI state machine (`poll`, `on_key`, `view`),
//! the dock layout presets and the cover cache. Demo fixtures live in [`demo`], shortcut
//! parsing/registration in [`shortcuts`], title bar/menus/dialogs/toasts in [`chrome`].
//!
//! Theme application is documented in [`theme`]. Dock layout persistence lives in
//! `config/dock_layout.json` (see [`default_dock`] / [`AppState::save_layout`]).

mod bars;
mod chrome;
mod demo;
mod help;
mod library;
mod playlist;
mod scenes;
mod settings;
mod shortcuts;
mod theme;
mod theme_editor;
mod track_widgets;
mod widgets;

use shortcuts::{
    binding_allowed_while_editing, binding_matches, capture_shortcut, sync_global_shortcut,
};
pub(crate) use shortcuts::{display_binding, shortcut_display};

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::{
    col, el, icon, row, text, App, AppHandle, AppSpec, CloseResponse, Cursor, Cx, DragPayload, El,
    Key, KeyEvent, MediaKey, Pixels, ShortcutId, TextEdit, Titlebar, Tray, TrayEvent, TrayIcon,
    TrayItem, TraySpec, Tx, WindowOptions,
};
use rune_kit::shell::{
    Dock, DockDropTarget, DockEdge, DockLayout, DockOutcome, DEFAULT_LEAF_SPLIT_RATIO,
};
use rune_kit::Kit;

use crate::api::{
    normalized_path, AudioRoute, Command, CustomTheme, GroupId, Library, Notice, NoticeLevel,
    PlayState, PlaybackView, Playlist, PlaylistId, Settings, ShortcutAction, Snapshot, Track,
    TrackId, TrackSource,
};
use crate::audio::AudioDevice;
use crate::core::CoreHandle;

use theme::{Heights, Pal, Space};
use widgets::{pill, plural};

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

/// Steps of the guided OBS setup wizard (Settings → OBS). `Plugin` only exists on the OBS
/// plugin (direct) route; `Done` is the terminal milestone (the "You're set up" summary).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum WizardStep {
    Connect,
    Route,
    Plugin,
    Source,
    Done,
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
    DeleteTheme { id: String, name: String },
    UninstallPlugin,
    RemoveObsSource { route: AudioRoute, base: String },
}

/// Severity of a transient toast notification.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

/// Track ids whose cover row/card is currently visible in the viewport, tracked separately
/// for the Library and Scene Playlist panels (`on_visible` / `on_unmount`). A track shown in
/// both panels stays wanted until both observers report it gone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverVisibility {
    pub library: BTreeSet<TrackId>,
    pub playlist: BTreeSet<TrackId>,
}

/// Panel whose viewport visibility observer reported a change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum CoverPanel {
    Library,
    Playlist,
}

impl CoverVisibility {
    /// Updates `panel`'s visibility for `id` and returns true when the set changed.
    fn set(&mut self, panel: CoverPanel, id: TrackId, visible: bool) -> bool {
        let set = match panel {
            CoverPanel::Library => &mut self.library,
            CoverPanel::Playlist => &mut self.playlist,
        };
        if visible {
            set.insert(id)
        } else {
            set.remove(&id)
        }
    }
}

/// Records viewport visibility for a Library or Playlist cover row/card (`on_visible` and
/// `on_unmount`) and schedules a poll when the wanted set may have changed.
pub(super) fn note_cover_visible(
    s: &mut AppState,
    panel: CoverPanel,
    id: TrackId,
    visible: bool,
    tx: &mut Tx,
) {
    if s.cover_visible.set(panel, id, visible) {
        tx.request_poll();
    }
}

/// One transient toast: message, severity and clock time when it disappears.
#[derive(Clone, Debug)]
pub struct ToastState {
    pub message: String,
    pub kind: ToastKind,
    pub expires_at: f64,
}

/// One toast waiting behind the visible one: message, severity and how long to show it once
/// it becomes visible.
#[derive(Clone, Debug)]
struct QueuedToast {
    message: String,
    kind: ToastKind,
    secs: f64,
}

/// Maximum number of toasts waiting behind the visible one. When the queue is full a new toast
/// only replaces the oldest queued toast of the lowest severity if it is strictly more severe;
/// otherwise the new toast is dropped, so errors are never lost behind success/info toasts.
const TOAST_QUEUE_MAX: usize = 5;

/// Higher = kept over lower-severity toasts when the toast queue is full.
fn toast_severity(kind: ToastKind) -> u8 {
    match kind {
        ToastKind::Success => 0,
        ToastKind::Info => 1,
        ToastKind::Warning => 2,
        ToastKind::Error => 3,
    }
}

/// Advances the visible/pending toast state at time `now`: clears the visible toast once it has
/// expired and promotes the next queued toast (with a fresh expiry from `now`). Returns true
/// when visible state changed. A pinned toast (frozen demo snapshots: `expires_at` = infinity)
/// never expires.
fn advance_toast(
    toast: &mut Option<ToastState>,
    queue: &mut VecDeque<QueuedToast>,
    now: f64,
) -> bool {
    let mut changed = false;
    if toast.as_ref().is_some_and(|t| now >= t.expires_at) {
        *toast = None;
        changed = true;
    }
    if toast.is_none() {
        if let Some(next) = queue.pop_front() {
            *toast = Some(ToastState {
                message: next.message,
                kind: next.kind,
                expires_at: now + next.secs,
            });
            changed = true;
        }
    }
    changed
}

/// Shows a toast immediately when none is visible, otherwise queues it behind the visible one
/// (bounded; see [`TOAST_QUEUE_MAX`]).
fn queue_toast(
    toast: &mut Option<ToastState>,
    queue: &mut VecDeque<QueuedToast>,
    kind: ToastKind,
    secs: f64,
    message: String,
    now: f64,
) {
    advance_toast(toast, queue, now);
    if toast.is_none() {
        *toast = Some(ToastState {
            message,
            kind,
            expires_at: now + secs,
        });
        return;
    }
    let queued = QueuedToast {
        message,
        kind,
        secs,
    };
    if queue.len() < TOAST_QUEUE_MAX {
        queue.push_back(queued);
        return;
    }
    let victim = queue
        .iter()
        .enumerate()
        .min_by_key(|(i, t)| (toast_severity(t.kind), *i))
        .map(|(i, t)| (i, t.kind));
    if let Some((idx, victim_kind)) = victim {
        if toast_severity(kind) > toast_severity(victim_kind) {
            queue.remove(idx);
            queue.push_back(queued);
        }
    }
}

/// Dismisses the visible toast (click/close) and promotes the next queued toast immediately.
pub(super) fn dismiss_toast(s: &mut AppState, tx: &mut Tx) {
    s.toast = None;
    advance_toast(&mut s.toast, &mut s.toast_queue, tx.clock());
}

/// Seek-slider drag/goal override: `target_ms` is shown instead of the reported position
/// until playback reaches it (or stops/fails/switches away from `track_id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubOverride {
    pub track_id: Option<TrackId>,
    pub target_ms: u64,
}

/// True when a seek-slider override should be dropped for the current playback view: the
/// track changed or disappeared, playback is neither playing nor paused (stopped/failed),
/// or the reported position is already close to the requested target. Prevents a stuck
/// override after a stop, failure or track replacement.
pub fn scrub_should_clear(scrub: &ScrubOverride, pb: &PlaybackView) -> bool {
    if pb.track_id != scrub.track_id {
        return true;
    }
    if !matches!(pb.state, PlayState::Playing | PlayState::Paused) {
        return true;
    }
    pb.position_ms.abs_diff(scrub.target_ms) < 1500
}

/// Optimistic settings overlay kept until an engine snapshot confirms the latest UI payload
/// (or until it goes stale so engine-side corrections cannot be masked indefinitely).
#[derive(Clone, Debug)]
pub(super) struct PendingSettings {
    pub settings: Settings,
    pub at: Instant,
}

/// How long an unconfirmed optimistic settings overlay may mask engine snapshots before it is
/// dropped in favour of the engine's authoritative settings.
const PENDING_SETTINGS_TIMEOUT: Duration = Duration::from_millis(1000);

/// Applies `f` on top of `base` (the current optimistic settings), normalizes and mirrors the
/// engine's rule that actually changing the output endpoint makes it an explicit user choice.
fn compose_settings(base: &Settings, f: impl FnOnce(&mut Settings)) -> Settings {
    let mut st = base.clone();
    f(&mut st);
    st.normalize();
    if st.output_device != base.output_device {
        st.output_device_selected = true;
    }
    st
}

/// Optimistic settings after setting the master volume to `v` (`None` for non-finite input,
/// matching the engine ignoring it). Clamps to 0..=1 and leaves other pending fields intact.
fn settings_with_volume(base: &Settings, v: f32) -> Option<Settings> {
    if !v.is_finite() {
        return None;
    }
    let mut st = base.clone();
    st.volume = v.clamp(0.0, 1.0);
    Some(st)
}

/// Optimistic settings after setting the Library preview volume to `v` (`None` for non-finite
/// input). Clamps to 0..=1 and leaves other pending fields intact.
fn settings_with_preview_volume(base: &Settings, v: f32) -> Option<Settings> {
    if !v.is_finite() {
        return None;
    }
    let mut st = base.clone();
    st.preview_volume = v.clamp(0.0, 1.0);
    Some(st)
}

/// True when a pending optimistic settings overlay should be dropped: the engine snapshot
/// confirms it, or it has been waiting longer than `timeout`.
fn pending_settings_should_clear(
    pending: &PendingSettings,
    snapshot: &Settings,
    now: Instant,
    timeout: Duration,
) -> bool {
    pending.settings == *snapshot || now.saturating_duration_since(pending.at) >= timeout
}

/// Saved settings values the four OBS draft inputs and the yt-dlp draft were last synced
/// against (`None` before the first sync).
#[derive(Clone, Debug, PartialEq, Eq)]
struct DraftBaseline {
    obs_host: String,
    obs_port: u16,
    obs_password: String,
    obs_source: String,
    ytdlp: String,
}

impl DraftBaseline {
    fn from_settings(st: &Settings) -> Self {
        Self {
            obs_host: st.obs_host.clone(),
            obs_port: st.obs_port,
            obs_password: st.obs_password.clone(),
            obs_source: st.obs_source_name.clone(),
            ytdlp: st.ytdlp_path.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DraftFocus {
    obs_host: bool,
    obs_port: bool,
    obs_password: bool,
    obs_source: bool,
    ytdlp: bool,
}

struct SettingsDrafts<'a> {
    obs_host: &'a mut TextEdit,
    obs_port: &'a mut TextEdit,
    obs_password: &'a mut TextEdit,
    obs_source: &'a mut TextEdit,
    ytdlp: &'a mut TextEdit,
}

pub struct AppState {
    pub handle: CoreHandle,
    pub app: AppHandle<AppState>,
    pub last_snapshot: Arc<Snapshot>,
    /// Optimistic settings from UI actions sent to the core, shown until a snapshot confirms
    /// them (bounded by [`PENDING_SETTINGS_TIMEOUT`]). `None` = use `last_snapshot.settings`.
    pending_settings: Option<PendingSettings>,
    pub screen: Screen,
    pub settings_tab: SettingsTab,
    pub selected_scene: Option<String>,
    pub library_search: TextEdit,
    pub scene_search: TextEdit,
    pub library_selection: BTreeSet<TrackId>,
    pub library_anchor: Option<TrackId>,
    pub selected_playlist_item: Option<TrackId>,
    pub library_filter: LibraryFilter,
    pub url_input_open: bool,
    pub url_input: TextEdit,
    pub group_create_open: bool,
    pub group_input: TextEdit,
    pub rename_group: Option<(GroupId, TextEdit)>,
    /// Key of the currently open rune-kit `Menu` (dropdown or row actions).
    pub open_menu: Option<String>,
    /// Key of the currently open rune-kit `Select` listbox.
    pub open_select: Option<String>,
    pub confirm: Option<Confirm>,
    /// Settings → OBS: connection fields are expanded while OBS is connected (default
    /// collapsed behind the Connection summary row; ignored while OBS is offline).
    pub obs_connection_open: bool,
    /// Settings → OBS wizard: the step the user opened explicitly (`None` = follow the
    /// automatic step: first unfinished step, or the Done summary when setup is complete).
    pub obs_wizard_step: Option<WizardStep>,
    /// Settings → OBS wizard: the user confirmed the Audio route step this session (pressed
    /// Continue there or jumped past it). The default OBS plugin route counts as chosen only
    /// after that; VB-Cable is always an explicit choice.
    pub obs_route_confirmed: bool,
    /// Settings → OBS wizard: inline validation error from the Connect step (e.g. an invalid
    /// port). Cleared by a valid save.
    pub obs_connect_error: Option<String>,
    /// Settings → OBS: secondary plugin details (health chips, bundled version, target
    /// folders, detected OBS installations, folder picker, Uninstall) are expanded. Shared by
    /// the wizard's plugin step and the Plugin details card; collapsed by default.
    pub obs_install_details_open: bool,
    /// Settings → OBS: the Scene exclusions card is expanded to show its explanation and
    /// per-scene Include switches (collapsed by default behind its header toggle).
    pub obs_scene_exclusions_open: bool,
    pub log_open: bool,
    pub toast: Option<ToastState>,
    /// Toasts waiting for the visible one to expire or be dismissed, in arrival order.
    toast_queue: VecDeque<QueuedToast>,
    /// The action whose shortcut is currently being recorded on the Keyboard shortcuts screen.
    pub recording_shortcut: Option<ShortcutAction>,
    /// Human-readable shortcut validation or global-registration error shown on the shortcuts screen.
    pub shortcut_error: Option<String>,
    pub devices: DeviceList,
    pub device_seq: u64,
    pub theme_name: String,
    /// Theme chosen in the UI and sent to the core, not yet reflected by a snapshot.
    pub pending_theme: Option<String>,
    /// Open in-app theme maker/editor draft (Settings → Appearance). Purely local UI
    /// state: nothing is sent to the core or written to disk until Save theme.
    pub theme_editor: Option<theme_editor::ThemeEditorState>,
    pub pal: Pal,
    pub kit: Kit,
    /// App kit with the larger Settings-screen button metrics ([`theme::settings_kit`]).
    pub settings_kit: Kit,
    pub dock: DockLayout<PanelId>,
    // Settings drafts (text inputs apply on Enter / Save; toggles and pickers apply at once).
    pub obs_host: TextEdit,
    pub obs_port: TextEdit,
    pub obs_password: TextEdit,
    pub obs_source: TextEdit,
    pub ytdlp: TextEdit,
    /// Saved settings values the drafts were last synced against (`None` before first sync);
    /// a later snapshot only overwrites a draft when that field's saved value changed.
    draft_baseline: Option<DraftBaseline>,
    /// Seek slider target while dragging / after a seek, tied to the track it was made on.
    pub scrub_override: Option<ScrubOverride>,
    /// Volume slider position while the user is dragging it.
    pub volume_drag: Option<f32>,
    /// Preview volume slider position while the user is dragging it in Settings → Audio.
    pub preview_volume_drag: Option<f32>,
    /// Scene-transition slider value while the user is dragging it in Settings → Playback.
    pub transition_ms_drag: Option<u32>,
    /// The pane selected for fullscreen maximize/restore (accent outline + header highlight).
    pub selected_pane: PanelId,
    /// Decoded cover images converted to GPU-ready pixels, keyed by track id (bounded LRU).
    pub cover_pixels: HashMap<TrackId, Pixels>,
    /// Tracks whose cover has been requested from the core and not evicted (bounded).
    pub cover_requested: BTreeSet<TrackId>,
    /// Track ids whose cover row/card is currently visible in the viewport (`on_visible` /
    /// `on_unmount`), tracked per panel so a shared track stays wanted while either shows it.
    pub cover_visible: CoverVisibility,
    /// `TrackId -> source identity` (`cover_source_key`) for every cached cover, so a track id
    /// reused for a different source (ids are max+1) drops the old track's pixels/request.
    pub(super) cover_keys: HashMap<TrackId, String>,
    /// Least-recently-used order of cover ids (front = oldest, back = newest).
    pub cover_lru: VecDeque<TrackId>,
    /// Headless snapshot fixture (`--scene demo*`): keeps the demo `Snapshot` instead of
    /// following `CoreHandle::snapshot()`. Always `false` in normal runs.
    pub demo_frozen: bool,
    /// Tray / background runtime shared with the tray callback. `None` in headless runs.
    pub tray: Option<Arc<TrayShared>>,
    /// True in headless snapshot runs: OS global shortcuts are never registered or released.
    pub is_headless: bool,
    /// Runtime registration of the configurable global Play/Pause shortcut.
    pub global_shortcut_id: Option<ShortcutId>,
    /// Canonical chord currently registered (or last attempted) for the global shortcut;
    /// `None` when disabled/unbound. Used to skip redundant re-registration on every poll.
    registered_global_binding: Option<String>,
    /// Last global-shortcut error toasted, so repeated polls do not spam the same toast.
    last_shortcut_error_toast: Option<String>,
    /// Custom themes the current palette was resolved against (edits/imports reapply it).
    applied_custom_themes: Vec<CustomTheme>,
    /// Sequence number of the last engine notice shown as a toast.
    last_notice_seq: u64,
}

impl AppState {
    fn new(handle: CoreHandle, app: AppHandle<AppState>, tray: Option<Arc<TrayShared>>) -> Self {
        let last_snapshot = handle.snapshot();
        let theme_name = last_snapshot.settings.theme.trim().to_lowercase();
        let custom_themes = last_snapshot.custom_themes.clone();
        let pal = theme::resolve_palette(&theme_name, &custom_themes);
        let kit = theme::make_kit(&pal);
        let settings_kit = theme::settings_kit(&kit);
        let is_headless = tray.is_none();
        let mut s = AppState {
            handle,
            app,
            last_snapshot,
            pending_settings: None,
            screen: Screen::Main,
            settings_tab: SettingsTab::Obs,
            selected_scene: None,
            library_search: TextEdit::new(""),
            scene_search: TextEdit::new(""),
            library_selection: BTreeSet::new(),
            library_anchor: None,
            selected_playlist_item: None,
            library_filter: LibraryFilter::All,
            url_input_open: false,
            url_input: TextEdit::new(""),
            group_create_open: false,
            group_input: TextEdit::new(""),
            rename_group: None,
            open_menu: None,
            open_select: None,
            confirm: None,
            obs_connection_open: false,
            obs_wizard_step: None,
            obs_route_confirmed: false,
            obs_connect_error: None,
            obs_install_details_open: false,
            obs_scene_exclusions_open: false,
            log_open: false,
            toast: None,
            toast_queue: VecDeque::new(),
            recording_shortcut: None,
            shortcut_error: None,
            devices: DeviceList::Unloaded,
            device_seq: 0,
            theme_name: theme_name.clone(),
            pending_theme: None,
            theme_editor: None,
            pal,
            kit,
            settings_kit,
            dock: load_dock(),
            obs_host: TextEdit::new(""),
            obs_port: TextEdit::new(""),
            obs_password: TextEdit::new(""),
            obs_source: TextEdit::new(""),
            ytdlp: TextEdit::new(""),
            draft_baseline: None,
            scrub_override: None,
            volume_drag: None,
            preview_volume_drag: None,
            transition_ms_drag: None,
            selected_pane: PanelId::Playlist,
            cover_pixels: HashMap::new(),
            cover_requested: BTreeSet::new(),
            cover_visible: CoverVisibility::default(),
            cover_keys: HashMap::new(),
            cover_lru: VecDeque::new(),
            demo_frozen: false,
            tray,
            is_headless,
            global_shortcut_id: None,
            registered_global_binding: None,
            last_shortcut_error_toast: None,
            applied_custom_themes: custom_themes,
            last_notice_seq: 0,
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

    /// Current settings as shown to the UI: the optimistic pending overlay while a settings
    /// change is in flight, else the engine snapshot's settings.
    pub fn settings(&self) -> &Settings {
        match &self.pending_settings {
            Some(pending) => &pending.settings,
            None => &self.last_snapshot.settings,
        }
    }

    /// Composes `f` on top of the current optimistic settings, normalizes, records the result
    /// as the pending overlay and sends the complete settings payload to the core.
    pub fn update_settings(&mut self, f: impl FnOnce(&mut Settings)) {
        let st = compose_settings(self.settings(), f);
        self.pending_settings = Some(PendingSettings {
            settings: st.clone(),
            at: Instant::now(),
        });
        self.send(Command::UpdateSettings(Box::new(st)));
    }

    /// Sends `SetVolume` and mirrors the value in the optimistic settings overlay so a later
    /// `UpdateSettings` carries it too. Non-finite input is ignored like the engine does.
    pub fn set_volume(&mut self, v: f32) {
        let Some(st) = settings_with_volume(self.settings(), v) else {
            return;
        };
        self.pending_settings = Some(PendingSettings {
            settings: st,
            at: Instant::now(),
        });
        self.send(Command::SetVolume(v.clamp(0.0, 1.0)));
    }

    /// Sends `SetPreviewVolume` and mirrors the value in the optimistic settings overlay.
    pub fn set_preview_volume(&mut self, v: f32) {
        let Some(st) = settings_with_preview_volume(self.settings(), v) else {
            return;
        };
        self.pending_settings = Some(PendingSettings {
            settings: st,
            at: Instant::now(),
        });
        self.send(Command::SetPreviewVolume(v.clamp(0.0, 1.0)));
    }

    /// Sends `SetAudioRoute` and mirrors the route in the optimistic settings overlay so the
    /// radio rows and route-aware help flip at once (the engine persists the same value).
    pub fn set_audio_route(&mut self, route: AudioRoute) {
        let st = compose_settings(self.settings(), move |st| st.audio_route = route);
        self.pending_settings = Some(PendingSettings {
            settings: st,
            at: Instant::now(),
        });
        self.send(Command::SetAudioRoute(route));
    }

    /// Drops the pending overlay once the engine snapshot confirms it or after the stale
    /// timeout. Returns true when it was cleared.
    fn reconcile_pending_settings(&mut self, now: Instant) -> bool {
        let clear = self.pending_settings.as_ref().is_some_and(|pending| {
            pending_settings_should_clear(
                pending,
                &self.last_snapshot.settings,
                now,
                PENDING_SETTINGS_TIMEOUT,
            )
        });
        if clear {
            self.pending_settings = None;
        }
        clear
    }

    /// Current library selection ids in stable ascending id order (used for Add-to-playlist
    /// and CreateGroup).
    pub fn selected_ids(&self) -> Vec<TrackId> {
        self.library_selection.iter().copied().collect()
    }

    /// Synchronously persists the dock layout atomically (temp file + rename) to
    /// `config/dock_layout.json`. Called only on dock changes/exit; the JSON is tiny.
    pub fn save_layout(&self) {
        let Ok(json) = serde_json::to_string_pretty(&self.dock) else {
            return;
        };
        if let Err(err) = write_layout_file(&layout_path(), &json) {
            eprintln!("[omm] failed to save dock layout: {err}");
        }
    }

    /// Flushes the dock layout and asks the core to flush pending saves and stop its workers
    /// and engine thread (bounded 2 s) before the process exits. Safe to call repeatedly.
    pub fn flush_and_shutdown(&mut self) {
        self.save_layout();
        let _ = self.handle.shutdown(Duration::from_secs(2));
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

/// Writes `json` to `path` atomically: creates the parent directory, writes a sibling temp
/// file and renames it over the destination (replacing an existing file on Windows). Leaves
/// no temp file behind on failure.
fn write_layout_file(path: &std::path::Path, json: &str) -> std::io::Result<()> {
    let Some(dir) = path.parent() else {
        return std::fs::write(path, json);
    };
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("dock_layout.json");
    let tmp = dir.join(format!("{name}.tmp"));
    if let Err(err) = std::fs::write(&tmp, json) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Removes the saved layout file; a missing file is fine.
fn remove_layout_file(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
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

/// Default dock workspace for the active `OMM_UI_LAYOUT` preset (unknown/unset = the default V2).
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
    // Remove the saved layout synchronously so the next launch starts from the default again.
    if let Err(err) = remove_layout_file(&layout_path()) {
        eprintln!("[omm] failed to remove dock layout: {err}");
    }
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
        || s.obs_host.focused
        || s.obs_port.focused
        || s.obs_password.focused
        || s.obs_source.focused
        || s.ytdlp.focused
        || (s.screen == Screen::Settings
            && s.settings_tab == SettingsTab::Appearance
            && s.theme_editor
                .as_ref()
                .is_some_and(theme_editor::ThemeEditorState::any_focused))
}

/// True while a menu, dropdown, confirmation dialog or the log dialog covers the main screen.
fn overlays_open(s: &AppState) -> bool {
    s.open_menu.is_some() || s.open_select.is_some() || s.confirm.is_some() || s.log_open
}

/// What a bare Delete key press on the main screen should do, resolved purely from the UI
/// selection state. Delete never removes anything immediately: library tracks go through the
/// existing `Confirm::RemoveTracks` dialog, while a Scene Playlist item is only removed from
/// that playlist (the library track stays).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DeleteAction {
    /// Open the confirmation dialog that removes these tracks from the library.
    ConfirmRemoveTracks(Vec<TrackId>),
    /// Remove the item at `index` from playlist `playlist_id`.
    RemoveFromPlaylist {
        playlist_id: PlaylistId,
        index: usize,
    },
}

/// Resolves the Delete-key action for the current UI state, or `None` when Delete should be
/// ignored (non-main screen, an overlay/dialog open, text editing, nothing selected, or the
/// selected playlist item is no longer in the selected scene's playlist).
///
/// Context precedence when both a Library selection and a selected playlist item exist follows
/// `selected_pane` (the pane the user last interacted with): Library opens the library delete
/// confirmation; Playlist removes the playlist item. The Scenes pane deletes nothing when both
/// selections exist, but falls back to the single existing selection when only one is present.
pub(super) fn delete_action(
    screen: Screen,
    overlays_open: bool,
    editing: bool,
    selected_pane: PanelId,
    library_selection: &BTreeSet<TrackId>,
    selected_playlist_item: Option<TrackId>,
    playlist: Option<&Playlist>,
) -> Option<DeleteAction> {
    if screen != Screen::Main || overlays_open || editing {
        return None;
    }
    let has_library = !library_selection.is_empty();
    let has_playlist_item = selected_playlist_item.is_some();
    // Library tracks are removed through a confirmation dialog when the Library is the active
    // context, or when there is no selected playlist item to act on instead.
    if has_library && (selected_pane == PanelId::Library || !has_playlist_item) {
        return Some(DeleteAction::ConfirmRemoveTracks(
            library_selection.iter().copied().collect(),
        ));
    }
    // A playlist item is removed from its playlist when the Playlist is the active context, or
    // when there is no Library selection to act on instead. Removing never touches the library.
    if has_playlist_item && (selected_pane == PanelId::Playlist || !has_library) {
        let tid = selected_playlist_item?;
        let pl = playlist?;
        let index = pl.items.iter().position(|item| *item == tid)?;
        return Some(DeleteAction::RemoveFromPlaylist {
            playlist_id: pl.id,
            index,
        });
    }
    None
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
    let pal = theme::resolve_palette(&name, &s.last_snapshot.custom_themes);
    s.kit = theme::make_kit(&pal);
    s.settings_kit = theme::settings_kit(&s.kit);
    s.pal = pal;
    s.theme_name = name;
}

/// True when `scene` is excluded from the main interface and automatic source management
/// (`Settings::source_excluded_scenes`: exact, case-sensitive names, trimmed by normalization).
fn excluded_contains(excluded: &[String], scene: &str) -> bool {
    excluded.iter().any(|ex| ex == scene)
}

/// True when `scene` is excluded (exact, case-sensitive match against the normalized
/// `source_excluded_scenes` list).
pub fn scene_is_excluded(settings: &Settings, scene: &str) -> bool {
    excluded_contains(&settings.source_excluded_scenes, scene)
}

/// Non-excluded scenes in their original OBS order.
pub fn visible_scene_names(settings: &Settings, scenes: &[String]) -> Vec<String> {
    scenes
        .iter()
        .filter(|scene| !scene_is_excluded(settings, scene))
        .cloned()
        .collect()
}

/// True when `playlist` belongs to an excluded scene.
pub fn playlist_is_excluded(settings: &Settings, playlist: &Playlist) -> bool {
    playlist
        .scene
        .as_deref()
        .is_some_and(|scene| scene_is_excluded(settings, scene))
}

/// Playlist for the selected scene when that scene is visible (reported and not excluded in
/// the current or optimistic settings); otherwise `None`.
pub fn selected_playlist(s: &AppState) -> Option<&Playlist> {
    let scene = s
        .selected_scene
        .as_deref()
        .filter(|scene| !scene_is_excluded(s.settings(), scene))?;
    playlist_for_scene(s.snap(), Some(scene))
}

/// Pure selection rule behind [`fix_selected_scene`]: keep `selected` when it is a reported,
/// non-excluded scene; else fall back to `current` when reported and not excluded; else the
/// first non-excluded scene in OBS order; else `None`.
fn valid_selected_scene<'a>(
    selected: Option<&'a str>,
    scenes: &'a [String],
    current: Option<&'a str>,
    excluded: &[String],
) -> Option<&'a str> {
    let visible = |scene: &str| {
        scenes.iter().any(|x| x.as_str() == scene) && !excluded_contains(excluded, scene)
    };
    if let Some(sel) = selected.filter(|scene| visible(scene)) {
        return Some(sel);
    }
    if let Some(cur) = current.filter(|scene| visible(scene)) {
        return Some(cur);
    }
    scenes
        .iter()
        .find(|scene| !excluded_contains(excluded, scene.as_str()))
        .map(String::as_str)
}

/// Keeps `selected_scene` on a visible, non-excluded OBS scene (using the optimistic settings
/// overlay so a just-toggled exclusion applies at once), clearing `selected_playlist_item`
/// whenever the selection changes. Returns true when it changed. Borrows the resolved scene
/// and only allocates a new string when the selection actually changes.
fn fix_selected_scene(s: &mut AppState) -> bool {
    let (changed, next) = {
        let snap = &s.last_snapshot;
        let next = valid_selected_scene(
            s.selected_scene.as_deref(),
            &snap.obs.scenes,
            snap.obs.current_scene.as_deref(),
            &s.settings().source_excluded_scenes,
        );
        let changed = s.selected_scene.as_deref() != next;
        (
            changed,
            if changed {
                next.map(str::to_string)
            } else {
                None
            },
        )
    };
    if changed {
        s.selected_scene = next;
        // A selection belongs to the playlist of the scene it was made in; never carry it
        // across a snapshot/auto-driven scene change.
        s.selected_playlist_item = None;
        true
    } else {
        false
    }
}

/// Decides whether a draft input should be replaced from `saved`. The first sync (`prev_saved`
/// `None`) populates every field; later syncs only replace a draft whose field's saved value
/// actually changed since the last sync (and that is not focused). Repeated snapshots that
/// carry unchanged settings therefore never wipe edits in progress.
fn draft_should_replace(draft: &str, focused: bool, prev_saved: Option<&str>, saved: &str) -> bool {
    if focused || draft == saved {
        return false;
    }
    match prev_saved {
        None => true,
        Some(prev) => prev != saved,
    }
}

fn sync_draft_field(
    draft: &mut TextEdit,
    focused: bool,
    prev_saved: Option<&str>,
    saved: &str,
) -> bool {
    if !draft_should_replace(&draft.text, focused, prev_saved, saved) {
        return false;
    }
    *draft = TextEdit::new(saved);
    true
}

/// Applies the draft sync against the saved settings `saved`, using `baseline` as the last
/// synced saved values and updating it to `saved` afterwards.
fn sync_draft_texts(
    drafts: &mut SettingsDrafts<'_>,
    focus: DraftFocus,
    baseline: &mut Option<DraftBaseline>,
    saved: &Settings,
) {
    let current = DraftBaseline::from_settings(saved);
    let prev = baseline.as_ref();
    let prev_port = prev.map(|b| b.obs_port.to_string());
    sync_draft_field(
        drafts.obs_host,
        focus.obs_host,
        prev.map(|b| b.obs_host.as_str()),
        &current.obs_host,
    );
    sync_draft_field(
        drafts.obs_port,
        focus.obs_port,
        prev_port.as_deref(),
        &current.obs_port.to_string(),
    );
    sync_draft_field(
        drafts.obs_password,
        focus.obs_password,
        prev.map(|b| b.obs_password.as_str()),
        &current.obs_password,
    );
    sync_draft_field(
        drafts.obs_source,
        focus.obs_source,
        prev.map(|b| b.obs_source.as_str()),
        &current.obs_source,
    );
    sync_draft_field(
        drafts.ytdlp,
        focus.ytdlp,
        prev.map(|b| b.ytdlp.as_str()),
        &current.ytdlp,
    );
    *baseline = Some(current);
}

fn sync_drafts(s: &mut AppState) {
    let saved = s.last_snapshot.settings.clone();
    let focus = DraftFocus {
        obs_host: s.obs_host.focused,
        obs_port: s.obs_port.focused,
        obs_password: s.obs_password.focused,
        obs_source: s.obs_source.focused,
        ytdlp: s.ytdlp.focused,
    };
    let mut drafts = SettingsDrafts {
        obs_host: &mut s.obs_host,
        obs_port: &mut s.obs_port,
        obs_password: &mut s.obs_password,
        obs_source: &mut s.obs_source,
        ytdlp: &mut s.ytdlp,
    };
    sync_draft_texts(&mut drafts, focus, &mut s.draft_baseline, &saved);
}

fn push_toast(s: &mut AppState, tx: &mut Tx, kind: ToastKind, secs: f64, msg: impl Into<String>) {
    queue_toast(
        &mut s.toast,
        &mut s.toast_queue,
        kind,
        secs,
        msg.into(),
        tx.clock(),
    );
}

/// Short success confirmation (3.2 s, accent).
pub fn toast(s: &mut AppState, tx: &mut Tx, msg: impl Into<String>) {
    push_toast(s, tx, ToastKind::Success, 3.2, msg);
}

/// Informational notice (4.5 s, purple).
pub fn toast_info(s: &mut AppState, tx: &mut Tx, msg: impl Into<String>) {
    push_toast(s, tx, ToastKind::Info, 4.5, msg);
}

/// Warning that needs reading time (8.0 s, amber).
pub fn toast_warn(s: &mut AppState, tx: &mut Tx, msg: impl Into<String>) {
    push_toast(s, tx, ToastKind::Warning, 8.0, msg);
}

/// Error report kept on screen longest (9.5 s, red).
pub fn toast_error(s: &mut AppState, tx: &mut Tx, msg: impl Into<String>) {
    push_toast(s, tx, ToastKind::Error, 9.5, msg);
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

/// The playlist currently driving playback (or bound to the live scene when stopped),
/// ignoring excluded scenes. Uses the snapshot's saved settings; the UI passes its optimistic
/// overlay through [`active_playlist_id_excluding`].
pub fn active_playlist_id(snap: &Snapshot) -> Option<PlaylistId> {
    active_playlist_id_excluding(snap, &snap.settings.source_excluded_scenes)
}

/// Like [`active_playlist_id`], with an explicit exclusion list. A playback playlist whose
/// scene is excluded is not treated as active, and the stopped fallback skips an excluded
/// current scene.
pub fn active_playlist_id_excluding(snap: &Snapshot, excluded: &[String]) -> Option<PlaylistId> {
    let playback = snap.playback.playlist_id.filter(|id| {
        playlist_by_id(snap, *id).is_none_or(|pl| {
            !pl.scene
                .as_deref()
                .is_some_and(|scene| excluded_contains(excluded, scene))
        })
    });
    playback.or_else(|| {
        let scene = snap.obs.current_scene.as_deref()?;
        if excluded_contains(excluded, scene) {
            return None;
        }
        playlist_for_scene(snap, Some(scene)).map(|p| p.id)
    })
}

// ---------------------------------------------------------------------------------------------
// App wiring
// ---------------------------------------------------------------------------------------------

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

    /// Hide the main window to the tray (playback keeps running). Resident working-set pages
    /// are trimmed once the window is gone so hidden-idle memory stays low.
    pub fn hide(&self) {
        self.visible.store(false, Ordering::Relaxed);
        self.app.hide();
        self.refresh_menu();
        trim_working_set();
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
            "exit" => {
                cb.core.shutdown(Duration::from_secs(2));
                cb.app.quit();
            }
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
    let hide =
        s.settings().minimize_to_tray && s.tray.as_ref().is_some_and(|tray| tray.tray_ready());
    if hide {
        s.save_layout();
        if let Some(tray) = &s.tray {
            tray.hide();
        }
        return CloseResponse::Defer;
    }
    s.flush_and_shutdown();
    s.app.quit();
    CloseResponse::Defer
}

/// The core engine loads `settings.json` on its own thread right after `spawn_core` returns, so
/// the first snapshot this UI sees can still be the empty default. Wait (bounded) on the core's
/// early loaded-settings signal (published before audio device enumeration / OBS connect) before
/// deciding whether to start hidden in the tray.
fn startup_settings(handle: &CoreHandle) -> Settings {
    handle.startup_settings(Duration::from_millis(400))
}

/// Trims resident working-set pages that can be paged out (`EmptyWorkingSet`) while the window
/// is hidden to the tray. Playback, decoding, the engine and OBS keep running normally; released
/// pages are simply faulted back in on demand when the window or audio needs them. Cheap,
/// best-effort, and errors are ignored.
fn trim_working_set() {
    #[cfg(windows)]
    {
        use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
        use windows::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: `GetCurrentProcess` returns a pseudo-handle that needs no closing and
        // `EmptyWorkingSet` only trims this process's own working set.
        unsafe {
            let _ = EmptyWorkingSet(GetCurrentProcess());
        }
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
        scenes: demo::SCENES,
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
    // Hardware media keys; the configurable global Play/Pause shortcut is registered and
    // replaced dynamically from `poll` (`sync_global_shortcut`). Headless runs register no OS hooks.
    if !headless {
        app = app.media_keys();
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
        .on_quit(|s: &mut AppState, _: &mut Tx| s.flush_and_shutdown())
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
            // "Start minimized" created the window hidden: trim its resident pages once.
            if !ready_tray.visible.load(Ordering::Relaxed) {
                trim_working_set();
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

        // Theme: follow settings.theme unless an optimistic UI choice is still pending. When the
        // custom theme list changed (import/edit/reload/delete), re-resolve the current theme
        // even if its name stayed the same so palette edits apply immediately.
        let desired = s.last_snapshot.settings.theme.trim().to_ascii_lowercase();
        let custom_changed = s.applied_custom_themes != s.last_snapshot.custom_themes;
        if custom_changed {
            s.applied_custom_themes = s.last_snapshot.custom_themes.clone();
        }
        match s.pending_theme.as_deref() {
            Some(p) if p == desired => {
                s.pending_theme = None;
                if s.theme_name != desired || custom_changed {
                    apply_theme(s, &desired);
                }
            }
            Some(_) => {
                if custom_changed {
                    let current = s.theme_name.clone();
                    apply_theme(s, &current);
                }
            }
            None => {
                if s.theme_name != desired || custom_changed {
                    apply_theme(s, &desired);
                }
            }
        }

        // Engine notices (theme import/reload/delete/template, import/YouTube failures, ...):
        // shown once per new sequence number, oldest first from the engine's bounded history so
        // several notices published between two polls are all shown (never only the latest).
        let notices = unseen_notices(&s.last_snapshot, s.last_notice_seq);
        for notice in notices {
            s.last_notice_seq = s.last_notice_seq.max(notice.seq);
            if notice.level == NoticeLevel::Error && notice.message.contains("save theme") {
                // A failed theme save keeps the Theme maker draft open with the engine's
                // message inline instead of discarding it with only a transient toast.
                theme_editor::fail_pending_save(s, &notice.message);
            }
            match notice.level {
                NoticeLevel::Success => toast(s, tx, notice.message),
                NoticeLevel::Info => toast_info(s, tx, notice.message),
                NoticeLevel::Warning => toast_warn(s, tx, notice.message),
                NoticeLevel::Error => toast_error(s, tx, notice.message),
            }
            changed = true;
        }

        sync_drafts(s);

        // If the group chosen in the Library "Show" filter disappeared (deleted group, snapshot
        // replacement), fall back to All music instead of rendering an empty Library panel.
        if let LibraryFilter::Group(gid) = s.library_filter {
            if s.last_snapshot.library.group(gid).is_none() {
                s.library_filter = LibraryFilter::All;
                changed = true;
            }
        }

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
        // Drop the playlist item selection when the selected scene's playlist no longer has it.
        if let Some(tid) = s.selected_playlist_item {
            let still_there = playlist_for_scene(&s.last_snapshot, s.selected_scene.as_deref())
                .is_some_and(|pl| pl.items.contains(&tid));
            if !still_there {
                s.selected_playlist_item = None;
            }
        }
        // Finish a scrubbing gesture once the core reports the seeked position close by, or
        // drop it immediately when playback stopped/failed or moved to another track.
        let clear_scrub = s
            .scrub_override
            .as_ref()
            .is_some_and(|scrub| scrub_should_clear(scrub, &s.last_snapshot.playback));
        if clear_scrub {
            s.scrub_override = None;
        }
        if let Some(v) = s.volume_drag {
            if (s.last_snapshot.settings.volume - v).abs() < 0.01 {
                s.volume_drag = None;
            }
        }
        if let Some(v) = s.preview_volume_drag {
            if (s.last_snapshot.settings.preview_volume - v).abs() < 0.01 {
                s.preview_volume_drag = None;
            }
        }
    }

    // Drop the optimistic settings overlay once the engine confirms it or it goes stale.
    if s.reconcile_pending_settings(Instant::now()) {
        changed = true;
    }

    // Keep the selected scene visible against the latest snapshot and optimistic exclusions
    // (e.g. toggling an exclusion in Settings hides that scene at once), after the pending
    // settings overlay has been reconciled so both paths use the same resolved settings.
    if fix_selected_scene(s) {
        changed = true;
    }

    // The theme maker draft is kept when leaving the tab or screen (Cancel / Save /
    // discarding the draft are the only ways to end it). Blur its text fields while it is
    // off screen so an unmounted focused field never blocks plain shortcuts on return.
    if s.theme_editor.is_some()
        && (s.screen != Screen::Settings || s.settings_tab != SettingsTab::Appearance)
    {
        if let Some(ed) = s.theme_editor.as_mut() {
            if theme_editor::blur_editor(ed) {
                s.open_select = None;
                changed = true;
            }
        }
    }

    // A theme save keeps the editor open until the engine snapshot confirms the saved
    // theme is selected (or the engine reports an error / the bounded wait expires).
    if theme_editor::confirm_pending_save(s, Instant::now()) {
        changed = true;
    }

    // Finish a scene-transition slider drag once the saved setting matches the dragged value
    // (or the user released it back on the current value).
    if let Some(ms) = s.transition_ms_drag {
        if ms == s.last_snapshot.settings.scene_transition_ms {
            s.transition_ms_drag = None;
            changed = true;
        }
    }
    // Keep the OS global Play/Pause registration in sync with settings.shortcuts.
    if sync_global_shortcut(s, tx) {
        changed = true;
    }

    // Cover cache: convert newly received covers, prune removed tracks and request the next
    // batch of wanted covers (bounded so memory and in-flight requests stay small).
    let covers_changed = sync_covers(s);
    request_missing_covers(s);
    if covers_changed {
        changed = true;
    }

    // Output devices load lazily when Settings → Audio is first shown (`activate_tab`) or the
    // Refresh devices button is pressed; nothing at startup enumerates WASAPI endpoints.

    if advance_toast(&mut s.toast, &mut s.toast_queue, now) {
        changed = true;
    }

    // Keep polling for new snapshots (the core publishes every 250 ms while playing).
    tx.wake_after(Duration::from_millis(200));
    changed
}

/// Notices not yet shown, oldest first. Reads the engine's bounded `recent_notices` history so
/// notices published between two UI polls are not lost, and falls back to the single `notice`
/// field for snapshots/demos that only set it.
fn unseen_notices(snap: &Snapshot, last_seq: u64) -> Vec<Notice> {
    let mut out: Vec<Notice> = Vec::new();
    let mut newest = last_seq;
    for notice in &snap.recent_notices {
        if notice.seq > last_seq {
            newest = newest.max(notice.seq);
            out.push(notice.clone());
        }
    }
    if let Some(notice) = &snap.notice {
        if notice.seq > newest {
            out.push(notice.clone());
        }
    }
    out
}

/// Maximum number of cover images kept in memory and requested from the core.
const COVER_LIMIT: usize = 64;

/// Ordered cover ids we want loaded: visible items of the selected scene's playlist first
/// (tracked by the Playlist panel's `cover_visible.playlist`), then visible library items in
/// display order (tracked by the Library panel's `cover_visible.library`). Duplicates are
/// dropped and the result is capped at `limit`. An empty visibility state yields nothing (the
/// `on_visible` callbacks trigger a poll once the layout runs).
fn wanted_cover_ids(
    visible: &CoverVisibility,
    playlist_items: &[TrackId],
    library_order: &[TrackId],
    limit: usize,
) -> Vec<TrackId> {
    let mut wanted = Vec::new();
    let mut seen = BTreeSet::new();
    for id in playlist_items {
        if wanted.len() >= limit {
            break;
        }
        if visible.playlist.contains(id) && seen.insert(*id) {
            wanted.push(*id);
        }
    }
    for id in library_order {
        if wanted.len() >= limit {
            break;
        }
        if visible.library.contains(id) && seen.insert(*id) {
            wanted.push(*id);
        }
    }
    wanted
}

/// Item ids of the selected scene's playlist that still exist in the library (missing tracks
/// have no cover to load). Hidden when the selected scene is excluded.
fn cover_playlist_items(s: &AppState) -> Vec<TrackId> {
    let snap = &s.last_snapshot;
    selected_playlist(s)
        .map(|pl| {
            pl.items
                .iter()
                .copied()
                .filter(|id| snap.library.track(*id).is_some())
                .collect()
        })
        .unwrap_or_default()
}

/// The selected scene's library-backed playlist items plus the cover ids currently wanted
/// (visible playlist items first, then visible library rows in display order), capped at
/// `COVER_LIMIT`.
fn wanted_covers_now(s: &AppState) -> (Vec<TrackId>, Vec<TrackId>) {
    let playlist_items = cover_playlist_items(s);
    let library_order = s.visible_track_ids();
    let wanted = wanted_cover_ids(
        &s.cover_visible,
        &playlist_items,
        &library_order,
        COVER_LIMIT,
    );
    (playlist_items, wanted)
}

/// Drops stale viewport visibility: Library rows must still be library tracks and Playlist
/// rows must still belong to the selected scene's (library-backed) playlist. Catches rows
/// that left the view without `on_unmount` (scene switch, filter/search change, view toggle).
/// Returns true when either set changed.
fn prune_cover_visibility(
    visible: &mut CoverVisibility,
    library_ids: &BTreeSet<TrackId>,
    playlist_ids: &BTreeSet<TrackId>,
) -> bool {
    let before_library = visible.library.len();
    visible.library.retain(|id| library_ids.contains(id));
    let before_playlist = visible.playlist.len();
    visible.playlist.retain(|id| playlist_ids.contains(id));
    visible.library.len() != before_library || visible.playlist.len() != before_playlist
}

/// Moves `id` to the back (most-recently-used end) of the cover LRU order.
fn lru_touch(lru: &mut VecDeque<TrackId>, id: TrackId) {
    if let Some(pos) = lru.iter().position(|x| *x == id) {
        lru.remove(pos);
    }
    lru.push_back(id);
}

/// Evicts least-recently-used cover ids until `pixels.len() < pixels_below` and
/// `requested.len() < requested_below` (so one more entry fits in each cache). Victims not in
/// `protect` are preferred; when every remaining entry is protected the bound still holds and
/// the oldest entry is evicted. Removes victims from `pixels`, `requested` and `lru` and
/// returns them in eviction order.
fn evict_covers(
    pixels: &mut HashMap<TrackId, Pixels>,
    requested: &mut BTreeSet<TrackId>,
    lru: &mut VecDeque<TrackId>,
    protect: &BTreeSet<TrackId>,
    pixels_below: usize,
    requested_below: usize,
) -> Vec<TrackId> {
    let mut evicted = Vec::new();
    loop {
        let over_pixels = pixels.len() >= pixels_below;
        let over_requested = requested.len() >= requested_below;
        if !over_pixels && !over_requested {
            break;
        }
        if lru.is_empty() {
            break;
        }
        let pos = {
            let helps = |id: &TrackId| {
                (over_pixels && pixels.contains_key(id))
                    || (over_requested && requested.contains(id))
            };
            (0..lru.len())
                .find(|&i| !protect.contains(&lru[i]) && helps(&lru[i]))
                .or_else(|| (0..lru.len()).find(|&i| !protect.contains(&lru[i])))
                .or_else(|| (0..lru.len()).find(|&i| helps(&lru[i])))
                .unwrap_or(0)
        };
        let id = lru.remove(pos).expect("lru index checked above");
        let removed_pixels = pixels.remove(&id).is_some();
        let removed_requested = requested.remove(&id);
        if removed_pixels || removed_requested {
            evicted.push(id);
        }
    }
    evicted
}

/// Source identity of a track for the UI cover cache. Track ids are reusable (the core picks
/// `max + 1`), so cached pixels/requests are only valid while the id still maps to the same
/// source path or URL. No filesystem or network access: just a normalized string.
fn cover_source_key(track: &Track) -> String {
    match &track.source {
        TrackSource::Local { path } => format!("local:{}", normalized_path(path)),
        TrackSource::Youtube { url } => format!("youtube:{}", url.trim()),
    }
}

/// Updates `keys` against the current library. When an existing track id now maps to a
/// different source, its cached cover pixels, pending request and LRU entry are dropped (and the
/// id is returned so a delivered cover from the old track is not accepted this tick). Keys for
/// ids that left the library are pruned. Returns the ids invalidated by source reuse.
fn sync_cover_keys(
    library: &Library,
    keys: &mut HashMap<TrackId, String>,
    pixels: &mut HashMap<TrackId, Pixels>,
    requested: &mut BTreeSet<TrackId>,
    lru: &mut VecDeque<TrackId>,
) -> BTreeSet<TrackId> {
    let mut invalidated = BTreeSet::new();
    let mut live = BTreeSet::new();
    for track in &library.tracks {
        live.insert(track.id);
        let key = cover_source_key(track);
        match keys.get(&track.id) {
            Some(prev) if *prev == key => {}
            Some(_) => {
                pixels.remove(&track.id);
                requested.remove(&track.id);
                lru.retain(|id| *id != track.id);
                invalidated.insert(track.id);
                keys.insert(track.id, key);
            }
            None => {
                keys.insert(track.id, key);
            }
        }
    }
    keys.retain(|id, _| live.contains(id));
    invalidated
}

/// Converts covers delivered in the snapshot into GPU-ready `Pixels` (bounded LRU), touches
/// wanted covers and prunes entries for tracks that left the library. Does not send commands
/// (safe for frozen demo snapshots). Returns true when visible cover state changed.
pub(super) fn sync_covers(s: &mut AppState) -> bool {
    let mut changed = false;
    let snapshot = Arc::clone(&s.last_snapshot);
    // Invalidate cached covers whose track id now refers to a different source before
    // converting delivered covers; a stale delivery for such an id is ignored this tick and the
    // fresh cover is requested by `request_missing_covers` right after.
    let reused = sync_cover_keys(
        &snapshot.library,
        &mut s.cover_keys,
        &mut s.cover_pixels,
        &mut s.cover_requested,
        &mut s.cover_lru,
    );
    if !reused.is_empty() {
        changed = true;
    }
    let (playlist_items, wanted) = wanted_covers_now(s);
    let wanted_set: BTreeSet<TrackId> = wanted.iter().copied().collect();
    // In a live session only convert covers that are currently wanted; frozen demo fixtures
    // (and the first frame before layout callbacks run) convert every delivered cover.
    let filter_delivery = !s.demo_frozen && !wanted_set.is_empty();

    for (id, cover) in &snapshot.covers {
        if reused.contains(id) {
            continue;
        }
        if s.cover_pixels.contains_key(id) {
            if wanted_set.contains(id) {
                lru_touch(&mut s.cover_lru, *id);
            }
            continue;
        }
        if filter_delivery && !wanted_set.contains(id) {
            continue;
        }
        let (w, h) = (cover.width, cover.height);
        if w == 0 || h == 0 {
            continue;
        }
        if cover.rgba.len() != (w as usize) * (h as usize) * 4 {
            continue;
        }
        evict_covers(
            &mut s.cover_pixels,
            &mut s.cover_requested,
            &mut s.cover_lru,
            &wanted_set,
            COVER_LIMIT,
            COVER_LIMIT,
        );
        s.cover_pixels
            .insert(*id, Pixels::from_rgba(w, h, cover.rgba.to_vec()));
        lru_touch(&mut s.cover_lru, *id);
        changed = true;
    }

    // Drop entries for tracks that left the library and prune stale per-panel visibility.
    let lib_ids: BTreeSet<TrackId> = snapshot.library.tracks.iter().map(|t| t.id).collect();
    let before_pixels = s.cover_pixels.len();
    s.cover_pixels.retain(|id, _| lib_ids.contains(id));
    if s.cover_pixels.len() != before_pixels {
        changed = true;
    }
    let before_requested = s.cover_requested.len();
    s.cover_requested.retain(|id| lib_ids.contains(id));
    if s.cover_requested.len() != before_requested {
        changed = true;
    }
    s.cover_lru.retain(|id| lib_ids.contains(id));
    let playlist_allowed: BTreeSet<TrackId> = playlist_items.iter().copied().collect();
    if prune_cover_visibility(&mut s.cover_visible, &lib_ids, &playlist_allowed) {
        changed = true;
    }

    changed
}

/// Applies the cover-request plan for `wanted` (already capped at `COVER_LIMIT`): marks each
/// not-yet-cached id as requested, making room by evicting least-recently-used off-screen
/// entries, and returns the ids the core must be asked for. Pure (no commands) so it is testable.
fn plan_cover_requests(
    pixels: &mut HashMap<TrackId, Pixels>,
    requested: &mut BTreeSet<TrackId>,
    lru: &mut VecDeque<TrackId>,
    wanted: &[TrackId],
) -> Vec<TrackId> {
    let wanted_set: BTreeSet<TrackId> = wanted.iter().copied().collect();
    let mut send = Vec::new();
    for &id in wanted {
        if pixels.contains_key(&id) || requested.contains(&id) {
            lru_touch(lru, id);
            continue;
        }
        evict_covers(
            pixels,
            requested,
            lru,
            &wanted_set,
            COVER_LIMIT,
            COVER_LIMIT,
        );
        requested.insert(id);
        lru_touch(lru, id);
        send.push(id);
    }
    send
}

/// Requests covers for the currently wanted (viewport-visible) tracks, making room by evicting
/// least-recently-used off-screen entries. `wanted` is already capped at `COVER_LIMIT`.
fn request_missing_covers(s: &mut AppState) {
    let (_, wanted) = wanted_covers_now(s);
    let send = plan_cover_requests(
        &mut s.cover_pixels,
        &mut s.cover_requested,
        &mut s.cover_lru,
        &wanted,
    );
    for id in send {
        s.send(Command::RequestCover(id));
    }
}

fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // 1. Recording a new shortcut captures every key first (Escape cancels, modifiers are ignored).
    if let Some(action) = s.recording_shortcut {
        return capture_shortcut(s, ev, tx, action);
    }

    // 2. Hardware media transport keys are fixed (text fields ignore them, so they work while typing).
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

    // 3. Configurable app shortcuts. Global Play/Pause is OS-registered only and never matched
    //    here, so it cannot double-fire or fire locally when unregistered.
    let shortcuts = s.settings().shortcuts.clone();
    let editing = text_editing(s);

    if shortcuts.is_enabled(ShortcutAction::Quit)
        && binding_matches(ev, &shortcuts.quit)
        && !(editing && !binding_allowed_while_editing(&shortcuts.quit))
    {
        s.flush_and_shutdown();
        tx.quit();
        return true;
    }
    if shortcuts.is_enabled(ShortcutAction::Settings)
        && binding_matches(ev, &shortcuts.settings)
        && !(editing && !binding_allowed_while_editing(&shortcuts.settings))
    {
        close_overlays(s);
        s.recording_shortcut = None;
        s.shortcut_error = None;
        sync_drafts(s);
        s.settings_tab = SettingsTab::Obs;
        s.screen = Screen::Settings;
        return true;
    }
    if shortcuts.is_enabled(ShortcutAction::Help)
        && binding_matches(ev, &shortcuts.help)
        && !(editing && !binding_allowed_while_editing(&shortcuts.help))
    {
        close_overlays(s);
        s.screen = Screen::Help;
        return true;
    }
    if shortcuts.is_enabled(ShortcutAction::Shortcuts)
        && binding_matches(ev, &shortcuts.shortcuts)
        && !(editing && !binding_allowed_while_editing(&shortcuts.shortcuts))
    {
        close_overlays(s);
        s.recording_shortcut = None;
        s.screen = Screen::Shortcuts;
        return true;
    }
    if s.screen == Screen::Main && !overlays_open(s) && !editing {
        if shortcuts.is_enabled(ShortcutAction::PlayPause)
            && binding_matches(ev, &shortcuts.play_pause)
        {
            s.app.wake();
            s.send(Command::TogglePause);
            return true;
        }
        if shortcuts.is_enabled(ShortcutAction::Next) && binding_matches(ev, &shortcuts.next) {
            s.app.wake();
            s.send(Command::Next);
            return true;
        }
        if shortcuts.is_enabled(ShortcutAction::Prev) && binding_matches(ev, &shortcuts.prev) {
            s.app.wake();
            s.send(Command::Prev);
            return true;
        }
        if shortcuts.is_enabled(ShortcutAction::Stop) && binding_matches(ev, &shortcuts.stop) {
            s.app.wake();
            s.send(Command::Stop);
            return true;
        }
        if shortcuts.is_enabled(ShortcutAction::Fullscreen)
            && binding_matches(ev, &shortcuts.fullscreen)
        {
            let id = s.selected_pane;
            toggle_pane_maximize(s, id);
            return true;
        }
    }

    // 4. Delete removes the current selection: Library tracks open the confirmation dialog
    //    (same path as the footer Delete button), a selected Scene Playlist item is removed
    //    from that playlist only. Text editing, overlays, other screens and empty selections
    //    fall through so the key keeps default behavior there.
    if ev.key == Key::Delete {
        let action = delete_action(
            s.screen,
            overlays_open(s),
            editing,
            s.selected_pane,
            &s.library_selection,
            s.selected_playlist_item,
            selected_playlist(s),
        );
        if let Some(action) = action {
            match action {
                DeleteAction::ConfirmRemoveTracks(ids) => {
                    s.confirm = Some(Confirm::RemoveTracks(ids));
                }
                DeleteAction::RemoveFromPlaylist { playlist_id, index } => {
                    s.selected_pane = PanelId::Playlist;
                    s.send(Command::RemoveFromPlaylist { playlist_id, index });
                }
            }
            return true;
        }
        return false;
    }

    // 5. Escape: close overlays, dialogs, screens, then clear selections.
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
        // Close the in-app theme maker first, but only on its own screen: Esc must not leave
        // Settings → Appearance while the draft editor is open (a second Esc then goes back
        // as usual). On other screens the open draft is kept untouched.
        if s.screen == Screen::Settings
            && s.settings_tab == SettingsTab::Appearance
            && s.theme_editor.take().is_some()
        {
            s.open_select = None;
            return true;
        }
        if s.screen != Screen::Main {
            s.screen = Screen::Main;
            s.recording_shortcut = None;
            s.shortcut_error = None;
            return true;
        }
        let had_library = !s.library_selection.is_empty() || s.library_anchor.is_some();
        let had_playlist_item = s.selected_playlist_item.take().is_some();
        if had_playlist_item || had_library {
            s.library_selection.clear();
            s.library_anchor = None;
            s.selected_playlist_item = None;
            if had_library && s.snap().preview.state != PlayState::Stopped {
                s.send(Command::StopPreview);
            }
            return true;
        }
        return false;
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
    let top = chrome::top_bar(s, k, p, cx, &mut layer);

    let main_col = col()
        .key("window")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg)
        .child(top)
        .child(
            el().key("titlebar-divider")
                .w_full()
                .h(Heights::DIVIDER)
                .fill(p.border)
                .shrink_by(0.0),
        )
        .child(body);

    // Root accepts file/folder drops anywhere in the window (core scans folders recursively).
    let mut root = el()
        .key("app")
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(main_col)
        .on_drop_files(|s: &mut AppState, paths: &[PathBuf], tx: &mut Tx| {
            if paths.is_empty() {
                return;
            }
            let n = paths.len();
            s.send(Command::ImportLocalFiles(paths.to_vec()));
            toast_info(
                s,
                tx,
                format!("Importing {}\u{2026}", plural(n, "dropped item")),
            );
        })
        .accepts_files(|path: &std::path::Path| path.is_file() || path.is_dir());

    // Toast floats below the titlebar at the top-right (see `chrome::toast_overlay`).
    if let Some(t) = chrome::toast_overlay(s, k, p, cx) {
        root = root.child(t);
    }

    if s.log_open {
        bars::log_dialog(s, k, p, &mut layer);
    }
    if let Some(confirm) = s.confirm.clone() {
        chrome::confirm_dialog(s.snap(), confirm, k, p, &mut layer);
    }

    rune_kit::root(root, layer)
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

    fn cover_pixels(n: u64) -> HashMap<TrackId, Pixels> {
        (1..=n)
            .map(|id| (id, Pixels::from_rgba(1, 1, vec![0, 0, 0, 255])))
            .collect()
    }

    #[test]
    fn wanted_covers_prioritize_visible_playlist_then_visible_library() {
        let visible = CoverVisibility {
            library: (1..=80).collect(),
            playlist: (1..=80).collect(),
        };
        let playlist = vec![40u64, 2, 70, 2, 999];
        let library: Vec<TrackId> = (1..=80).collect();
        let wanted = wanted_cover_ids(&visible, &playlist, &library, COVER_LIMIT);
        assert_eq!(wanted.len(), COVER_LIMIT);
        // Visible playlist items first (in playlist order), deduplicated, hiding invisible 999.
        assert_eq!(&wanted[..3], &[40, 2, 70]);
        // Then visible library ids in display order, skipping ids already included.
        assert_eq!(&wanted[3..8], &[1, 3, 4, 5, 6]);
        // Nothing is wanted when no rows report visibility.
        let empty = wanted_cover_ids(
            &CoverVisibility::default(),
            &playlist,
            &library,
            COVER_LIMIT,
        );
        assert!(empty.is_empty());
        // Playlist items are only wanted while visible in the Playlist panel.
        let one = CoverVisibility {
            playlist: [70].into_iter().collect(),
            ..Default::default()
        };
        assert_eq!(
            wanted_cover_ids(&one, &playlist, &library, COVER_LIMIT),
            vec![70]
        );
    }

    #[test]
    fn shared_track_stays_wanted_until_both_panels_hide_it() {
        let playlist = vec![7, 8];
        let library = vec![6, 7, 9];
        let mut vis = CoverVisibility {
            library: [7, 6].into_iter().collect(),
            playlist: [7].into_iter().collect(),
        };
        // Shared track 7 is wanted from the playlist first, then library-only 6.
        assert_eq!(
            wanted_cover_ids(&vis, &playlist, &library, COVER_LIMIT),
            vec![7, 6]
        );
        // The Playlist panel stops showing 7: the Library observer keeps it wanted.
        assert!(vis.set(CoverPanel::Playlist, 7, false));
        assert_eq!(
            wanted_cover_ids(&vis, &playlist, &library, COVER_LIMIT),
            vec![6, 7]
        );
        // Once the Library panel also removes it, 7 is no longer wanted.
        assert!(vis.set(CoverPanel::Library, 7, false));
        assert_eq!(
            wanted_cover_ids(&vis, &playlist, &library, COVER_LIMIT),
            vec![6]
        );
        // An observer removing a track the other panel keeps only clears its own set.
        assert!(!vis.set(CoverPanel::Playlist, 7, false));
        assert_eq!(vis.library, [6].into_iter().collect());
    }

    #[test]
    fn cover_visibility_tracks_panels_and_unmount_removes_ids() {
        let mut vis = CoverVisibility::default();
        assert!(vis.set(CoverPanel::Library, 3, true));
        assert!(!vis.set(CoverPanel::Library, 3, true));
        assert!(vis.set(CoverPanel::Playlist, 3, true));
        assert!(!vis.set(CoverPanel::Playlist, 3, true));
        assert!(vis.library.contains(&3) && vis.playlist.contains(&3));
        // Unmounting one panel's row (cleanup fires `visible = false`) keeps the other panel's.
        assert!(vis.set(CoverPanel::Playlist, 3, false));
        assert!(vis.library.contains(&3));
        assert!(!vis.playlist.contains(&3));
        assert!(!vis.set(CoverPanel::Playlist, 3, false));
        assert!(vis.set(CoverPanel::Library, 3, false));
        assert!(vis.library.is_empty());
    }

    #[test]
    fn stale_cover_visibility_is_pruned_when_rows_disappear() {
        let mut vis = CoverVisibility {
            library: [1, 2, 3].into_iter().collect(),
            playlist: [2, 9, 10].into_iter().collect(),
        };
        let library_ids: BTreeSet<TrackId> = [1, 2, 3, 4].into_iter().collect();
        let playlist_ids: BTreeSet<TrackId> = [2, 10].into_iter().collect();
        assert!(prune_cover_visibility(
            &mut vis,
            &library_ids,
            &playlist_ids
        ));
        assert_eq!(vis.library, [1, 2, 3].into_iter().collect());
        assert_eq!(vis.playlist, [2, 10].into_iter().collect());
        // Once clean, repeated polls report no change (no churn).
        assert!(!prune_cover_visibility(
            &mut vis,
            &library_ids,
            &playlist_ids
        ));
        // Switching to another scene drops the previous scene's playlist rows.
        let other_scene: BTreeSet<TrackId> = [1].into_iter().collect();
        assert!(prune_cover_visibility(&mut vis, &library_ids, &other_scene));
        assert!(vis.playlist.is_empty());
        assert_eq!(vis.library, [1, 2, 3].into_iter().collect());
    }

    #[test]
    fn lru_touch_moves_existing_ids_to_the_back() {
        let mut lru: VecDeque<TrackId> = VecDeque::from([1, 2, 3]);
        lru_touch(&mut lru, 2);
        assert_eq!(Vec::from_iter(lru.clone()), vec![1, 3, 2]);
        lru_touch(&mut lru, 4);
        assert_eq!(Vec::from_iter(lru), vec![1, 3, 2, 4]);
    }

    #[test]
    fn evict_covers_prefers_off_screen_entries_and_holds_the_cap() {
        let mut pixels = cover_pixels(64);
        let mut requested: BTreeSet<TrackId> = (1..=64).collect();
        let mut lru: VecDeque<TrackId> = (1..=64).collect();
        // Wanted ids 1..=3 sit at the oldest end; ids 4.. are off-screen. One eviction is
        // needed to make room for track 65; the oldest off-screen id (4) is evicted, not 1.
        let protect: BTreeSet<TrackId> = [1, 2, 3].into_iter().collect();
        let evicted = evict_covers(
            &mut pixels,
            &mut requested,
            &mut lru,
            &protect,
            COVER_LIMIT,
            COVER_LIMIT,
        );
        assert_eq!(evicted, vec![4]);
        assert!(!pixels.contains_key(&4));
        assert!(!requested.contains(&4));
        assert!(!lru.contains(&4));
        assert_eq!(pixels.len(), 63);
        assert_eq!(requested.len(), 63);
        assert!(pixels.contains_key(&1), "protected entries survive");
        assert_eq!(lru.front(), Some(&1));
    }

    #[test]
    fn evict_covers_still_evicts_when_every_entry_is_protected() {
        let mut pixels = cover_pixels(64);
        let mut requested: BTreeSet<TrackId> = (1..=64).collect();
        let mut lru: VecDeque<TrackId> = (1..=64).collect();
        let protect: BTreeSet<TrackId> = (1..=64).collect();
        let evicted = evict_covers(
            &mut pixels,
            &mut requested,
            &mut lru,
            &protect,
            COVER_LIMIT,
            COVER_LIMIT,
        );
        assert_eq!(
            evicted,
            vec![1],
            "the oldest entry is evicted when all are protected"
        );
        assert_eq!(pixels.len(), 63);
        assert_eq!(requested.len(), 63);
    }

    #[test]
    fn cover_lru_serves_more_than_64_tracks_with_bounded_caches() {
        // Simulate scrolling through 128 tracks in 20-row viewports with the Playlist panel
        // also observing a 4-item viewport of the same tracks: every track is requested at
        // least once while the requested and pixel caches never exceed COVER_LIMIT.
        let mut requested: BTreeSet<TrackId> = BTreeSet::new();
        let mut pixels: HashMap<TrackId, Pixels> = HashMap::new();
        let mut lru: VecDeque<TrackId> = VecDeque::new();
        let mut requested_once: BTreeSet<TrackId> = BTreeSet::new();
        let library: Vec<TrackId> = (1..=128).collect();
        for window_start in (1..=128u64).step_by(5) {
            let end = (window_start + 20).min(129);
            let visible = CoverVisibility {
                library: (window_start..end).collect(),
                playlist: (window_start..(window_start + 4).min(129)).collect(),
            };
            let wanted = wanted_cover_ids(&visible, &library, &library, COVER_LIMIT);
            let protect: BTreeSet<TrackId> = wanted.iter().copied().collect();
            for id in wanted {
                if pixels.contains_key(&id) || requested.contains(&id) {
                    lru_touch(&mut lru, id);
                    continue;
                }
                evict_covers(
                    &mut pixels,
                    &mut requested,
                    &mut lru,
                    &protect,
                    COVER_LIMIT,
                    COVER_LIMIT,
                );
                requested.insert(id);
                lru_touch(&mut lru, id);
                requested_once.insert(id);
            }
            // Deliver pixels for every requested cover (the core answers RequestCover even
            // when a previously evicted cover has to be re-sent).
            for id in &requested {
                if !pixels.contains_key(id) {
                    pixels.insert(*id, Pixels::from_rgba(1, 1, vec![0, 0, 0, 255]));
                    lru_touch(&mut lru, *id);
                }
            }
            assert!(requested.len() <= COVER_LIMIT, "requested cache cap");
            assert!(pixels.len() <= COVER_LIMIT, "pixel cache cap");
            let mut union: BTreeSet<TrackId> = requested.clone();
            union.extend(pixels.keys().copied());
            assert_eq!(lru.len(), union.len(), "LRU holds every cached id once");
        }
        assert_eq!(requested_once.len(), 128, "every track was requested");
    }

    #[test]
    fn toast_queue_shows_each_quick_push_in_order() {
        let mut toast: Option<ToastState> = None;
        let mut queue: VecDeque<QueuedToast> = VecDeque::new();
        queue_toast(
            &mut toast,
            &mut queue,
            ToastKind::Info,
            4.5,
            "first".into(),
            10.0,
        );
        queue_toast(
            &mut toast,
            &mut queue,
            ToastKind::Error,
            9.5,
            "second".into(),
            10.1,
        );
        // The first toast stays visible; the second waits in the queue instead of overwriting it.
        assert_eq!(toast.as_ref().unwrap().message, "first");
        assert_eq!(queue.len(), 1);
        assert!(!advance_toast(&mut toast, &mut queue, 14.0));
        assert!(advance_toast(&mut toast, &mut queue, 14.6));
        let t = toast.as_ref().unwrap();
        assert_eq!(t.message, "second");
        assert_eq!(t.kind, ToastKind::Error);
        assert!((t.expires_at - 24.1).abs() < 1e-9);
        assert!(queue.is_empty());
        // Once the queued toast expires too the visible toast clears.
        assert!(advance_toast(&mut toast, &mut queue, 24.2));
        assert!(toast.is_none());
        assert!(!advance_toast(&mut toast, &mut queue, 30.0));
    }

    #[test]
    fn toast_queue_is_bounded_and_prefers_errors() {
        let mut toast: Option<ToastState> = None;
        let mut queue: VecDeque<QueuedToast> = VecDeque::new();
        queue_toast(
            &mut toast,
            &mut queue,
            ToastKind::Info,
            4.0,
            "visible".into(),
            0.0,
        );
        for i in 0..TOAST_QUEUE_MAX {
            queue_toast(
                &mut toast,
                &mut queue,
                ToastKind::Warning,
                8.0,
                format!("warn {i}"),
                0.0,
            );
        }
        assert_eq!(queue.len(), TOAST_QUEUE_MAX);
        // A more severe toast replaces the oldest lowest-severity queued one ("warn 0").
        queue_toast(
            &mut toast,
            &mut queue,
            ToastKind::Error,
            9.5,
            "boom".into(),
            0.0,
        );
        assert_eq!(queue.len(), TOAST_QUEUE_MAX);
        assert!(queue.iter().any(|t| t.message == "boom"));
        assert!(!queue.iter().any(|t| t.message == "warn 0"));
        // Lower-severity toasts are dropped while the queue is full of higher severities.
        queue_toast(
            &mut toast,
            &mut queue,
            ToastKind::Success,
            3.2,
            "ok".into(),
            0.0,
        );
        queue_toast(
            &mut toast,
            &mut queue,
            ToastKind::Info,
            4.5,
            "late info".into(),
            0.0,
        );
        assert_eq!(queue.len(), TOAST_QUEUE_MAX);
        assert!(!queue.iter().any(|t| t.message == "ok"));
        assert!(!queue.iter().any(|t| t.message == "late info"));
    }

    #[test]
    fn unseen_notices_reads_history_oldest_first_and_falls_back_to_notice() {
        let n = |seq, level, msg: &str| Notice {
            seq,
            level,
            message: msg.into(),
        };
        let mut snap = Snapshot {
            recent_notices: vec![n(3, NoticeLevel::Info, "a"), n(4, NoticeLevel::Error, "b")],
            notice: Some(n(4, NoticeLevel::Error, "b")),
            ..Default::default()
        };
        let got = unseen_notices(&snap, 2);
        assert_eq!(got.iter().map(|n| n.seq).collect::<Vec<_>>(), vec![3, 4]);
        assert!(unseen_notices(&snap, 4).is_empty());
        // Only notices newer than the last shown seq are returned.
        snap.recent_notices.push(n(5, NoticeLevel::Success, "c"));
        snap.notice = Some(n(5, NoticeLevel::Success, "c"));
        let got = unseen_notices(&snap, 4);
        assert_eq!(got.iter().map(|n| n.seq).collect::<Vec<_>>(), vec![5]);
        // Fallback for demos/tests/snapshots that only set the single `notice` field.
        let mut only_latest = Snapshot {
            notice: Some(n(7, NoticeLevel::Warning, "w")),
            ..Default::default()
        };
        let got = unseen_notices(&only_latest, 6);
        assert_eq!(got.iter().map(|n| n.seq).collect::<Vec<_>>(), vec![7]);
        assert!(unseen_notices(&only_latest, 7).is_empty());
        // If the ring only carries older entries, a newer single `notice` is still shown.
        only_latest.recent_notices = vec![n(5, NoticeLevel::Info, "old")];
        let got = unseen_notices(&only_latest, 6);
        assert_eq!(got.iter().map(|n| n.seq).collect::<Vec<_>>(), vec![7]);
    }

    fn local_track(id: TrackId, path: &str) -> Track {
        Track {
            id,
            source: TrackSource::Local {
                path: PathBuf::from(path),
            },
            title: "Track".into(),
            channel: None,
            duration_ms: None,
            group_id: None,
        }
    }

    #[test]
    fn delete_key_confirms_library_selection_and_removes_playlist_item_at_its_index() {
        let pl = Playlist {
            id: 4,
            name: "Scene 1".into(),
            scene: Some("Scene 1".into()),
            mode: Default::default(),
            on_enter: Default::default(),
            items: vec![7, 9, 11],
            paused: false,
        };
        let lib: BTreeSet<TrackId> = [1, 3].into_iter().collect();
        // Library context: opens the confirmed removal dialog with the selected ids.
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Library,
                &lib,
                None,
                Some(&pl)
            ),
            Some(DeleteAction::ConfirmRemoveTracks(vec![1, 3]))
        );
        // Playlist context: removes the selected item from the playlist at the right index.
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Playlist,
                &BTreeSet::new(),
                Some(9),
                Some(&pl)
            ),
            Some(DeleteAction::RemoveFromPlaylist {
                playlist_id: 4,
                index: 1
            })
        );
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Playlist,
                &BTreeSet::new(),
                Some(7),
                Some(&pl)
            ),
            Some(DeleteAction::RemoveFromPlaylist {
                playlist_id: 4,
                index: 0
            })
        );
        // A selected playlist item missing from the playlist (or no playlist) is ignored.
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Playlist,
                &BTreeSet::new(),
                Some(999),
                Some(&pl)
            ),
            None
        );
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Playlist,
                &BTreeSet::new(),
                Some(9),
                None
            ),
            None
        );
    }

    #[test]
    fn delete_key_precedence_follows_the_selected_pane() {
        let pl = Playlist {
            id: 2,
            name: "Scene 2".into(),
            scene: Some("Scene 2".into()),
            mode: Default::default(),
            on_enter: Default::default(),
            items: vec![5, 8],
            paused: false,
        };
        let lib: BTreeSet<TrackId> = [5].into_iter().collect();
        // Both selections exist: the selected pane decides (never delete a library track while
        // the user's context is the playlist item, and vice versa).
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Library,
                &lib,
                Some(8),
                Some(&pl)
            ),
            Some(DeleteAction::ConfirmRemoveTracks(vec![5]))
        );
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Playlist,
                &lib,
                Some(8),
                Some(&pl)
            ),
            Some(DeleteAction::RemoveFromPlaylist {
                playlist_id: 2,
                index: 1
            })
        );
        // The Scenes pane has nothing deletable: with both selections it does nothing.
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Scenes,
                &lib,
                Some(8),
                Some(&pl)
            ),
            None
        );
        // With only one selection, the pane-mismatch fallbacks still act on it.
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Library,
                &BTreeSet::new(),
                Some(8),
                Some(&pl)
            ),
            Some(DeleteAction::RemoveFromPlaylist {
                playlist_id: 2,
                index: 1
            })
        );
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Playlist,
                &lib,
                None,
                Some(&pl)
            ),
            Some(DeleteAction::ConfirmRemoveTracks(vec![5]))
        );
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Scenes,
                &lib,
                None,
                Some(&pl)
            ),
            Some(DeleteAction::ConfirmRemoveTracks(vec![5]))
        );
    }

    #[test]
    fn delete_key_is_ignored_while_editing_in_overlays_or_off_the_main_screen() {
        let pl = Playlist {
            id: 1,
            name: "Scene 1".into(),
            scene: Some("Scene 1".into()),
            mode: Default::default(),
            on_enter: Default::default(),
            items: vec![4],
            paused: false,
        };
        let lib: BTreeSet<TrackId> = [4].into_iter().collect();
        // Typing in a text input.
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                true,
                PanelId::Library,
                &lib,
                Some(4),
                Some(&pl)
            ),
            None
        );
        // Menu, dropdown, confirm dialog or log open.
        assert_eq!(
            delete_action(
                Screen::Main,
                true,
                false,
                PanelId::Library,
                &lib,
                Some(4),
                Some(&pl)
            ),
            None
        );
        // Settings, Help, Shortcuts screens.
        for screen in [Screen::Settings, Screen::Help, Screen::Shortcuts] {
            assert_eq!(
                delete_action(
                    screen,
                    false,
                    false,
                    PanelId::Library,
                    &lib,
                    Some(4),
                    Some(&pl)
                ),
                None,
                "{screen:?}"
            );
        }
        // Nothing selected.
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Library,
                &BTreeSet::new(),
                None,
                Some(&pl)
            ),
            None
        );
        assert_eq!(
            delete_action(
                Screen::Main,
                false,
                false,
                PanelId::Playlist,
                &BTreeSet::new(),
                None,
                Some(&pl)
            ),
            None
        );
    }

    #[test]
    fn reused_track_id_for_new_source_drops_stale_cover_and_requests_it() {
        let lib = |path: &str| Library {
            tracks: vec![local_track(1, path)],
            groups: Vec::new(),
        };
        let mut keys: HashMap<TrackId, String> = HashMap::new();
        let mut pixels = cover_pixels(1);
        let mut requested: BTreeSet<TrackId> = [1].into_iter().collect();
        let mut lru: VecDeque<TrackId> = VecDeque::from([1]);
        // First sight of id 1 (local path A): the cached cover state is kept.
        let inv = sync_cover_keys(
            &lib("D:/Music/a.mp3"),
            &mut keys,
            &mut pixels,
            &mut requested,
            &mut lru,
        );
        assert!(inv.is_empty());
        assert_eq!(
            plan_cover_requests(&mut pixels, &mut requested, &mut lru, &[1]),
            Vec::<TrackId>::new()
        );
        assert!(pixels.contains_key(&1));
        // Same source on the next poll: nothing invalidated.
        let inv = sync_cover_keys(
            &lib("D:/Music/a.mp3"),
            &mut keys,
            &mut pixels,
            &mut requested,
            &mut lru,
        );
        assert!(inv.is_empty());
        assert!(pixels.contains_key(&1));
        // Id 1 is now reused for a different local file: stale pixels/request/LRU are dropped
        // and reported as invalidated for this tick.
        let inv = sync_cover_keys(
            &lib("D:/Music/b.mp3"),
            &mut keys,
            &mut pixels,
            &mut requested,
            &mut lru,
        );
        assert_eq!(inv.into_iter().collect::<Vec<_>>(), vec![1]);
        assert!(!pixels.contains_key(&1));
        assert!(!requested.contains(&1));
        assert!(!lru.contains(&1));
        assert_eq!(
            keys.get(&1).map(String::as_str),
            Some("local:d:/music/b.mp3")
        );
        // The new cover is requested again instead of being suppressed by the stale entry.
        assert_eq!(
            plan_cover_requests(&mut pixels, &mut requested, &mut lru, &[1]),
            vec![1]
        );
        assert!(requested.contains(&1));
        assert!(!pixels.contains_key(&1));
        // Keys for tracks that left the library are pruned.
        let inv = sync_cover_keys(
            &Library::default(),
            &mut keys,
            &mut pixels,
            &mut requested,
            &mut lru,
        );
        assert!(inv.is_empty());
        assert!(keys.is_empty());
    }

    #[test]
    fn scrub_override_clears_when_reached_stopped_failed_or_track_changes() {
        let pb = |state: PlayState, track: Option<TrackId>, position_ms: u64| PlaybackView {
            state,
            track_id: track,
            position_ms,
            ..Default::default()
        };
        let scrub = ScrubOverride {
            track_id: Some(7),
            target_ms: 30_000,
        };
        // Normal seek: stays while far from the target, clears once near it.
        assert!(!scrub_should_clear(
            &scrub,
            &pb(PlayState::Playing, Some(7), 5_000)
        ));
        assert!(!scrub_should_clear(
            &scrub,
            &pb(PlayState::Playing, Some(7), 28_499)
        ));
        assert!(scrub_should_clear(
            &scrub,
            &pb(PlayState::Playing, Some(7), 28_600)
        ));
        assert!(scrub_should_clear(
            &scrub,
            &pb(PlayState::Playing, Some(7), 31_499)
        ));
        // Paused near the target clears; paused far away keeps the target displayed.
        assert!(scrub_should_clear(
            &scrub,
            &pb(PlayState::Paused, Some(7), 30_000)
        ));
        assert!(!scrub_should_clear(
            &scrub,
            &pb(PlayState::Paused, Some(7), 10_000)
        ));
        // Stop or failure clears immediately even if the position never reached the target.
        assert!(scrub_should_clear(&scrub, &pb(PlayState::Stopped, None, 0)));
        assert!(scrub_should_clear(
            &scrub,
            &pb(PlayState::Stopped, Some(7), 5_000)
        ));
        // Track replacement clears even while playing at a far-away position.
        assert!(scrub_should_clear(
            &scrub,
            &pb(PlayState::Playing, Some(8), 5_000)
        ));
        assert!(scrub_should_clear(
            &scrub,
            &pb(PlayState::Playing, None, 5_000)
        ));
    }

    fn test_layout_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "omm-ui-layout-{}-{tag}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn layout_file_writes_atomically_replaces_and_removes() {
        let dir = test_layout_dir("atomic");
        let path = dir.join("nested").join("dock_layout.json");
        let first_layout = default_dock_for("v2");
        let first_json = serde_json::to_string_pretty(&first_layout).unwrap();
        write_layout_file(&path, &first_json).expect("first layout write");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), first_json);
        let parsed: DockLayout<PanelId> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed, first_layout);

        // A second save replaces the existing file atomically and leaves no temp file behind.
        let second_layout = default_dock_for("v3");
        let second_json = serde_json::to_string_pretty(&second_layout).unwrap();
        write_layout_file(&path, &second_json).expect("second layout write");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), second_json);
        let mut entries: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec!["dock_layout.json".to_string()]);

        // Removal is synchronous and idempotent.
        remove_layout_file(&path).expect("remove layout");
        assert!(!path.exists());
        remove_layout_file(&path).expect("removing a missing layout is fine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct TestDrafts {
        obs_host: TextEdit,
        obs_port: TextEdit,
        obs_password: TextEdit,
        obs_source: TextEdit,
        ytdlp: TextEdit,
    }

    impl TestDrafts {
        fn empty() -> Self {
            Self {
                obs_host: TextEdit::new(""),
                obs_port: TextEdit::new(""),
                obs_password: TextEdit::new(""),
                obs_source: TextEdit::new(""),
                ytdlp: TextEdit::new(""),
            }
        }

        fn sync(
            &mut self,
            baseline: &mut Option<DraftBaseline>,
            saved: &Settings,
            focus: DraftFocus,
        ) {
            let mut drafts = SettingsDrafts {
                obs_host: &mut self.obs_host,
                obs_port: &mut self.obs_port,
                obs_password: &mut self.obs_password,
                obs_source: &mut self.obs_source,
                ytdlp: &mut self.ytdlp,
            };
            sync_draft_texts(&mut drafts, focus, baseline, saved);
        }

        fn texts(&self) -> (String, String, String, String, String) {
            (
                self.obs_host.text.clone(),
                self.obs_port.text.clone(),
                self.obs_password.text.clone(),
                self.obs_source.text.clone(),
                self.ytdlp.text.clone(),
            )
        }
    }

    #[test]
    fn sync_drafts_first_sync_populates_all_fields() {
        let saved = Settings {
            obs_host: "10.0.0.5".into(),
            obs_port: 4460,
            obs_password: "s3cret".into(),
            obs_source_name: "Game Music".into(),
            ytdlp_path: "C:/tools/yt-dlp.exe".into(),
            ..Settings::default()
        };
        let mut drafts = TestDrafts::empty();
        let mut baseline = None;
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        assert_eq!(
            drafts.texts(),
            (
                "10.0.0.5".into(),
                "4460".into(),
                "s3cret".into(),
                "Game Music".into(),
                "C:/tools/yt-dlp.exe".into()
            )
        );
        assert_eq!(baseline, Some(DraftBaseline::from_settings(&saved)));
    }

    #[test]
    fn sync_drafts_preserves_unfocused_edits_across_unchanged_snapshots() {
        let saved = Settings {
            obs_host: "127.0.0.1".into(),
            obs_port: 4455,
            obs_password: "pw".into(),
            obs_source_name: "Scene Music".into(),
            ytdlp_path: "yt-dlp".into(),
            ..Settings::default()
        };
        let mut drafts = TestDrafts::empty();
        let mut baseline = None;
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        // The user edits host, then moves on to other fields (host is no longer focused).
        drafts.obs_host = TextEdit::new("192.168.1.20");
        drafts.obs_password = TextEdit::new("typed password");
        // Repeated snapshots with the same saved values (every 250 ms during playback).
        for _ in 0..5 {
            drafts.sync(&mut baseline, &saved, DraftFocus::default());
            assert_eq!(
                drafts.texts(),
                (
                    "192.168.1.20".into(),
                    "4455".into(),
                    "typed password".into(),
                    "Scene Music".into(),
                    "yt-dlp".into()
                )
            );
        }
    }

    #[test]
    fn sync_drafts_updates_only_the_field_whose_saved_value_changed() {
        let mut saved = Settings {
            obs_host: "127.0.0.1".into(),
            obs_port: 4455,
            obs_password: "pw".into(),
            obs_source_name: "Scene Music".into(),
            ytdlp_path: "yt-dlp".into(),
            ..Settings::default()
        };
        let mut drafts = TestDrafts::empty();
        let mut baseline = None;
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        // Unrelated edit in progress must survive another field's saved change.
        drafts.obs_host = TextEdit::new("edited host");
        saved.obs_port = 4460;
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        assert_eq!(drafts.obs_host.text, "edited host");
        assert_eq!(drafts.obs_port.text, "4460");
        assert_eq!(drafts.obs_password.text, "pw");
        // A focused field keeps what the user is typing even when its saved value changes.
        drafts.obs_password = TextEdit::new("typing now");
        saved.obs_password = "engine value".into();
        drafts.sync(
            &mut baseline,
            &saved,
            DraftFocus {
                obs_password: true,
                ..Default::default()
            },
        );
        assert_eq!(drafts.obs_password.text, "typing now");
        // An unfocused field whose saved value changed is refreshed from the snapshot.
        drafts.obs_source = TextEdit::new("stale source");
        saved.obs_source_name = "Scene Music".into();
        // (saved value equals baseline here, so the stale edit stays until the saved changes)
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        assert_eq!(drafts.obs_source.text, "stale source");
        saved.obs_source_name = "Stream Music".into();
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        assert_eq!(drafts.obs_source.text, "Stream Music");
    }

    #[test]
    fn sync_drafts_multi_field_edit_save_snapshot_keeps_fields_consistent() {
        let mut saved = Settings::default();
        let mut drafts = TestDrafts::empty();
        let mut baseline = None;
        drafts.sync(&mut baseline, &saved, DraftFocus::default());

        // Edit every field before pressing Save; intervening unchanged snapshots keep edits.
        drafts.obs_host = TextEdit::new("  localhost  ");
        drafts.obs_port = TextEdit::new(" 4460 ");
        drafts.obs_password = TextEdit::new("new password");
        drafts.obs_source = TextEdit::new(" Stream Music ");
        drafts.ytdlp = TextEdit::new(" C:/bin/yt-dlp.exe ");
        for _ in 0..3 {
            drafts.sync(&mut baseline, &saved, DraftFocus::default());
        }
        assert_eq!(
            drafts.texts(),
            (
                "  localhost  ".into(),
                " 4460 ".into(),
                "new password".into(),
                " Stream Music ".into(),
                " C:/bin/yt-dlp.exe ".into()
            )
        );

        // Save sends UpdateSettings; the normalized values come back in the next snapshot.
        let mut next = saved.clone();
        next.obs_host = drafts.obs_host.text.trim().to_string();
        next.obs_port = drafts.obs_port.text.trim().parse().unwrap();
        next.obs_password = drafts.obs_password.text.clone();
        next.obs_source_name = drafts.obs_source.text.trim().to_string();
        next.ytdlp_path = drafts.ytdlp.text.trim().to_string();
        next.normalize();
        saved = next;
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        let expected = (
            "localhost".to_string(),
            "4460".to_string(),
            "new password".to_string(),
            "Stream Music".to_string(),
            "C:/bin/yt-dlp.exe".to_string(),
        );
        assert_eq!(drafts.texts(), expected);
        // A following unchanged snapshot keeps the synced values.
        drafts.sync(&mut baseline, &saved, DraftFocus::default());
        assert_eq!(drafts.texts(), expected);
    }

    #[test]
    fn update_settings_composes_sequential_and_volume_edits() {
        let base = Settings::default();

        // Two pointer-toggle edits within one poll window compose instead of reverting.
        let first = compose_settings(&base, |st| st.pause_crossfade = false);
        let second = compose_settings(&first, |st| st.track_crossfade = false);
        assert!(!second.pause_crossfade);
        assert!(!second.track_crossfade);

        // A volume change stays in the optimistic base so a following theme edit keeps it.
        let with_volume = settings_with_volume(&base, 0.35).expect("finite volume");
        assert!((with_volume.volume - 0.35).abs() < f32::EPSILON);
        let themed = compose_settings(&with_volume, |st| st.theme = "mocha".into());
        assert!((themed.volume - 0.35).abs() < f32::EPSILON);
        assert_eq!(themed.theme, "mocha");

        // Preview volume is clamped/finite like the engine and preserved by later edits.
        assert!(settings_with_volume(&base, f32::NAN).is_none());
        assert!(settings_with_preview_volume(&base, f32::INFINITY).is_none());
        let preview = settings_with_preview_volume(&base, 2.5).expect("finite preview volume");
        assert_eq!(preview.preview_volume, 1.0);
        let after_theme = compose_settings(&preview, |st| st.theme = "latte".into());
        assert_eq!(after_theme.preview_volume, 1.0);

        // Fresh defaults use the OBS plugin (direct) route; route changes compose on the
        // optimistic overlay just like other settings.
        assert_eq!(base.audio_route, AudioRoute::ObsPlugin);
        let cable = compose_settings(&base, |st| st.audio_route = AudioRoute::Cable);
        assert_eq!(cable.audio_route, AudioRoute::Cable);
        let after_volume = compose_settings(&cable, |st| st.volume = 0.4);
        assert_eq!(after_volume.audio_route, AudioRoute::Cable);
        assert_eq!(
            compose_settings(&cable, |st| st.theme = "mocha".into()).audio_route,
            AudioRoute::Cable
        );
        // Route changes never touch the explicit output-device choice flag.
        assert!(!cable.output_device_selected);
    }

    #[test]
    fn changing_output_device_marks_it_explicitly_selected() {
        let base = Settings::default();
        assert!(!base.output_device_selected);

        // Unchanged output device keeps the existing flag (false on fresh defaults).
        let other = compose_settings(&base, |st| st.theme = "mocha".into());
        assert!(!other.output_device_selected);

        // Changing to a device or to the Windows default marks the choice explicit.
        let changed = compose_settings(&base, |st| {
            st.output_device = Some("cable-id".into());
            st.output_device_name = "CABLE Input".into();
        });
        assert!(changed.output_device_selected);
        let cleared = compose_settings(&changed, |st| {
            st.output_device = None;
            st.output_device_name.clear();
        });
        assert!(cleared.output_device_selected);
    }

    #[test]
    fn visible_scenes_keep_obs_order_and_drop_exact_excluded_names() {
        let scenes: Vec<String> = ["Scene 1", "Scene 2", "scene 2", "Scene 3"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let settings = Settings {
            source_excluded_scenes: vec!["Scene 2".into()],
            ..Settings::default()
        };
        assert_eq!(
            visible_scene_names(&settings, &scenes),
            vec![
                "Scene 1".to_string(),
                "scene 2".to_string(),
                "Scene 3".to_string()
            ]
        );
        // Exclusion is exact/case-sensitive; unknown names change nothing.
        assert_eq!(visible_scene_names(&Settings::default(), &scenes), scenes);
        let unknown = Settings {
            source_excluded_scenes: vec!["Not a scene".into()],
            ..Settings::default()
        };
        assert_eq!(visible_scene_names(&unknown, &scenes), scenes);
    }

    #[test]
    fn selected_scene_falls_back_past_excluded_or_missing_scenes() {
        let scenes: Vec<String> = ["Scene 1", "Scene 2", "Scene 3"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let excluded = vec!["Scene 2".to_string()];
        // A valid visible selection stays even when the live scene differs.
        assert_eq!(
            valid_selected_scene(Some("Scene 3"), &scenes, Some("Scene 1"), &excluded),
            Some("Scene 3")
        );
        // An excluded selection falls back to the current scene when it is visible.
        assert_eq!(
            valid_selected_scene(Some("Scene 2"), &scenes, Some("Scene 1"), &excluded),
            Some("Scene 1")
        );
        // An excluded current scene falls back to the first visible scene in OBS order.
        assert_eq!(
            valid_selected_scene(Some("Scene 2"), &scenes, Some("Scene 2"), &excluded),
            Some("Scene 1")
        );
        // Missing selections and current scenes are treated as invalid.
        assert_eq!(
            valid_selected_scene(Some("Gone"), &scenes, Some("Scene 2"), &excluded),
            Some("Scene 1")
        );
        assert_eq!(
            valid_selected_scene(None, &scenes, Some("Gone"), &excluded),
            Some("Scene 1")
        );
        // Nothing selectable -> None (all scenes excluded, or no scenes reported).
        assert_eq!(
            valid_selected_scene(
                Some("Scene 1"),
                &scenes,
                Some("Scene 1"),
                &["Scene 1".into(), "Scene 2".into(), "Scene 3".into()]
            ),
            None
        );
        assert_eq!(valid_selected_scene(None, &[], Some("Scene 1"), &[]), None);
    }

    fn test_playlist(id: PlaylistId, scene: &str) -> Playlist {
        Playlist {
            id,
            name: scene.to_string(),
            scene: Some(scene.to_string()),
            mode: Default::default(),
            on_enter: Default::default(),
            items: Vec::new(),
            paused: false,
        }
    }

    #[test]
    fn active_playlist_ignores_excluded_scenes() {
        let mut snap = Snapshot {
            playlists: vec![test_playlist(1, "Scene 1"), test_playlist(2, "Scene 2")],
            ..Snapshot::default()
        };
        snap.obs.scenes = vec!["Scene 1".into(), "Scene 2".into()];
        snap.obs.current_scene = Some("Scene 1".into());

        // Playing playlist 1 is active; stopping falls back to the live scene's playlist.
        snap.playback.playlist_id = Some(1);
        assert_eq!(active_playlist_id(&snap), Some(1));
        snap.playback.playlist_id = None;
        assert_eq!(active_playlist_id(&snap), Some(1));

        // An excluded playing playlist is not active; the fallback skips the excluded
        // current scene (None) but resolves a visible current scene's playlist.
        let excluded_scene1 = vec!["Scene 1".to_string()];
        snap.playback.playlist_id = Some(1);
        assert_eq!(active_playlist_id_excluding(&snap, &excluded_scene1), None);
        snap.obs.current_scene = Some("Scene 2".into());
        assert_eq!(
            active_playlist_id_excluding(&snap, &excluded_scene1),
            Some(2)
        );

        // A stopped fallback on an excluded current scene yields no active playlist.
        snap.playback.playlist_id = None;
        snap.obs.current_scene = Some("Scene 1".into());
        assert_eq!(active_playlist_id_excluding(&snap, &excluded_scene1), None);

        // The snapshot-settings wrapper honors saved exclusions too.
        snap.settings.source_excluded_scenes = vec!["Scene 1".into()];
        assert_eq!(active_playlist_id(&snap), None);
        snap.playback.playlist_id = Some(1);
        assert_eq!(active_playlist_id(&snap), None);
        // A non-excluded playback playlist still wins over an excluded current scene.
        snap.playback.playlist_id = Some(2);
        assert_eq!(active_playlist_id(&snap), Some(2));
    }

    #[test]
    fn pending_settings_clear_on_matching_snapshot_or_timeout() {
        let base = Settings::default();
        let changed = compose_settings(&base, |st| st.track_crossfade = false);
        let t0 = Instant::now();
        let pending = PendingSettings {
            settings: changed.clone(),
            at: t0,
        };
        // Older/mismatched snapshot: keep the overlay while within the timeout.
        assert!(!pending_settings_should_clear(
            &pending,
            &base,
            t0 + Duration::from_millis(200),
            PENDING_SETTINGS_TIMEOUT,
        ));
        // Matching engine snapshot clears it immediately.
        assert!(pending_settings_should_clear(
            &pending,
            &changed,
            t0 + Duration::from_millis(1),
            PENDING_SETTINGS_TIMEOUT,
        ));
        // An engine-normalized/divergent snapshot cannot stay masked past the timeout.
        assert!(pending_settings_should_clear(
            &pending,
            &base,
            t0 + PENDING_SETTINGS_TIMEOUT,
            PENDING_SETTINGS_TIMEOUT,
        ));
    }
}
