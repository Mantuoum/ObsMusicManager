//! The core engine thread: owns all state, handles commands from the UI, pumps
//! audio/source/OBS events through one internal channel, ticks every 250 ms for
//! progress + debounced saves, and publishes a fresh `Snapshot` after every change.
//!
//! Nothing in here blocks the UI thread: the UI only sends `Command`s and reads the
//! shared snapshot slot.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};

use crate::api::{
    is_builtin_theme_id, AudioView, Command, CoverImage, CustomTheme, JobView, Library, LogLine,
    ObsState, PlayState, PlaybackMode, PlaybackView, Playlist, PlaylistId, SceneTransition,
    Settings, Snapshot, ThemeNotice, TrackId, TrackSource, YtdlpInstallState, YtdlpInstallView,
};
use crate::audio::{self, AudioCommand, AudioEvent, AudioHandle};
use crate::obs::{self, ObsCommand, ObsConfig, ObsEvent, ObsHandle};
use crate::source::{self, SourceEvent, StreamInput, YoutubeInfo};
use crate::storage;

use super::library as lib_logic;
use super::player::{self, PlaylistRuntime, ResumePoint, Rng};
use super::playlists as pl_logic;

/// Progress / debounce tick.
const TICK_MS: u64 = 250;
/// Persisted state is written at most once per this interval after becoming dirty.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// Ring size for the log view.
const MAX_LOGS: usize = 200;
/// At most this many entries are taken from an expanded YouTube playlist.
const YT_PLAYLIST_CAP: usize = 300;
/// Cover size (square, pixels) requested from the cover loader.
const COVER_SIZE: u32 = 96;
/// Covers kept in memory; the oldest inserted entry is evicted first.
const COVER_CACHE_CAP: usize = 64;

pub(crate) type SnapSlot = Arc<Mutex<Arc<Snapshot>>>;

/// Everything that arrives on the engine's internal event channel, in order.
#[derive(Debug)]
pub(crate) enum InternalEvent {
    Audio(AudioEvent),
    Source {
        generation: u64,
        event: SourceEvent,
    },
    Obs(ObsEvent),
    YoutubeResolved {
        url: String,
        result: Result<YoutubeInfo, String>,
    },
    YtdlpInstalled {
        result: Result<PathBuf, String>,
    },
    CoverLoaded {
        track_id: TrackId,
        cover: Option<Arc<CoverImage>>,
    },
}

/// The voice that is currently loaded in the audio worker (playing or paused).
#[derive(Clone, Debug)]
struct Current {
    playlist_id: PlaylistId,
    track_id: TrackId,
    /// Offset the current source was started at; position = base + audio frames.
    base_offset_ms: u64,
    /// Monotonic id of this source; stale source failures are ignored by generation.
    generation: u64,
}

/// Which persisted documents need writing.
#[derive(Clone, Copy, Debug, Default)]
struct Dirty {
    settings: bool,
    library: bool,
    playlists: bool,
}

impl Dirty {
    fn any(&self) -> bool {
        self.settings || self.library || self.playlists
    }
}

pub(crate) struct Engine {
    // ----- persisted state -----
    dir: PathBuf,
    library: Library,
    playlists: Vec<Playlist>,
    settings: Settings,

    // ----- snapshot-visible views -----
    obs: ObsState,
    playback: PlaybackView,
    audio: AudioView,
    jobs: Vec<JobView>,
    logs: Vec<LogLine>,
    covers: BTreeMap<TrackId, Arc<CoverImage>>,
    ytdlp_install: Option<YtdlpInstallView>,
    custom_themes: Vec<CustomTheme>,
    theme_notice: Option<ThemeNotice>,

    // ----- runtime state -----
    /// Monotonic sequence for `theme_notice` (starts at 1).
    theme_notice_seq: u64,
    /// Tracks with a cover load in flight (worker thread running).
    cover_inflight: HashSet<TrackId>,
    /// Tracks whose cover load found nothing; never retried.
    cover_missing: HashSet<TrackId>,
    /// Insertion order of `covers` for oldest-first eviction.
    cover_order: VecDeque<TrackId>,
    /// Job id of the running yt-dlp install (if any).
    ytdlp_job: Option<u64>,
    runtimes: HashMap<PlaylistId, PlaylistRuntime>,
    /// OBS program scene that currently drives playback (None until OBS tells us).
    live_scene: Option<String>,
    /// Voice loaded in the audio worker.
    current: Option<Current>,
    /// The only `TrackEnded` the engine ever expects without an active voice: the
    /// mixer emits exactly one right after a `DeviceError` that hit an active voice.
    /// That end may arrive after a command already started a new voice, so it is
    /// swallowed before `current` is consulted.
    ///
    /// Everything else needs no stale tracking: `Play` replaces an active voice
    /// silently (no `TrackEnded`), and `Stop` is only sent when the engine is going
    /// silent (its single `TrackEnded` arrives while `current` is `None` and is
    /// ignored).
    stale_ends: u32,
    /// Source failure recorded for the current voice (generation, message).
    pending_source_error: Option<(u64, String)>,
    /// Consecutive track failures since the last natural end / user play / scene change.
    consecutive_failures: u32,
    /// Set by `Stop`; cleared by user play intent or a scene change.
    manual_stopped: bool,
    rng: Rng,
    next_job_id: u64,
    next_generation: u64,
    /// Pending resolver jobs: job id → URL being resolved.
    pending_jobs: HashMap<u64, String>,

    // ----- persistence bookkeeping -----
    dirty: Dirty,
    last_save: Instant,

    // ----- wiring -----
    ev_tx: Sender<InternalEvent>,
    ev_rx: Receiver<InternalEvent>,
    cmd_rx: Receiver<Command>,
    audio_cmd: Sender<AudioCommand>,
    frames_played: Arc<AtomicU64>,
    obs_cmd: Sender<ObsCommand>,
    snap_slot: SnapSlot,
}

// ---------------------------------------------------------------------------
// Bootstrap
// ---------------------------------------------------------------------------

impl Engine {
    /// Load persisted state, spawn the audio/OBS workers, resolve the output device
    /// and connect OBS. All blocking setup happens here, before the loop starts.
    pub(crate) fn bootstrap(
        dir: PathBuf,
        snap_slot: SnapSlot,
        cmd_rx: Receiver<Command>,
    ) -> Engine {
        let _ = std::fs::create_dir_all(&dir);

        let mut settings = storage::load_settings(&dir);
        let library = storage::load_library(&dir);
        let mut playlists = storage::load_playlists(&dir);
        // Playlist items that reference tracks no longer in the library are pruned
        // (and duplicate ids collapsed) once the library is known.
        for p in playlists.iter_mut() {
            pl_logic::prune_items(p, &library);
        }
        // Every playlist belongs to one OBS scene; storage normalization already
        // drops unbound/duplicate-scene entries, this is the defensive pass.
        let loaded_playlists = playlists.len();
        pl_logic::normalize_playlists(&mut playlists);
        let dropped_playlists = loaded_playlists.saturating_sub(playlists.len());
        settings.normalize();

        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<InternalEvent>();

        // --- audio worker + event pump ---
        let AudioHandle {
            cmd_tx: audio_cmd,
            frames_played,
            events: audio_events,
        } = audio::spawn();
        {
            let tx = ev_tx.clone();
            let _ = std::thread::Builder::new()
                .name("omm-audio-ev".into())
                .spawn(move || {
                    while let Ok(ev) = audio_events.recv() {
                        if tx.send(InternalEvent::Audio(ev)).is_err() {
                            break;
                        }
                    }
                });
        }

        // --- OBS worker + event pump ---
        let ObsHandle {
            cmd_tx: obs_cmd,
            events: obs_events,
        } = obs::spawn();
        {
            let tx = ev_tx.clone();
            let _ = std::thread::Builder::new()
                .name("omm-obs-ev".into())
                .spawn(move || {
                    while let Ok(ev) = obs_events.recv() {
                        if tx.send(InternalEvent::Obs(ev)).is_err() {
                            break;
                        }
                    }
                });
        }

        // --- output device selection (blocking; before the loop) ---
        let mut dirty = Dirty::default();
        if settings.output_device.is_none() {
            if let Some(dev) = audio::find_cable_render_device() {
                settings.output_device = Some(dev.id);
                settings.output_device_name = dev.name;
                dirty.settings = true;
            }
        }
        match audio::list_output_devices() {
            Ok(devices) => {
                if let Some(id) = settings.output_device.as_deref() {
                    if let Some(dev) = devices.iter().find(|d| d.id == id) {
                        if settings.output_device_name != dev.name {
                            settings.output_device_name = dev.name.clone();
                            dirty.settings = true;
                        }
                    }
                } else if let Some(dev) = devices.iter().find(|d| d.is_default) {
                    if settings.output_device_name != dev.name {
                        settings.output_device_name = dev.name.clone();
                        dirty.settings = true;
                    }
                }
            }
            Err(_) => {
                // Device list unavailable: keep what we have; the audio worker will
                // report DeviceStarted / DeviceError.
            }
        }

        let _ = audio_cmd.send(AudioCommand::SetDevice(settings.output_device.clone()));
        let _ = audio_cmd.send(AudioCommand::SetVolume(settings.volume));

        // --- OBS connect (the worker retries with its own backoff) ---
        let capture_device_id = audio::find_capture_device("cable output")
            .or_else(|| audio::find_capture_device("cable"))
            .map(|d| d.id);
        let _ = obs_cmd.send(ObsCommand::Connect(ObsConfig {
            host: settings.obs_host.clone(),
            port: settings.obs_port,
            password: settings.obs_password.clone(),
            source_name: settings.obs_source_name.clone(),
            capture_device_id,
        }));

        let audio_view = AudioView {
            device_name: settings.output_device_name.clone(),
            device_ok: false,
            message: None,
        };

        let mut engine = Engine {
            dir,
            library,
            playlists,
            settings,
            obs: ObsState::default(),
            playback: PlaybackView::default(),
            audio: audio_view,
            jobs: Vec::new(),
            logs: Vec::new(),
            covers: BTreeMap::new(),
            ytdlp_install: None,
            custom_themes: Vec::new(),
            theme_notice: None,
            theme_notice_seq: 1,
            cover_inflight: HashSet::new(),
            cover_missing: HashSet::new(),
            cover_order: VecDeque::new(),
            ytdlp_job: None,
            runtimes: HashMap::new(),
            live_scene: None,
            current: None,
            stale_ends: 0,
            pending_source_error: None,
            consecutive_failures: 0,
            manual_stopped: false,
            rng: Rng::from_entropy(),
            next_job_id: 1,
            next_generation: 1,
            pending_jobs: HashMap::new(),
            dirty,
            last_save: Instant::now(),
            ev_tx,
            ev_rx,
            cmd_rx,
            audio_cmd,
            frames_played,
            obs_cmd,
            snap_slot,
        };
        // Custom themes: load every valid `themes/*.json` (bad files are logged and
        // skipped), then make sure the selected theme still exists (built-in or
        // custom), falling back to Graphite before the first save/publish.
        let _ = engine.load_themes_into_state();
        let theme_count = engine.custom_themes.len();
        engine.log("info", format!("Custom themes: {theme_count} loaded"));
        let loaded = format!(
            "Loaded {} track(s) and {} playlist(s) from {}",
            engine.library.tracks.len(),
            engine.playlists.len(),
            engine.dir.display()
        );
        engine.log("info", loaded);
        if dropped_playlists > 0 {
            engine.log(
                "info",
                format!("Dropped {dropped_playlists} playlist(s) without a scene binding"),
            );
        }
        engine
    }

    /// Main loop: commands, internal events, and a 250 ms tick.
    pub(crate) fn run(&mut self) {
        let tick = crossbeam_channel::tick(Duration::from_millis(TICK_MS));
        loop {
            crossbeam_channel::select! {
                recv(self.cmd_rx) -> msg => match msg {
                    Ok(cmd) => {
                        self.handle_command(cmd);
                        self.publish();
                    }
                    Err(_) => break, // UI handle dropped
                },
                recv(self.ev_rx) -> msg => match msg {
                    Ok(ev) => {
                        self.handle_internal(ev);
                        self.publish();
                    }
                    Err(_) => break,
                },
                recv(tick) -> _ => self.on_tick(),
            }
        }
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.flush_saves();
        self.stop_voice();
        let _ = self.audio_cmd.send(AudioCommand::Shutdown);
        let _ = self.obs_cmd.send(ObsCommand::Shutdown);
    }

    // ------------------------------------------------------------------ logging / publishing

    fn log<S: Into<String>>(&mut self, level: &str, text: S) {
        let text = text.into();
        eprintln!("[omm] {level}: {text}");
        self.logs.push(LogLine {
            level: level.to_string(),
            text,
        });
        if self.logs.len() > MAX_LOGS {
            let overflow = self.logs.len() - MAX_LOGS;
            self.logs.drain(0..overflow);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            library: self.library.clone(),
            playlists: self.playlists.clone(),
            settings: self.settings.clone(),
            obs: self.obs.clone(),
            playback: self.playback.clone(),
            audio: self.audio.clone(),
            jobs: self.jobs.clone(),
            logs: self.logs.clone(),
            covers: self.covers.clone(),
            ytdlp_install: self.ytdlp_install.clone(),
            custom_themes: self.custom_themes.clone(),
            theme_notice: self.theme_notice.clone(),
        }
    }

    pub(crate) fn publish(&self) {
        let snap = Arc::new(self.snapshot());
        match self.snap_slot.lock() {
            Ok(mut guard) => *guard = snap,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                *guard = snap;
            }
        }
    }

    // ------------------------------------------------------------------ tick / saves

    fn on_tick(&mut self) {
        let now = Instant::now();
        if self.dirty.any() && now.duration_since(self.last_save) >= SAVE_DEBOUNCE {
            self.flush_saves();
            self.last_save = now;
        }
        if self.playback.state == PlayState::Playing && self.current.is_some() {
            self.refresh_position();
            self.publish();
        }
    }

    fn flush_saves(&mut self) {
        if self.dirty.settings {
            let res = storage::save_settings(&self.dir, &self.settings);
            match res {
                Ok(()) => self.dirty.settings = false,
                Err(e) => self.log("error", format!("Failed to save settings.json: {e}")),
            }
        }
        if self.dirty.library {
            let res = storage::save_library(&self.dir, &self.library);
            match res {
                Ok(()) => self.dirty.library = false,
                Err(e) => self.log("error", format!("Failed to save library.json: {e}")),
            }
        }
        if self.dirty.playlists {
            let res = storage::save_playlists(&self.dir, &self.playlists);
            match res {
                Ok(()) => self.dirty.playlists = false,
                Err(e) => self.log("error", format!("Failed to save playlists.json: {e}")),
            }
        }
    }

    // ------------------------------------------------------------------ small lookups / helpers

    fn playlist_index(&self, id: PlaylistId) -> Option<usize> {
        self.playlists.iter().position(|p| p.id == id)
    }

    fn playlist(&self, id: PlaylistId) -> Option<&Playlist> {
        self.playlists.iter().find(|p| p.id == id)
    }

    fn playlist_name(&self, id: PlaylistId) -> String {
        self.playlist(id)
            .map(|p| p.name.clone())
            .unwrap_or_default()
    }

    /// The playlist bound to the live scene (if any).
    fn live_playlist_id(&self) -> Option<PlaylistId> {
        let scene = self.live_scene.as_deref()?;
        self.playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some(scene))
            .map(|p| p.id)
    }

    fn frames_ms(&self) -> u64 {
        self.frames_played.load(Ordering::Relaxed) * 1000 / audio::SAMPLE_RATE as u64
    }

    fn refresh_position(&mut self) {
        if let Some(cur) = &self.current {
            self.playback.position_ms = cur.base_offset_ms.saturating_add(self.frames_ms());
        }
    }

    fn current_position_ms(&self) -> u64 {
        match &self.current {
            Some(cur) => cur.base_offset_ms.saturating_add(self.frames_ms()),
            None => self.playback.position_ms,
        }
    }

    /// Remember where the loaded voice is, in its playlist's runtime `saved` slot.
    fn save_current_to_runtime(&mut self) {
        if let Some(cur) = self.current.clone() {
            if self.playlists.iter().any(|p| p.id == cur.playlist_id) {
                let position_ms = self.current_position_ms();
                let rt = self.runtimes.entry(cur.playlist_id).or_default();
                rt.saved = Some(ResumePoint {
                    track_id: cur.track_id,
                    position_ms,
                });
            }
        }
    }

    /// Forget the active voice without telling the audio worker anything.
    ///
    /// Used when the next thing sent to the mixer replaces or drops the voice
    /// itself: `Play` replaces an active voice immediately and silently (no
    /// `TrackEnded`), and `SetDevice` drops it silently as well.
    fn release_voice(&mut self) {
        self.current = None;
        self.pending_source_error = None;
    }

    /// Go silent: ask the mixer to fade the active voice out and forget it here.
    /// The fade emits one `TrackEnded` ~10 ms later; since `current` is already
    /// `None`, that event is ignored. Use this only when no new track starts right
    /// away — switching tracks uses `start_track`, whose `Play` replaces the voice
    /// silently (a `Stop` immediately followed by `Play` would be replaced before
    /// its fade completes and could leave an unpredictable late `TrackEnded`).
    fn stop_voice(&mut self) {
        self.silence_voice(None);
    }

    /// Go silent for a scene switch: with a crossfade (`Some(ms)`, ms > 0) the
    /// active voice fades out over `ms` instead of the quick stop fade.
    fn silence_voice(&mut self, crossfade_ms: Option<u32>) {
        if self.current.take().is_some() {
            self.pending_source_error = None;
            let cmd = match crossfade_ms {
                Some(ms) if ms > 0 => AudioCommand::FadeOut { duration_ms: ms },
                _ => AudioCommand::Stop,
            };
            let _ = self.audio_cmd.send(cmd);
        }
    }

    // ------------------------------------------------------------------ themes

    /// True when `id` is a built-in palette or a currently loaded custom theme
    /// (case-insensitive).
    fn is_known_theme(&self, id: &str) -> bool {
        let id = id.trim();
        is_builtin_theme_id(id)
            || self
                .custom_themes
                .iter()
                .any(|t| t.id.eq_ignore_ascii_case(id))
    }

    /// Reset the selected theme to Graphite when it is neither built-in nor a loaded
    /// custom theme. Returns the old (missing) id so callers can mention the fallback.
    fn reconcile_selected_theme(&mut self) -> Option<String> {
        if self.is_known_theme(&self.settings.theme) {
            return None;
        }
        let old = self.settings.theme.clone();
        self.settings.theme = "graphite".into();
        self.dirty.settings = true;
        self.log("warn", format!("Theme \"{old}\" not found; using Graphite"));
        Some(old)
    }

    /// (Re)load `config/themes/*.json`, log one warning per rejected file, reconcile
    /// the selected theme and return `(warning count, reset missing id)`.
    fn load_themes_into_state(&mut self) -> (usize, Option<String>) {
        let (themes, warnings) = storage::load_custom_themes(&self.dir);
        for warning in &warnings {
            self.log("warn", warning.clone());
        }
        let warning_count = warnings.len();
        self.custom_themes = themes;
        let reset = self.reconcile_selected_theme();
        (warning_count, reset)
    }

    /// Reload themes from disk and return the warning count.
    fn refresh_custom_themes(&mut self) -> usize {
        self.load_themes_into_state().0
    }

    /// Publish a theme command result/failure as `Snapshot.theme_notice` with a new
    /// monotonic sequence number, and log it.
    fn set_theme_notice(&mut self, ok: bool, message: String) {
        let seq = self.theme_notice_seq;
        self.theme_notice_seq = self.theme_notice_seq.wrapping_add(1);
        if ok {
            self.log("info", message.clone());
        } else {
            self.log("warn", message.clone());
        }
        self.theme_notice = Some(ThemeNotice { seq, ok, message });
    }

    // ------------------------------------------------------------------ fades

    /// Crossfade length for an OBS scene switch: `Some(ms)` only when the
    /// setting is Crossfade with a non-zero duration; `None` means cut.
    fn scene_crossfade_ms(&self) -> Option<u32> {
        match self.settings.scene_transition {
            SceneTransition::Crossfade if self.settings.scene_transition_ms > 0 => {
                Some(self.settings.scene_transition_ms)
            }
            _ => None,
        }
    }

    /// Pause fade length: the shared transition duration when the pause fade toggle
    /// is on and the duration is non-zero; `None` means instant pause/resume.
    fn pause_fade_ms(&self) -> Option<u32> {
        if self.settings.pause_crossfade && self.settings.scene_transition_ms > 0 {
            Some(self.settings.scene_transition_ms)
        } else {
            None
        }
    }

    /// Track-change fade length: the shared transition duration when the track fade
    /// toggle is on and the duration is non-zero; `None` means an immediate switch.
    fn track_fade_ms(&self) -> Option<u32> {
        if self.settings.track_crossfade && self.settings.scene_transition_ms > 0 {
            Some(self.settings.scene_transition_ms)
        } else {
            None
        }
    }

    /// Pause the live voice: ramp to silence when the pause fade is enabled, else
    /// freeze it instantly.
    fn send_pause_voice(&self) {
        let cmd = match self.pause_fade_ms() {
            Some(ms) => AudioCommand::FadePause { duration_ms: ms },
            None => AudioCommand::SetPaused(true),
        };
        let _ = self.audio_cmd.send(cmd);
    }

    /// Resume the live voice: ramp back from silence when the pause fade is enabled,
    /// else unfreeze instantly.
    fn send_resume_voice(&self) {
        let cmd = match self.pause_fade_ms() {
            Some(ms) => AudioCommand::FadeResume { duration_ms: ms },
            None => AudioCommand::SetPaused(false),
        };
        let _ = self.audio_cmd.send(cmd);
    }

    /// Clear the track fields of the playback view (keeps `playlist_id` / `scene`).
    fn clear_playback_track(&mut self) {
        self.playback.state = PlayState::Stopped;
        self.playback.track_id = None;
        self.playback.title.clear();
        self.playback.duration_ms = None;
        self.playback.position_ms = 0;
        self.pending_source_error = None;
    }

    /// Live playlist is known but silent (paused, empty, all failed, ...).
    fn set_silent(&mut self, pid: PlaylistId) {
        self.clear_playback_track();
        self.playback.playlist_id = Some(pid);
        self.playback.scene = self.live_scene.clone();
    }

    fn set_active_runtime(&mut self, pid: Option<PlaylistId>) {
        for (id, rt) in self.runtimes.iter_mut() {
            rt.active = Some(*id) == pid;
        }
        if let Some(pid) = pid {
            self.runtimes.entry(pid).or_default().active = true;
        }
    }

    fn begin_user_playback(&mut self) {
        if std::mem::take(&mut self.manual_stopped) {
            self.log("info", "Resuming playback after stop");
        }
        self.consecutive_failures = 0;
        self.playback.last_error = None;
    }

    // ------------------------------------------------------------------ picking tracks

    fn pick_next_in(&mut self, pid: PlaylistId) -> Option<TrackId> {
        let idx = self.playlist_index(pid)?;
        let library = &self.library;
        let playlist = &self.playlists[idx];
        let rt = self.runtimes.entry(pid).or_default();
        let rng = &mut self.rng;
        player::pick_next(rt, playlist, &|id| engine_track_playable(library, id), rng)
    }

    fn pick_prev_in(&mut self, pid: PlaylistId) -> Option<TrackId> {
        let idx = self.playlist_index(pid)?;
        let library = &self.library;
        let playlist = &self.playlists[idx];
        let rt = self.runtimes.entry(pid).or_default();
        player::pick_prev(rt, playlist, &|id| engine_track_playable(library, id))
    }

    fn playable_count(&self, pid: PlaylistId) -> usize {
        match self.playlist(pid) {
            Some(p) => {
                player::playable_ids(p, &|id| engine_track_playable(&self.library, id)).len()
            }
            None => 0,
        }
    }

    /// Apply the playlist's `on_enter` option and start playback (or stay silent).
    /// `crossfade_ms` is `Some(ms)` only when this happens as part of an OBS scene
    /// switch with the crossfade transition enabled.
    fn start_for_on_enter(&mut self, pid: PlaylistId, crossfade_ms: Option<u32>) {
        let Some(idx) = self.playlist_index(pid) else {
            return;
        };
        let plan = {
            let library = &self.library;
            let playlist = &self.playlists[idx];
            let rt = self.runtimes.entry(pid).or_default();
            let rng = &mut self.rng;
            player::plan_on_enter(rt, playlist, &|id| engine_track_playable(library, id), rng)
        };
        match plan {
            player::StartPlan::Play {
                track_id,
                position_ms,
            } => {
                self.start_track(pid, track_id, position_ms, false, crossfade_ms);
            }
            player::StartPlan::Silent => {
                self.silence_voice(crossfade_ms);
                self.set_silent(pid);
                if self.playlist(pid).is_some_and(|p| !p.items.is_empty()) {
                    self.log(
                        "warn",
                        format!(
                            "Playlist \"{}\" has nothing playable",
                            self.playlist_name(pid)
                        ),
                    );
                }
            }
        }
    }

    /// Pick the next track of `pid` and start it; if nothing is playable, stop any
    /// active voice and go silent. Natural advances fade the new track in when the
    /// track fade setting is enabled.
    fn advance_in(&mut self, pid: PlaylistId) {
        match self.pick_next_in(pid) {
            Some(tid) => {
                let fade = self.track_fade_ms();
                self.start_track(pid, tid, 0, false, fade);
            }
            None => {
                self.stop_voice();
                self.set_silent(pid);
                self.log(
                    "warn",
                    format!(
                        "Playlist \"{}\" has nothing playable",
                        self.playlist_name(pid)
                    ),
                );
            }
        }
    }

    /// Start `track_id` of playlist `pid` at `start_ms`.
    ///
    /// `Play` replaces any active voice in the mixer immediately and silently: the
    /// old voice is dropped (no `TrackEnded`), the old ring tail is cleared, and
    /// `frames_played` resets to 0. So there is no `Stop` to send and no stale end
    /// to account for. The pause gate is kept across `Play`, so it is set explicitly
    /// first: paused starts send `SetPaused(true)` before `Play` so the new voice
    /// never sounds for even a moment; normal starts clear it with `SetPaused(false)`.
    ///
    /// `crossfade_ms` is `Some(ms)` for an OBS scene switch with the crossfade
    /// transition enabled, or for a playlist track change (natural advance, Next,
    /// Prev) with the track fade enabled: the new voice replaces the old one with a
    /// crossfade (`Transition`) instead of an immediate `Play`. A paused start
    /// ignores it (the voice starts frozen behind the pause gate). Seek, device
    /// switches, failed-track skips and Next/Prev from a held paused voice pass
    /// `None`.
    fn start_track(
        &mut self,
        pid: PlaylistId,
        track_id: TrackId,
        start_ms: u64,
        paused: bool,
        crossfade_ms: Option<u32>,
    ) {
        let Some(track) = self.library.track(track_id).cloned() else {
            return;
        };
        if self.playlist(pid).is_none() {
            return;
        }
        self.release_voice();
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;

        let input = match &track.source {
            TrackSource::Local { path } => StreamInput::File { path: path.clone() },
            TrackSource::Youtube { url } => StreamInput::Youtube {
                url: url.clone(),
                ytdlp: self.settings.ytdlp_path.clone(),
            },
        };

        // Decoder failures are forwarded into the engine's internal channel tagged
        // with this source's generation.
        let (src_tx, src_rx) = crossbeam_channel::unbounded::<SourceEvent>();
        let ev_tx = self.ev_tx.clone();
        let _ = std::thread::Builder::new()
            .name("omm-src-ev".into())
            .spawn(move || {
                while let Ok(event) = src_rx.recv() {
                    if ev_tx
                        .send(InternalEvent::Source { generation, event })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        let rx = source::spawn_stream(input, start_ms, src_tx);

        if paused {
            // Set the pause gate before Play: the mixer keeps the gate across Play,
            // so the new voice starts frozen without playing a few milliseconds.
            let _ = self.audio_cmd.send(AudioCommand::SetPaused(true));
            let _ = self.audio_cmd.send(AudioCommand::Play { rx });
        } else {
            // Clear the gate (Stop / a finished voice / a device loss / SetDevice may
            // have left it set) before handing the mixer the new voice.
            let _ = self.audio_cmd.send(AudioCommand::SetPaused(false));
            match crossfade_ms {
                Some(ms) if ms > 0 => {
                    let _ = self.audio_cmd.send(AudioCommand::Transition {
                        rx,
                        fade_out_ms: ms,
                        fade_in_ms: ms,
                    });
                }
                _ => {
                    let _ = self.audio_cmd.send(AudioCommand::Play { rx });
                }
            }
        }

        self.current = Some(Current {
            playlist_id: pid,
            track_id,
            base_offset_ms: start_ms,
            generation,
        });
        self.playback.state = if paused {
            PlayState::Paused
        } else {
            PlayState::Playing
        };
        self.playback.playlist_id = Some(pid);
        self.playback.scene = self.live_scene.clone();
        self.playback.track_id = Some(track_id);
        self.playback.title = track.title.clone();
        self.playback.duration_ms = track.duration_ms;
        self.playback.position_ms = start_ms;
        let verb = if paused {
            "Playing (paused)"
        } else {
            "Playing"
        };
        self.log("info", format!("{verb}: \"{}\"", track.title));
    }

    // ------------------------------------------------------------------ scene activation

    /// Ensure the single playlist that owns `scene` exists (creating an empty one
    /// named after the scene when needed; `ensure_scene_playlist` ignores any wanted
    /// name) and return its id. Blank scene names have no playlist.
    fn ensure_scene_playlist(&mut self, scene: &str) -> Option<PlaylistId> {
        let default_on_enter = self.settings.default_on_enter;
        let (id, created) =
            pl_logic::ensure_scene_playlist(&mut self.playlists, scene, None, default_on_enter)?;
        if created {
            self.dirty.playlists = true;
            let name = self.playlist_name(id);
            self.log(
                "info",
                format!("Created playlist \"{name}\" for scene \"{}\"", scene.trim()),
            );
        }
        Some(id)
    }

    /// The OBS program scene changed to `scene`. Leaving the old playlist saves its
    /// position; the new scene's own playlist is started per its `on_enter` rule
    /// (or stays silent when paused / empty / nothing playable).
    fn activate_scene(&mut self, scene: String) {
        if self.live_scene.as_deref() == Some(scene.as_str()) {
            return; // repeated report of the same program scene: ignore
        }
        // A voice held paused must never be woken by the scene crossfade: use an
        // immediate Play/Stop instead of Transition/FadeOut in that case.
        let old_paused = self.current.is_some() && self.playback.state == PlayState::Paused;
        let bound = self.ensure_scene_playlist(&scene);
        let crossfade = if old_paused {
            None
        } else {
            self.scene_crossfade_ms()
        };

        // 1. Remember where the old playlist was.
        self.save_current_to_runtime();
        self.consecutive_failures = 0;
        self.manual_stopped = false;
        self.playback.last_error = None;

        // 2. Resolve the new scene. If a track starts below, its Play/Transition
        //    replaces the old voice silently; otherwise (paused / empty / nothing
        //    playable) the old voice fades or stops out.
        self.clear_playback_track();
        self.live_scene = Some(scene.clone());
        self.playback.scene = Some(scene.clone());
        self.set_active_runtime(bound);
        self.playback.playlist_id = bound;

        match bound {
            None => {
                self.silence_voice(crossfade);
                self.log(
                    "info",
                    format!("OBS scene: \"{scene}\" (blank scene name, staying silent)"),
                );
            }
            Some(pid) => {
                let name = self.playlist_name(pid);
                let paused = self.playlist(pid).is_some_and(|p| p.paused);
                if paused {
                    self.silence_voice(crossfade);
                    self.log(
                        "info",
                        format!(
                            "OBS scene: \"{scene}\" → playlist \"{name}\" (paused, staying silent)"
                        ),
                    );
                } else {
                    self.log(
                        "info",
                        format!("OBS scene: \"{scene}\" → playlist \"{name}\""),
                    );
                    self.start_for_on_enter(pid, crossfade);
                }
            }
        }
    }

    // ------------------------------------------------------------------ commands

    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            // ----- Library -----
            Command::ImportLocalFiles(paths) => self.cmd_import_local_files(paths),
            Command::AddYoutubeUrl(url) => self.cmd_add_youtube_url(url),
            Command::RemoveTrack(id) => self.cmd_remove_track(id),
            Command::CreateGroup { name, track_ids } => self.cmd_create_group(name, track_ids),
            Command::RenameGroup { id, name } => {
                if lib_logic::rename_group(&mut self.library, id, &name) {
                    self.dirty.library = true;
                    let gname = self
                        .library
                        .group(id)
                        .map(|g| g.name.clone())
                        .unwrap_or_default();
                    self.log("info", format!("Renamed group to \"{gname}\""));
                }
            }
            Command::DeleteGroup(id) => {
                let name = self.library.group(id).map(|g| g.name.clone());
                if lib_logic::delete_group(&mut self.library, id) {
                    self.dirty.library = true;
                    if let Some(name) = name {
                        self.log("info", format!("Deleted group \"{name}\""));
                    }
                }
            }
            Command::SetTracksGroup {
                track_ids,
                group_id,
            } => {
                let changed = lib_logic::set_tracks_group(&mut self.library, &track_ids, group_id);
                if changed > 0 {
                    self.dirty.library = true;
                    self.log("info", format!("Updated group for {changed} track(s)"));
                }
            }
            Command::SetGroupCollapsed { id, collapsed } => {
                if lib_logic::set_group_collapsed(&mut self.library, id, collapsed) {
                    self.dirty.library = true;
                }
            }

            // ----- Playlists -----
            Command::CreatePlaylist { name, scene } => self.cmd_create_playlist(name, scene),
            Command::DeletePlaylist(id) => self.cmd_delete_playlist(id),
            Command::RenamePlaylist { id, .. } => {
                // Retired: playlist names always follow their OBS scene.
                if self.playlist_index(id).is_some() {
                    self.log(
                        "info",
                        "Ignored RenamePlaylist (playlist names follow their OBS scene)",
                    );
                }
            }
            Command::SetPlaylistScene { id, scene } => self.cmd_set_playlist_scene(id, scene),
            Command::SetPlaylistMode { id, mode } => self.cmd_set_playlist_mode(id, mode),
            Command::SetPlaylistOnEnter { id, on_enter } => {
                if let Some(idx) = self.playlist_index(id) {
                    if self.playlists[idx].on_enter != on_enter {
                        self.playlists[idx].on_enter = on_enter;
                        self.dirty.playlists = true;
                        let name = self.playlists[idx].name.clone();
                        self.log(
                            "info",
                            format!("Playlist \"{name}\" on enter: {}", on_enter.short_label()),
                        );
                    }
                }
            }
            Command::SetPlaylistPaused { id, paused } => self.cmd_set_playlist_paused(id, paused),
            Command::AddToPlaylist {
                playlist_id,
                track_ids,
            } => self.cmd_add_to_playlist(playlist_id, track_ids),
            Command::RemoveFromPlaylist { playlist_id, index } => {
                self.cmd_remove_from_playlist(playlist_id, index)
            }
            Command::MovePlaylistItem {
                playlist_id,
                from,
                to,
            } => self.cmd_move_playlist_item(playlist_id, from, to),

            // ----- Playback -----
            Command::Next => self.cmd_next(),
            Command::Prev => self.cmd_prev(),
            Command::Stop => self.cmd_stop(),
            Command::TogglePause => self.cmd_toggle_pause(),
            Command::Seek { position_ms } => self.cmd_seek(position_ms),

            // ----- Settings & OBS -----
            Command::SetVolume(v) => self.cmd_set_volume(v),
            Command::UpdateSettings(settings) => self.cmd_update_settings(*settings),
            Command::RefreshObsScenes => {
                let _ = self.obs_cmd.send(ObsCommand::RefreshScenes);
            }
            Command::SetupObsSource => {
                let _ = self.obs_cmd.send(ObsCommand::SetupSource);
                self.log("info", "Setting up OBS audio source…");
            }
            Command::ReconnectObs => {
                let cfg = self.build_obs_config();
                let _ = self.obs_cmd.send(ObsCommand::Connect(cfg));
                self.log("info", "Reconnecting to OBS…");
            }

            // ----- Extras -----
            Command::InstallYtdlp => self.cmd_install_ytdlp(),
            Command::RequestCover(id) => self.cmd_request_cover(id),

            // ----- Themes -----
            Command::ImportCustomTheme { path } => self.cmd_import_custom_theme(path),
            Command::ReloadCustomThemes => self.cmd_reload_custom_themes(),
            Command::CreateCustomThemeTemplate => self.cmd_create_custom_theme_template(),
            Command::DeleteCustomTheme { id } => self.cmd_delete_custom_theme(id),
        }
    }

    /// Download/install yt-dlp beside the app on a worker thread (blocking work
    /// never runs on the engine thread). Ignored while an install is already running.
    fn cmd_install_ytdlp(&mut self) {
        if self
            .ytdlp_install
            .as_ref()
            .is_some_and(|v| v.state == YtdlpInstallState::Downloading)
        {
            return;
        }
        let message = "Downloading yt-dlp…".to_string();
        self.ytdlp_install = Some(YtdlpInstallView {
            state: YtdlpInstallState::Downloading,
            message: message.clone(),
        });
        let job_id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1);
        self.jobs.push(JobView {
            id: job_id,
            label: "Downloading yt-dlp…".into(),
        });
        self.ytdlp_job = Some(job_id);
        self.log("info", "Downloading yt-dlp…");

        let dest = self.dir.join("tools");
        let tx = self.ev_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("omm-ytdlp-install".into())
            .spawn(move || {
                let result = crate::source::install_ytdlp(&dest);
                let _ = tx.send(InternalEvent::YtdlpInstalled { result });
            });
        if spawned.is_err() {
            self.jobs.retain(|j| j.id != job_id);
            self.ytdlp_job = None;
            let message = "Could not start the yt-dlp installer thread".to_string();
            self.ytdlp_install = Some(YtdlpInstallView {
                state: YtdlpInstallState::Failed,
                message: message.clone(),
            });
            self.log("error", message);
        }
    }

    /// Load (and cache) a track's cover on a worker thread. Tracks already loaded,
    /// known missing, or with a load in flight are skipped, as are unknown track ids.
    fn cmd_request_cover(&mut self, id: TrackId) {
        if self.covers.contains_key(&id)
            || self.cover_missing.contains(&id)
            || self.cover_inflight.contains(&id)
        {
            return;
        }
        let Some(track) = self.library.track(id).cloned() else {
            return;
        };
        self.cover_inflight.insert(id);
        let cache_dir = self.dir.join("covers");
        let tx = self.ev_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("omm-cover".into())
            .spawn(move || {
                let cover = crate::covers::load_cover(&track, &cache_dir, COVER_SIZE).map(Arc::new);
                let _ = tx.send(InternalEvent::CoverLoaded {
                    track_id: id,
                    cover,
                });
            });
        if spawned.is_err() {
            self.cover_inflight.remove(&id);
            self.cover_missing.insert(id);
            self.log(
                "warn",
                format!("Could not start the cover loader for track #{id}"),
            );
        }
    }

    // ----- Theme commands -----

    fn cmd_import_custom_theme(&mut self, path: PathBuf) {
        match storage::import_custom_theme(&self.dir, &path) {
            Ok(theme) => {
                self.refresh_custom_themes();
                let display = theme.palette.display_name(&theme.id);
                let message = format!("Theme \"{display}\" imported ({})", theme.id);
                self.set_theme_notice(true, message);
            }
            Err(e) => self.set_theme_notice(false, format!("Could not import theme: {e}")),
        }
    }

    fn cmd_reload_custom_themes(&mut self) {
        let (warnings, reset) = self.load_themes_into_state();
        let count = self.custom_themes.len();
        let mut message = format!("Reloaded {count} custom theme(s)");
        if warnings > 0 {
            message.push_str(&format!(" with {warnings} warning(s); see the log"));
        }
        if let Some(old) = reset {
            message.push_str(&format!(
                "; selected theme \"{old}\" not found, reset to Graphite"
            ));
        }
        self.set_theme_notice(true, message);
    }

    fn cmd_create_custom_theme_template(&mut self) {
        match storage::create_custom_theme_template(&self.dir) {
            Ok(path) => {
                self.refresh_custom_themes();
                let message = format!(
                    "Created {} — edit the JSON, then press Reload",
                    path.display()
                );
                self.set_theme_notice(true, message);
            }
            Err(e) => self.set_theme_notice(false, format!("Could not create theme template: {e}")),
        }
    }

    fn cmd_delete_custom_theme(&mut self, id: String) {
        match storage::delete_custom_theme(&self.dir, &id) {
            Ok(()) => {
                let selected = self.settings.theme.trim().eq_ignore_ascii_case(id.trim());
                let mut message = format!("Deleted custom theme \"{id}\"");
                if selected {
                    self.settings.theme = "graphite".into();
                    self.dirty.settings = true;
                    message.push_str("; selected theme reset to Graphite");
                }
                let (_, reset) = self.load_themes_into_state();
                if let Some(old) = reset {
                    message.push_str(&format!(
                        "; selected theme \"{old}\" not found, reset to Graphite"
                    ));
                }
                self.set_theme_notice(true, message);
            }
            Err(e) => self.set_theme_notice(false, format!("Could not delete theme: {e}")),
        }
    }

    fn build_obs_config(&self) -> ObsConfig {
        let capture_device_id = audio::find_capture_device("cable output")
            .or_else(|| audio::find_capture_device("cable"))
            .map(|d| d.id);
        ObsConfig {
            host: self.settings.obs_host.clone(),
            port: self.settings.obs_port,
            password: self.settings.obs_password.clone(),
            source_name: self.settings.obs_source_name.clone(),
            capture_device_id,
        }
    }

    // ----- Library commands -----

    fn cmd_import_local_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let out = lib_logic::import_local_files(&mut self.library, &paths);
        if out.added > 0 {
            self.dirty.library = true;
        }
        if out.added > 0 || out.skipped() > 0 {
            let mut parts = Vec::new();
            if out.duplicates > 0 {
                parts.push(format!("{} duplicate(s)", out.duplicates));
            }
            if out.unsupported > 0 {
                parts.push(format!("{} unsupported file(s)", out.unsupported));
            }
            if out.not_files > 0 {
                parts.push(format!("{} missing/unreadable", out.not_files));
            }
            let suffix = if parts.is_empty() {
                String::new()
            } else {
                format!(" (skipped {})", parts.join(", "))
            };
            let level = if out.added == 0 { "warn" } else { "info" };
            self.log(level, format!("Imported {} track(s){}", out.added, suffix));
        }
    }

    fn cmd_add_youtube_url(&mut self, url: String) {
        let url = url.trim().to_string();
        if url.is_empty() {
            self.log("warn", "YouTube URL is empty");
            return;
        }
        if self.library.has_youtube_url(&url) {
            self.log("info", format!("Already in library: {url}"));
            return;
        }
        if self.pending_jobs.values().any(|u| u == &url) {
            self.log("info", format!("Already resolving: {url}"));
            return;
        }
        let job_id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1);
        self.pending_jobs.insert(job_id, url.clone());
        self.jobs.push(JobView {
            id: job_id,
            label: format!("Resolving YouTube: {url}"),
        });
        let tx = self.ev_tx.clone();
        let ytdlp = self.settings.ytdlp_path.clone();
        let url_for_thread = url.clone();
        let spawned = std::thread::Builder::new()
            .name("omm-yt-resolve".into())
            .spawn(move || {
                let result = source::resolve_youtube(&url_for_thread, &ytdlp);
                let _ = tx.send(InternalEvent::YoutubeResolved {
                    url: url_for_thread,
                    result,
                });
            });
        if spawned.is_err() {
            self.pending_jobs.remove(&job_id);
            self.jobs.retain(|j| j.id != job_id);
            self.log(
                "error",
                format!("Could not start YouTube resolver for {url}"),
            );
        }
    }

    fn handle_youtube_resolved(&mut self, url: String, result: Result<YoutubeInfo, String>) {
        // The job ends in every case (success or failure).
        let job_ids: Vec<u64> = self
            .pending_jobs
            .iter()
            .filter(|(_, u)| **u == url)
            .map(|(id, _)| *id)
            .collect();
        for id in &job_ids {
            self.pending_jobs.remove(id);
        }
        if !job_ids.is_empty() {
            self.jobs.retain(|j| !job_ids.contains(&j.id));
        }

        match result {
            Ok(YoutubeInfo::Video {
                title,
                channel,
                duration_ms,
                url: resolved_url,
            }) => {
                let target = resolved_url.trim();
                let target = if target.is_empty() {
                    url.as_str()
                } else {
                    target
                };
                if self.library.has_youtube_url(target) {
                    self.log("info", format!("Already in library: {target}"));
                    return;
                }
                match lib_logic::add_youtube_track(
                    &mut self.library,
                    target,
                    &title,
                    channel.as_deref(),
                    duration_ms,
                ) {
                    Some(id) => {
                        self.dirty.library = true;
                        let shown = self
                            .library
                            .track(id)
                            .map(|t| t.title.clone())
                            .unwrap_or_else(|| title.clone());
                        self.log("info", format!("Added YouTube track \"{shown}\""));
                    }
                    None => self.log("warn", format!("YouTube URL could not be added: {target}")),
                }
            }
            Ok(YoutubeInfo::Playlist { title, entries }) => {
                let total = entries.len();
                let added =
                    lib_logic::add_youtube_entries(&mut self.library, &entries, YT_PLAYLIST_CAP);
                if added > 0 {
                    self.dirty.library = true;
                }
                let mut suffix = String::new();
                if total > YT_PLAYLIST_CAP {
                    suffix = format!(" ({total} entries, capped at {YT_PLAYLIST_CAP})");
                } else if total > added {
                    suffix = format!(" ({total} entries, {} skipped)", total - added);
                }
                self.log(
                    "info",
                    format!("Added {added} tracks from YouTube playlist \"{title}\"{suffix}"),
                );
            }
            Err(message) => {
                // Resolver problems are reported in the log only; `playback.last_error`
                // is reserved for playback failures.
                self.log(
                    "warn",
                    format!("YouTube resolve failed for {url}: {message}"),
                );
            }
        }
    }

    fn cmd_remove_track(&mut self, id: TrackId) {
        let Some(track) = lib_logic::remove_track(&mut self.library, id) else {
            return;
        };
        self.dirty.library = true;
        // Delete the removed track's cached cover files unless another library track
        // shares the same cache prefix (e.g. the same YouTube video in another URL form).
        let prefix = crate::covers::cache_prefix(&track);
        let shared = self
            .library
            .tracks
            .iter()
            .any(|t| crate::covers::cache_prefix(t) == prefix);
        if !shared {
            let cache_dir = self.dir.join("covers");
            let removed = crate::covers::remove_cached_cover(&track, &cache_dir);
            if removed > 0 {
                self.log(
                    "info",
                    format!(
                        "Removed {removed} cached cover file(s) for \"{}\"",
                        track.title
                    ),
                );
            }
        }
        // Forget cached cover state for the removed track (a re-added file gets a
        // fresh id and therefore a fresh cover request).
        self.covers.remove(&id);
        self.cover_order.retain(|&t| t != id);
        self.cover_inflight.remove(&id);
        self.cover_missing.remove(&id);

        // Remove from every playlist (adjusting each runtime) and forget any
        // leftover bag/history/saved references.
        let mut affected = 0usize;
        {
            let playlists = &mut self.playlists;
            let runtimes = &mut self.runtimes;
            for p in playlists.iter_mut() {
                let rt = runtimes.entry(p.id).or_default();
                while let Some(idx) = p.items.iter().position(|&t| t == id) {
                    if pl_logic::remove_item(p, idx, rt).is_some() {
                        affected += 1;
                    }
                }
            }
            for rt in runtimes.values_mut() {
                rt.forget_track(id);
            }
        }
        if affected > 0 {
            self.dirty.playlists = true;
        }
        let suffix = if affected > 0 {
            format!(" and from {affected} playlist(s)")
        } else {
            String::new()
        };
        self.log("info", format!("Removed track \"{}\"{suffix}", track.title));

        // If the removed track is the one currently loaded, drop it: either the next
        // track's `Play` replaces the voice silently or `Stop` silences it.
        let is_current = self.current.as_ref().is_some_and(|c| c.track_id == id);
        if is_current {
            self.consecutive_failures = 0;
            let live = self.live_playlist_id();
            self.playback.playlist_id = live;
            self.playback.scene = self.live_scene.clone();
            match live {
                Some(pid) if !self.playlist(pid).is_some_and(|p| p.paused) => {
                    self.advance_in(pid);
                }
                Some(pid) => {
                    self.stop_voice();
                    self.set_silent(pid);
                }
                None => {
                    self.stop_voice();
                    self.clear_playback_track();
                }
            }
        }
    }

    fn cmd_create_group(&mut self, name: String, track_ids: Vec<TrackId>) {
        let gid = lib_logic::create_group(&mut self.library, &name, &track_ids);
        self.dirty.library = true;
        let gname = self
            .library
            .group(gid)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        let count = self
            .library
            .tracks
            .iter()
            .filter(|t| t.group_id == Some(gid))
            .count();
        self.log(
            "info",
            format!("Created group \"{gname}\" ({count} track(s))"),
        );
    }

    // ----- Playlist commands -----

    /// Legacy command: playlists are created automatically, one per OBS scene.
    /// `scene: Some(s)` creates the scene's playlist (named after the scene; the
    /// requested `name` is ignored) only when the scene has none yet; `scene: None`
    /// and scenes that already have a playlist are ignored (never create unbound or
    /// duplicate playlists).
    fn cmd_create_playlist(&mut self, name: String, scene: Option<String>) {
        let Some(scene) = pl_logic::normalize_scene(scene) else {
            self.log(
                "info",
                "Ignored CreatePlaylist without a scene (playlists are per OBS scene)",
            );
            return;
        };
        let (id, created) = match pl_logic::ensure_scene_playlist(
            &mut self.playlists,
            &scene,
            Some(name.as_str()),
            self.settings.default_on_enter,
        ) {
            Some(v) => v,
            None => return,
        };
        if !created {
            return; // the scene already has its playlist: no duplicates
        }
        self.dirty.playlists = true;
        let pname = self.playlist_name(id);
        self.log(
            "info",
            format!("Created playlist \"{pname}\" for scene \"{scene}\""),
        );
    }

    /// Legacy command: scene playlists cannot be deleted (one playlist per scene).
    fn cmd_delete_playlist(&mut self, id: PlaylistId) {
        if self.playlist_index(id).is_some() {
            self.log(
                "info",
                "Ignored DeletePlaylist (each OBS scene keeps its playlist)",
            );
        }
    }

    /// Legacy command: scene bindings are fixed (one playlist per scene).
    fn cmd_set_playlist_scene(&mut self, id: PlaylistId, _scene: Option<String>) {
        if self.playlist_index(id).is_some() {
            self.log(
                "info",
                "Ignored SetPlaylistScene (each OBS scene has its own playlist)",
            );
        }
    }

    fn cmd_set_playlist_mode(&mut self, id: PlaylistId, mode: PlaybackMode) {
        let Some(idx) = self.playlist_index(id) else {
            return;
        };
        if self.playlists[idx].mode == mode {
            return;
        }
        self.playlists[idx].mode = mode;
        {
            let library = &self.library;
            let playlist = &self.playlists[idx];
            let rt = self.runtimes.entry(id).or_default();
            let rng = &mut self.rng;
            pl_logic::apply_mode_change(
                playlist,
                rt,
                &|tid| engine_track_playable(library, tid),
                rng,
            );
        }
        self.dirty.playlists = true;
        let name = self.playlist_name(id);
        self.log(
            "info",
            format!("Playlist \"{name}\" mode: {}", mode.label()),
        );
    }

    fn cmd_set_playlist_paused(&mut self, id: PlaylistId, paused: bool) {
        let Some(p) = self.playlists.iter_mut().find(|p| p.id == id) else {
            return;
        };
        if p.paused == paused {
            return;
        }
        p.paused = paused;
        let name = p.name.clone();
        self.dirty.playlists = true;

        let is_live = self.live_scene.is_some()
            && self.live_playlist_id() == Some(id)
            && self.playback.playlist_id == Some(id);
        if paused {
            self.log("info", format!("Paused playlist \"{name}\""));
            if is_live {
                let has_voice = self.current.as_ref().is_some_and(|c| c.playlist_id == id);
                if has_voice && self.playback.state == PlayState::Playing {
                    self.refresh_position();
                    self.send_pause_voice();
                    self.playback.state = PlayState::Paused;
                }
            }
        } else {
            self.log("info", format!("Unpaused playlist \"{name}\""));
            if is_live {
                let has_voice = self.current.as_ref().is_some_and(|c| c.playlist_id == id);
                if has_voice {
                    if self.playback.state != PlayState::Playing {
                        self.send_resume_voice();
                        self.playback.state = PlayState::Playing;
                        self.playback.last_error = None;
                        self.refresh_position();
                    }
                } else {
                    // Live playlist was silent: start / resume per its on_enter rule.
                    self.begin_user_playback();
                    self.start_for_on_enter(id, None);
                }
            }
        }
    }

    fn cmd_add_to_playlist(&mut self, playlist_id: PlaylistId, track_ids: Vec<TrackId>) {
        let added =
            pl_logic::add_items(&mut self.playlists, playlist_id, &track_ids, &self.library);
        if added > 0 {
            self.dirty.playlists = true;
            let name = self.playlist_name(playlist_id);
            self.log(
                "info",
                format!("Added {added} track(s) to playlist \"{name}\""),
            );
        }
    }

    fn cmd_remove_from_playlist(&mut self, playlist_id: PlaylistId, index: usize) {
        let Some(idx) = self.playlist_index(playlist_id) else {
            return;
        };
        let removed = {
            let playlist = &mut self.playlists[idx];
            let rt = self.runtimes.entry(playlist_id).or_default();
            pl_logic::remove_item(playlist, index, rt)
        };
        let Some(removed_id) = removed else {
            return;
        };
        self.dirty.playlists = true;
        let title = self
            .library
            .track(removed_id)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let name = self.playlist_name(playlist_id);
        self.log(
            "info",
            format!("Removed \"{title}\" from playlist \"{name}\""),
        );

        // The removed item was the live voice's track: stop it and move on.
        let is_current = self
            .current
            .as_ref()
            .is_some_and(|c| c.playlist_id == playlist_id && c.track_id == removed_id);
        if is_current {
            let live = self.live_playlist_id() == Some(playlist_id);
            self.consecutive_failures = 0;
            if live {
                self.playback.playlist_id = Some(playlist_id);
                self.playback.scene = self.live_scene.clone();
                let paused = self.playlist(playlist_id).is_some_and(|p| p.paused);
                if paused {
                    self.stop_voice();
                    self.set_silent(playlist_id);
                } else {
                    // Next track's Play replaces the voice silently, or Stop silences
                    // it when nothing is left.
                    self.advance_in(playlist_id);
                }
            } else {
                self.stop_voice();
                self.clear_playback_track();
                self.playback.playlist_id = self.live_playlist_id();
            }
        }
    }

    fn cmd_move_playlist_item(&mut self, playlist_id: PlaylistId, from: usize, to: usize) {
        let Some(idx) = self.playlist_index(playlist_id) else {
            return;
        };
        let moved = {
            let playlist = &mut self.playlists[idx];
            let rt = self.runtimes.entry(playlist_id).or_default();
            pl_logic::move_item(playlist, from, to, rt)
        };
        if moved {
            self.dirty.playlists = true;
        }
    }

    // ----- Playback commands -----

    fn cmd_next(&mut self) {
        let Some(pid) = self.live_playlist_id() else {
            self.log("info", "Next: no live scene playlist");
            return;
        };
        self.begin_user_playback();
        // A held paused voice must not be woken by a fade: replace it immediately.
        let fade = if self.current.is_some() && self.playback.state == PlayState::Paused {
            None
        } else {
            self.track_fade_ms()
        };
        // Explicit Next is user play intent: it unpauses the active playlist.
        if self.playlist(pid).is_some_and(|p| p.paused) {
            if let Some(p) = self.playlists.iter_mut().find(|p| p.id == pid) {
                p.paused = false;
            }
            self.dirty.playlists = true;
        }
        self.playback.playlist_id = Some(pid);
        self.playback.scene = self.live_scene.clone();
        match self.pick_next_in(pid) {
            Some(tid) => self.start_track(pid, tid, 0, false, fade),
            None => {
                self.stop_voice();
                self.set_silent(pid);
                self.log(
                    "warn",
                    format!(
                        "Playlist \"{}\" has nothing playable",
                        self.playlist_name(pid)
                    ),
                );
            }
        }
    }

    fn cmd_prev(&mut self) {
        let Some(pid) = self.live_playlist_id() else {
            self.log("info", "Prev: no live scene playlist");
            return;
        };
        self.begin_user_playback();
        // A held paused voice must not be woken by a fade: replace it immediately.
        let fade = if self.current.is_some() && self.playback.state == PlayState::Paused {
            None
        } else {
            self.track_fade_ms()
        };
        if self.playlist(pid).is_some_and(|p| p.paused) {
            if let Some(p) = self.playlists.iter_mut().find(|p| p.id == pid) {
                p.paused = false;
            }
            self.dirty.playlists = true;
        }
        self.playback.playlist_id = Some(pid);
        self.playback.scene = self.live_scene.clone();

        // Past 3 s in the current track: restart it from 0.
        if let Some(cur) = self.current.clone().filter(|c| c.playlist_id == pid) {
            if self.current_position_ms() > player::PREV_RESTART_MS {
                self.start_track(pid, cur.track_id, 0, false, fade);
                return;
            }
        }
        // Go back: ordered previous index (wrapping) / shuffle history.
        if let Some(tid) = self.pick_prev_in(pid) {
            self.start_track(pid, tid, 0, false, fade);
            return;
        }
        // Else restart the current track; with no current track, pick like Next.
        if let Some(cur) = self.current.clone().filter(|c| c.playlist_id == pid) {
            self.start_track(pid, cur.track_id, 0, false, fade);
            return;
        }
        match self.pick_next_in(pid) {
            Some(tid) => self.start_track(pid, tid, 0, false, fade),
            None => {
                self.set_silent(pid);
                self.log(
                    "warn",
                    format!(
                        "Playlist \"{}\" has nothing playable",
                        self.playlist_name(pid)
                    ),
                );
            }
        }
    }

    fn cmd_stop(&mut self) {
        let was_active = self.playback.state != PlayState::Stopped || self.current.is_some();
        // Remember the stopped position so an on-enter `Resume` can pick it up later.
        self.save_current_to_runtime();
        self.stop_voice();
        self.clear_playback_track();
        self.consecutive_failures = 0;
        self.manual_stopped = true;
        self.playback.playlist_id = self.live_playlist_id();
        self.playback.scene = self.live_scene.clone();
        if was_active {
            self.log("info", "Stopped playback");
        }
    }

    fn cmd_toggle_pause(&mut self) {
        let Some(pid) = self.live_playlist_id() else {
            return;
        };
        let has_voice = self.current.as_ref().is_some_and(|c| c.playlist_id == pid);
        if has_voice {
            let going_to_pause = self.playback.state == PlayState::Playing;
            if let Some(p) = self.playlists.iter_mut().find(|p| p.id == pid) {
                p.paused = going_to_pause;
            }
            self.dirty.playlists = true;
            if going_to_pause {
                self.refresh_position();
                self.send_pause_voice();
                self.playback.state = PlayState::Paused;
                let title = self.playback.title.clone();
                self.log("info", format!("Paused \"{title}\""));
            } else {
                self.send_resume_voice();
                self.playback.state = PlayState::Playing;
                self.playback.last_error = None;
                self.refresh_position();
                let title = self.playback.title.clone();
                self.log("info", format!("Resumed \"{title}\""));
            }
            return;
        }
        // Stopped/silent with a live playlist: clear `paused` and start playing per
        // the playlist's on_enter rule (Resume resumes from the saved position).
        if self.playlist(pid).is_some_and(|p| p.paused) {
            if let Some(p) = self.playlists.iter_mut().find(|p| p.id == pid) {
                p.paused = false;
            }
            self.dirty.playlists = true;
        }
        self.begin_user_playback();
        self.playback.playlist_id = Some(pid);
        self.playback.scene = self.live_scene.clone();
        self.start_for_on_enter(pid, None);
    }

    fn cmd_seek(&mut self, position_ms: u64) {
        let Some(cur) = self.current.clone() else {
            return; // no track loaded: nothing to seek
        };
        let pid = cur.playlist_id;
        if self.live_playlist_id() != Some(pid) {
            return;
        }
        let Some(track) = self.library.track(cur.track_id).cloned() else {
            return;
        };
        let mut target = position_ms;
        if let Some(dur) = track.duration_ms {
            target = target.min(dur);
        }
        let paused = self.playback.state == PlayState::Paused;
        self.consecutive_failures = 0;
        self.playback.last_error = None;
        self.start_track(pid, cur.track_id, target, paused, None);
    }

    // ----- Settings & OBS commands -----

    fn cmd_set_volume(&mut self, v: f32) {
        if !v.is_finite() {
            return;
        }
        let vol = v.clamp(0.0, 1.0);
        let _ = self.audio_cmd.send(AudioCommand::SetVolume(vol));
        if (self.settings.volume - vol).abs() > f32::EPSILON {
            self.settings.volume = vol;
            self.dirty.settings = true;
        }
    }

    fn cmd_update_settings(&mut self, mut new: Settings) {
        new.normalize();
        // Unknown theme ids (neither built-in nor a loaded custom theme) fall back to
        // Graphite so settings never stay stuck on a theme that no longer exists.
        if !self.is_known_theme(&new.theme) {
            let bad = new.theme.clone();
            new.theme = "graphite".into();
            self.log("warn", format!("Theme \"{bad}\" not found; using Graphite"));
        }
        let old = self.settings.clone();
        let obs_changed = old.obs_host != new.obs_host
            || old.obs_port != new.obs_port
            || old.obs_password != new.obs_password
            || old.obs_source_name != new.obs_source_name;
        let device_changed = old.output_device != new.output_device;
        let volume_changed = (old.volume - new.volume).abs() > f32::EPSILON;
        if !device_changed {
            // The friendly name is engine-derived (device id → name); keep ours.
            new.output_device_name = old.output_device_name.clone();
        }
        if new != old {
            self.settings = new;
            self.dirty.settings = true;
        }
        if volume_changed {
            let _ = self
                .audio_cmd
                .send(AudioCommand::SetVolume(self.settings.volume));
        }
        if device_changed {
            // `SetDevice` drops an active voice silently (no `TrackEnded`) and clears
            // the pause gate, so forget the voice here and remember what to resume.
            let paused = self.playback.state == PlayState::Paused;
            self.save_current_to_runtime();
            let resume = self.current.take().map(|cur| {
                let position_ms = cur.base_offset_ms.saturating_add(self.frames_ms());
                (cur.playlist_id, cur.track_id, position_ms)
            });
            self.pending_source_error = None;

            let _ = self
                .audio_cmd
                .send(AudioCommand::SetDevice(self.settings.output_device.clone()));
            // Refresh the friendly name for the new endpoint.
            let devices = audio::list_output_devices().unwrap_or_default();
            let name = match self.settings.output_device.as_deref() {
                Some(id) => devices.iter().find(|d| d.id == id).map(|d| d.name.clone()),
                None => devices
                    .iter()
                    .find(|d| d.is_default)
                    .map(|d| d.name.clone()),
            };
            if let Some(name) = name {
                if self.settings.output_device_name != name {
                    self.settings.output_device_name = name;
                    self.dirty.settings = true;
                }
            }
            let shown = if self.settings.output_device_name.is_empty() {
                "system default".to_string()
            } else {
                self.settings.output_device_name.clone()
            };
            self.log("info", format!("Audio output device: {shown}"));

            // Keep the music going on the new endpoint: restart the same track at
            // the same offset (still paused if it was paused). A failed open will
            // report DeviceError and was handled as a stop, never a retry loop.
            match resume {
                Some((pid, track_id, position_ms))
                    if self.playlists.iter().any(|p| p.id == pid)
                        && self.library.track(track_id).is_some() =>
                {
                    self.start_track(pid, track_id, position_ms, paused, None);
                }
                Some(_) => {
                    self.clear_playback_track();
                    self.playback.playlist_id = self.live_playlist_id();
                    self.playback.scene = self.live_scene.clone();
                }
                None => {}
            }
        }
        if obs_changed {
            let cfg = self.build_obs_config();
            let _ = self.obs_cmd.send(ObsCommand::Connect(cfg));
            self.log("info", "OBS connection settings changed; reconnecting");
        }
    }

    // ------------------------------------------------------------------ internal events

    fn handle_internal(&mut self, ev: InternalEvent) {
        match ev {
            InternalEvent::Audio(e) => self.handle_audio_event(e),
            InternalEvent::Source { generation, event } => {
                self.handle_source_event(generation, event)
            }
            InternalEvent::Obs(e) => self.handle_obs_event(e),
            InternalEvent::YoutubeResolved { url, result } => {
                self.handle_youtube_resolved(url, result)
            }
            InternalEvent::YtdlpInstalled { result } => self.handle_ytdlp_installed(result),
            InternalEvent::CoverLoaded { track_id, cover } => {
                self.handle_cover_loaded(track_id, cover)
            }
        }
    }

    fn handle_ytdlp_installed(&mut self, result: Result<PathBuf, String>) {
        // The install job ends in every case.
        if let Some(id) = self.ytdlp_job.take() {
            self.jobs.retain(|j| j.id != id);
        }
        match result {
            Ok(path) => {
                let shown = path.display().to_string();
                if self.settings.ytdlp_path != shown {
                    self.settings.ytdlp_path = shown;
                    self.dirty.settings = true;
                }
                let message = format!("yt-dlp installed at {}", path.display());
                self.ytdlp_install = Some(YtdlpInstallView {
                    state: YtdlpInstallState::Done,
                    message: message.clone(),
                });
                self.log("info", message);
            }
            Err(message) => {
                self.ytdlp_install = Some(YtdlpInstallView {
                    state: YtdlpInstallState::Failed,
                    message: message.clone(),
                });
                self.log("warn", format!("yt-dlp install failed: {message}"));
            }
        }
    }

    fn handle_cover_loaded(&mut self, track_id: TrackId, cover: Option<Arc<CoverImage>>) {
        self.cover_inflight.remove(&track_id);
        if self.library.track(track_id).is_none() {
            return; // track was removed while its cover was loading
        }
        match cover {
            Some(cover) => {
                self.cover_missing.remove(&track_id);
                if let Some(slot) = self.covers.get_mut(&track_id) {
                    *slot = cover;
                    return;
                }
                // Simple oldest-inserted-first cap: never holds more than
                // COVER_CACHE_CAP covers in memory.
                while self.covers.len() >= COVER_CACHE_CAP {
                    let Some(oldest) = self.cover_order.pop_front() else {
                        break;
                    };
                    self.covers.remove(&oldest);
                }
                self.covers.insert(track_id, cover);
                self.cover_order.push_back(track_id);
            }
            None => {
                self.cover_missing.insert(track_id);
            }
        }
    }

    fn handle_audio_event(&mut self, ev: AudioEvent) {
        match ev {
            AudioEvent::TrackEnded => self.handle_track_ended(),
            AudioEvent::DeviceStarted { name } => {
                self.audio.device_name = name.clone();
                self.audio.device_ok = true;
                self.audio.message = None;
                self.log("info", format!("Audio output started: {name}"));
            }
            AudioEvent::DeviceError { message } => {
                self.audio.device_ok = false;
                self.audio.message = Some(message.clone());
                self.log("error", format!("Audio device error: {message}"));
                // A device loss also ends the active voice: the mixer emits
                // DeviceError and, if a voice was active, exactly one TrackEnded
                // right after (and then goes idle). Treat that as a stop — not a
                // track failure and not a reason to retry Play here. Because the
                // TrackEnded may only be processed after another command already
                // started a new voice, it is counted and swallowed.
                if self.current.take().is_some() {
                    self.stale_ends = self.stale_ends.saturating_add(1);
                    self.pending_source_error = None;
                    self.clear_playback_track();
                    // Keep playlist_id / scene so a scene change, Next or unpause can
                    // start again once the device is back.
                    if let Some(pid) = self.live_playlist_id() {
                        self.playback.playlist_id = Some(pid);
                    }
                    self.playback.scene = self.live_scene.clone();
                    self.log("warn", "Playback stopped because the audio device failed");
                }
            }
        }
    }

    fn handle_source_event(&mut self, generation: u64, event: SourceEvent) {
        match event {
            SourceEvent::Failed { message } => {
                // Only the currently loaded source counts; failures from stopped
                // voices (older generations) are ignored.
                if self
                    .current
                    .as_ref()
                    .is_some_and(|c| c.generation == generation)
                {
                    self.log("warn", format!("Source error: {message}"));
                    self.pending_source_error = Some((generation, message));
                }
            }
        }
    }

    fn handle_track_ended(&mut self) {
        // The one TrackEnded that can arrive without being the end of `current`'s
        // voice: the mixer's guaranteed end right after a DeviceError that hit an
        // active voice. Swallow it.
        if self.stale_ends > 0 {
            self.stale_ends -= 1;
            return;
        }
        // No active voice (a `Stop` fade finished, a duplicate, or a late event):
        // nothing to advance.
        let Some(cur) = self.current.take() else {
            return;
        };
        if self.live_playlist_id() != Some(cur.playlist_id) {
            // Voice belongs to a playlist that is no longer live: stay silent.
            self.pending_source_error = None;
            self.clear_playback_track();
            self.playback.playlist_id = self.live_playlist_id();
            return;
        }
        // A natural end during a pause fade (or while held paused) must not advance
        // or be treated as a failure: the playlist is paused, so stay silent until
        // it is unpaused (which restarts per the playlist's on_enter rule).
        if self.playback.state == PlayState::Paused
            || self.playlist(cur.playlist_id).is_some_and(|p| p.paused)
        {
            self.pending_source_error = None;
            self.set_silent(cur.playlist_id);
            return;
        }
        let failure = match self.pending_source_error.take() {
            Some((gen, message)) if gen == cur.generation => Some(message),
            _ => None,
        };
        match failure {
            Some(message) => self.on_track_failed(cur.playlist_id, cur.track_id, message),
            None => {
                // Natural end of a track: advance.
                self.consecutive_failures = 0;
                self.advance_in(cur.playlist_id);
            }
        }
    }

    /// A track of `pid` failed (source failure followed by the stream ending).
    fn on_track_failed(&mut self, pid: PlaylistId, track_id: TrackId, message: String) {
        let title = self
            .library
            .track(track_id)
            .map(|t| t.title.clone())
            .unwrap_or_else(|| format!("track #{track_id}"));
        self.log("warn", format!("Playback failed: \"{title}\": {message}"));
        self.playback.last_error = Some(message);
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        // Bounded retries: once every playable item has failed in a row, stop.
        let limit = (self.playable_count(pid).max(1)) as u32;
        if self.consecutive_failures >= limit {
            self.set_silent(pid);
            self.log(
                "error",
                format!(
                    "All tracks failed in playlist \"{}\" ({limit} consecutive failure(s))",
                    self.playlist_name(pid)
                ),
            );
            return;
        }
        // Try the next track (missing local files are skipped at pick time). Failure
        // skips start immediately (`None`: no track fade), so a broken source does
        // not wait behind a fade-in.
        match self.pick_next_in(pid) {
            Some(tid) => self.start_track(pid, tid, 0, false, None),
            None => {
                self.set_silent(pid);
                self.log(
                    "warn",
                    format!(
                        "Playlist \"{}\" has nothing playable",
                        self.playlist_name(pid)
                    ),
                );
            }
        }
    }

    fn handle_obs_event(&mut self, ev: ObsEvent) {
        match ev {
            ObsEvent::Connected { version } => {
                self.obs.connected = true;
                self.obs.version = version.clone();
                self.obs.error = None;
                self.log("info", format!("Connected to OBS {version}"));
            }
            ObsEvent::Disconnected { reason } => {
                // While OBS is unreachable the worker retries with backoff and
                // reports the same failed attempt again and again. Only log /
                // surface the reason on a real transition (was connected) or when
                // the reason itself changes, so retries never spam the log.
                let was_connected = self.obs.connected;
                let reason_changed = self.obs.error.as_deref() != Some(reason.as_str());
                self.obs.connected = false;
                if was_connected || reason_changed {
                    self.obs.error = Some(reason.clone());
                    // Keep playing and keep `live_scene`: a reconnect that reports
                    // the same program scene must not restart or stop playback.
                    self.log("warn", format!("OBS disconnected: {reason}"));
                }
            }
            ObsEvent::Scenes { scenes, current } => {
                // Every OBS scene gets its own playlist as soon as it is learned
                // (and the current scene too when it is not in the list yet).
                let mut names = scenes.clone();
                if let Some(scene) = &current {
                    if !names.iter().any(|s| s == scene) {
                        names.push(scene.clone());
                    }
                }
                for scene in &names {
                    self.ensure_scene_playlist(scene);
                }
                self.obs.scenes = scenes;
                self.obs.current_scene = current.clone();
                if self.obs.connected {
                    if let Some(scene) = current {
                        if self.live_scene.as_deref() != Some(scene.as_str()) {
                            self.activate_scene(scene);
                        }
                    }
                }
            }
            ObsEvent::CurrentScene { scene } => {
                // A scene can be reported before any scene list contains it.
                self.ensure_scene_playlist(&scene);
                self.obs.current_scene = Some(scene.clone());
                if self.live_scene.as_deref() != Some(scene.as_str()) {
                    self.activate_scene(scene);
                }
            }
            ObsEvent::SetupResult { ok, message } => {
                self.obs.setup_message = Some(message.clone());
                if ok {
                    self.log("info", format!("OBS setup: {message}"));
                } else {
                    self.log("warn", format!("OBS setup failed: {message}"));
                }
            }
            ObsEvent::Log { message } => self.log("info", message),
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Best-effort final save (e.g. when the engine thread unwinds).
        if self.dirty.settings {
            let _ = storage::save_settings(&self.dir, &self.settings);
        }
        if self.dirty.library {
            let _ = storage::save_library(&self.dir, &self.library);
        }
        if self.dirty.playlists {
            let _ = storage::save_playlists(&self.dir, &self.playlists);
        }
    }
}

/// A track can be played when it exists in the library and, for local files, the
/// file still exists on disk. YouTube entries are always attempted (network /
/// yt-dlp failures are handled as track failures at play time).
fn engine_track_playable(library: &Library, id: TrackId) -> bool {
    match library.track(id) {
        None => false,
        Some(track) => match &track.source {
            TrackSource::Local { path } => path.is_file(),
            TrackSource::Youtube { .. } => true,
        },
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Channels the test holds to observe what the engine sends to the workers.
    pub(crate) struct TestWiring {
        pub audio_rx: Receiver<AudioCommand>,
        pub obs_rx: Receiver<ObsCommand>,
    }

    impl TestWiring {
        pub fn audio_cmds(&self) -> Vec<AudioCommand> {
            self.audio_rx.try_iter().collect()
        }
        pub fn obs_cmds(&self) -> Vec<ObsCommand> {
            self.obs_rx.try_iter().collect()
        }
    }

    pub(crate) struct TestDir(pub PathBuf);

    impl TestDir {
        pub fn new(tag: &str) -> TestDir {
            use std::sync::atomic::AtomicU32;
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "omm-core-tests-engine-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TestDir(dir)
        }
        pub fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Engine {
        /// Engine wired to inert channels instead of real audio/OBS workers so tests
        /// can inject `InternalEvent`s and inspect the emitted `AudioCommand`s.
        pub(crate) fn for_test(
            dir: PathBuf,
            library: Library,
            playlists: Vec<Playlist>,
            settings: Settings,
        ) -> (Engine, TestWiring) {
            let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<InternalEvent>();
            let (audio_cmd, audio_rx) = crossbeam_channel::unbounded::<AudioCommand>();
            let (obs_cmd, obs_rx) = crossbeam_channel::unbounded::<ObsCommand>();
            let (_cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<Command>();
            let snap_slot: SnapSlot = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
            let engine = Engine {
                dir,
                library,
                playlists,
                settings,
                obs: ObsState::default(),
                playback: PlaybackView::default(),
                audio: AudioView::default(),
                jobs: Vec::new(),
                logs: Vec::new(),
                covers: BTreeMap::new(),
                ytdlp_install: None,
                custom_themes: Vec::new(),
                theme_notice: None,
                theme_notice_seq: 1,
                cover_inflight: HashSet::new(),
                cover_missing: HashSet::new(),
                cover_order: VecDeque::new(),
                ytdlp_job: None,
                runtimes: HashMap::new(),
                live_scene: None,
                current: None,
                stale_ends: 0,
                pending_source_error: None,
                consecutive_failures: 0,
                manual_stopped: false,
                rng: Rng::new(0xC0FFEE),
                next_job_id: 1,
                next_generation: 1,
                pending_jobs: HashMap::new(),
                dirty: Dirty::default(),
                last_save: Instant::now(),
                ev_tx: ev_tx.clone(),
                ev_rx,
                cmd_rx,
                audio_cmd,
                frames_played: Arc::new(AtomicU64::new(0)),
                obs_cmd,
                snap_slot,
            };
            (engine, TestWiring { audio_rx, obs_rx })
        }
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // fixtures tweak one runtime field at a time
mod tests {
    use super::test_support::{TestDir, TestWiring};
    use super::*;
    use crate::api::{Group, Track, TrackSource};
    use std::path::Path;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, b"").unwrap();
        p
    }

    fn local_track(id: TrackId, path: &Path, duration_ms: Option<u64>) -> Track {
        Track {
            id,
            source: TrackSource::Local {
                path: path.to_path_buf(),
            },
            title: format!("Track {id}"),
            channel: None,
            duration_ms,
            group_id: None,
        }
    }

    fn yt_track(id: TrackId, url: &str) -> Track {
        Track {
            id,
            source: TrackSource::Youtube { url: url.into() },
            title: format!("YT {id}"),
            channel: None,
            duration_ms: Some(120_000),
            group_id: None,
        }
    }

    fn playlist(
        id: PlaylistId,
        name: &str,
        scene: Option<&str>,
        mode: PlaybackMode,
        on_enter: OnEnter,
        items: &[TrackId],
    ) -> Playlist {
        Playlist {
            id,
            name: name.into(),
            scene: scene.map(str::to_string),
            mode,
            on_enter,
            items: items.to_vec(),
            paused: false,
        }
    }

    use crate::api::OnEnter;

    /// Library with `n` local tracks backed by real (empty) files + one YouTube track.
    fn fixture(dir: &Path, n: u64) -> Library {
        let mut tracks = Vec::new();
        for id in 1..=n {
            let p = touch(dir, &format!("track{id}.mp3"));
            tracks.push(local_track(id + 100, &p, Some(180_000)));
        }
        tracks.push(yt_track(200, "https://youtu.be/test200"));
        Library {
            tracks,
            groups: Vec::<Group>::new(),
        }
    }

    fn set_frames(engine: &mut Engine, frames: u64) {
        engine.frames_played.store(frames, Ordering::Relaxed);
    }

    /// Extract the kinds of the queued audio commands for compact assertions.
    fn audio_kinds(w: &TestWiring) -> Vec<&'static str> {
        w.audio_cmds()
            .into_iter()
            .map(|c| match c {
                AudioCommand::Play { .. } => "play",
                AudioCommand::Stop => "stop",
                AudioCommand::SetPaused(true) => "pause",
                AudioCommand::SetPaused(false) => "resume",
                AudioCommand::FadePause { .. } => "fade_pause",
                AudioCommand::FadeResume { .. } => "fade_resume",
                AudioCommand::SetVolume(_) => "volume",
                AudioCommand::SetDevice(_) => "device",
                AudioCommand::FadeOut { .. } => "fade_out",
                AudioCommand::Transition { .. } => "transition",
                AudioCommand::Shutdown => "shutdown",
            })
            .collect()
    }

    /// Simulate OBS reporting its current scene (Connected + Scenes).
    fn obs_scene(engine: &mut Engine, scene: &str) {
        engine.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
            version: "5.5.0".into(),
        }));
        engine.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec![scene.to_string(), "Other".into()],
            current: Some(scene.to_string()),
        }));
    }

    fn logs_contain(engine: &Engine, needle: &str) -> bool {
        engine.logs.iter().any(|l| l.text.contains(needle))
    }

    // ------------------------------------------------------------------ scene activation

    #[test]
    fn scene_activation_plays_bound_playlist_in_order() {
        let dir = TestDir::new("activate");
        let lib = fixture(dir.path(), 3);
        // Tracks 101, 102, 103 (local files exist).
        let pls = vec![
            playlist(
                1,
                "Play",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102, 101, 103],
            ),
            playlist(
                2,
                "Other",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[103],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "Scene 1");

        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.scene.as_deref(), Some("Scene 1"));
        assert_eq!(e.playback.playlist_id, Some(1));
        assert_eq!(
            e.playback.track_id,
            Some(102),
            "first item of ordered playlist"
        );
        assert_eq!(e.playback.title, "Track 102");
        assert_eq!(e.playback.duration_ms, Some(180_000));
        assert_eq!(e.playback.position_ms, 0);
        assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
        assert!(e.obs.connected);
        assert!(e.obs.scenes.contains(&"Scene 1".to_string()));
        assert!(logs_contain(
            &e,
            "OBS scene: \"Scene 1\" → playlist \"Play\""
        ));
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
        assert!(e.runtimes.get(&1).unwrap().active);
        assert!(!e.runtimes.get(&2).map(|r| r.active).unwrap_or(false));

        // Repeated identical scene report is ignored (no new audio commands).
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert!(audio_kinds(&w).is_empty());
        assert_eq!(e.playback.track_id, Some(102));
    }

    #[test]
    fn scene_without_tracks_is_silent_with_auto_created_playlist() {
        let dir = TestDir::new("no-playlist");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "Play",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "Nothing Here");

        let pid = e.live_playlist_id().expect("scene playlist auto-created");
        assert_ne!(pid, 1);
        let created = e.playlist(pid).unwrap().clone();
        assert_eq!(created.name, "Nothing Here");
        assert_eq!(created.scene.as_deref(), Some("Nothing Here"));
        assert_eq!(created.mode, PlaybackMode::Shuffle);
        assert_eq!(created.on_enter, OnEnter::Fresh);
        assert!(created.items.is_empty());
        assert!(!created.paused);
        assert!(e.dirty.playlists);

        // Every scene OBS reported has its own playlist (Scenes = [scene, "Other"]).
        assert!(e
            .playlists
            .iter()
            .any(|p| p.scene.as_deref() == Some("Other")));

        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, Some(pid));
        assert_eq!(e.playback.scene.as_deref(), Some("Nothing Here"));
        assert_eq!(e.playback.track_id, None);
        assert!(audio_kinds(&w).is_empty(), "no voice to fade or stop");
        assert!(logs_contain(
            &e,
            "Created playlist \"Nothing Here\" for scene \"Nothing Here\""
        ));
        assert!(logs_contain(
            &e,
            "OBS scene: \"Nothing Here\" → playlist \"Nothing Here\""
        ));
        assert!(!logs_contain(&e, "no playlist"));

        // The same scene reported again never creates a second playlist or logs again.
        let count = e.playlists.len();
        let created_logs = e
            .logs
            .iter()
            .filter(|l| l.text.starts_with("Created playlist"))
            .count();
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Nothing Here".into(),
        }));
        assert_eq!(e.playlists.len(), count);
        assert_eq!(
            e.logs
                .iter()
                .filter(|l| l.text.starts_with("Created playlist"))
                .count(),
            created_logs
        );
    }

    #[test]
    fn scene_switch_saves_position_and_resume_continues() {
        let dir = TestDir::new("resume");
        let lib = fixture(dir.path(), 2);
        let pls = vec![
            playlist(
                1,
                "Resume",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Resume,
                &[101, 102],
            ),
            playlist(
                2,
                "Other",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "Scene 1");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // 20 s of audio played.
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 20);
        e.on_tick();
        assert_eq!(
            e.playback.position_ms, 20_000,
            "tick refreshes the published position"
        );

        // Switch away: old playlist remembers (101, 20000) and the voice is stopped.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(
            e.runtimes.get(&1).unwrap().saved,
            Some(ResumePoint {
                track_id: 101,
                position_ms: 20_000
            })
        );
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.playlist_id, Some(2));
        assert_eq!(e.playback.track_id, Some(102));
        // The new track's Transition (crossfade 500 ms) replaces the old voice
        // without a Stop.
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
        assert_eq!(e.stale_ends, 0);

        // Replacing a voice emits no TrackEnded in the mixer, so the very next
        // TrackEnded is the new voice's own natural end (playlist 2 has one item,
        // so it repeats it).
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(
            e.playback.track_id,
            Some(102),
            "natural end of 102 restarts it"
        );
        assert_eq!(
            audio_kinds(&w),
            vec!["resume", "transition"],
            "natural advance fades the next track in (no Stop)"
        );

        // Back to Scene 1: Resume starts 101 at 20 s (the position saved when we left).
        set_frames(&mut e, 0);
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.playback.position_ms, 20_000);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 20_000);
        assert_eq!(
            e.runtimes.get(&1).unwrap().saved,
            None,
            "resume point consumed"
        );
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

        // Position continues from the offset: +5 s of audio → 25 s.
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5);
        e.on_tick();
        assert_eq!(e.playback.position_ms, 25_000);
    }

    #[test]
    fn on_enter_fresh_ignores_saved_position_and_restart_starts_over() {
        let dir = TestDir::new("fresh-restart");
        let lib = fixture(dir.path(), 3);
        let mut pls = vec![
            playlist(
                1,
                "Fresh",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101, 102, 103],
            ),
            playlist(
                2,
                "Restart",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Restart,
                &[101, 102, 103],
            ),
        ];
        pls[1].paused = false;
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());

        // Fresh: play 101, advance manually to 102 (cursor moves), switch away/back.
        obs_scene(&mut e, "Scene 1");
        assert_eq!(e.playback.track_id, Some(101));
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));
        set_frames(&mut e, 48_000); // 1 s
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        // Restart playlist plays 101 from 0 (even though it has no cursor yet).
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.playback.position_ms, 0);
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));

        // Move Restart playlist's seat away and back: it starts from 0 again.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert_eq!(
            e.playback.track_id,
            Some(103),
            "Fresh continues after cursor"
        );
        set_frames(&mut e, 48_000 * 30);
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(
            e.playback.track_id,
            Some(101),
            "Restart resets cursor and plays first"
        );
        assert_eq!(e.playback.position_ms, 0);

        // Restart also discards a saved resume point.
        e.handle_command(Command::Next); // 102
        set_frames(&mut e, 48_000 * 10);
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Other".into(),
        }));
        assert_eq!(
            e.runtimes
                .get(&2)
                .unwrap()
                .saved
                .as_ref()
                .map(|s| s.track_id),
            Some(102)
        );
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.runtimes.get(&2).unwrap().saved, None);
    }

    #[test]
    fn saved_position_of_removed_track_or_missing_file_falls_back_to_fresh() {
        let dir = TestDir::new("resume-invalid");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Resume,
            &[101, 102],
        )];
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        e.live_scene = Some("S".into());
        e.playback.scene = Some("S".into());
        e.playback.playlist_id = Some(1);
        // Saved track no longer in playlist.
        e.runtimes.entry(1).or_default().saved = Some(ResumePoint {
            track_id: 999,
            position_ms: 5000,
        });
        e.start_for_on_enter(1, None);
        assert_eq!(
            e.playback.track_id,
            Some(101),
            "fallback Fresh starts at index 0"
        );
        assert_eq!(e.playback.position_ms, 0);

        // Saved track in playlist but its file is gone.
        e.stop_voice();
        e.clear_playback_track();
        std::fs::remove_file(dir.path().join("track1.mp3")).unwrap();
        let rt = e.runtimes.entry(1).or_default();
        rt.saved = Some(ResumePoint {
            track_id: 101,
            position_ms: 5000,
        });
        rt.cursor = None;
        rt.last_played = None;
        e.start_for_on_enter(1, None);
        assert_eq!(
            e.playback.track_id,
            Some(102),
            "unplayable saved track skipped"
        );
        assert_eq!(e.playback.position_ms, 0);
    }

    // ------------------------------------------------------------------ pause

    #[test]
    fn paused_playlist_stays_silent_on_scene_return_until_unpaused() {
        let dir = TestDir::new("paused");
        let lib = fixture(dir.path(), 2);
        let pls = vec![
            playlist(
                1,
                "Paused",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101, 102],
            ),
            playlist(
                2,
                "Live",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "Scene 1");
        assert_eq!(e.playback.state, PlayState::Playing);
        let _ = audio_kinds(&w);

        // Pause via TogglePause: voice fades to silence (pause fade default on),
        // playlist.paused persists.
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        assert!(e.playlist(1).unwrap().paused);
        assert!(e.dirty.playlists);
        assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

        // Switching away (to a playing playlist) must not wake the held paused voice:
        // the new track starts with an immediate Play (no Transition), unpaused.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.playlist_id, Some(2));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);

        // Returning to Scene 1 while paused: silent, bound, playlist_id kept, and the
        // paused voice is faded out (scene crossfade instead of a stop).
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert_eq!(e.playback.scene.as_deref(), Some("Scene 1"));
        assert_eq!(e.playback.track_id, None);
        assert_eq!(audio_kinds(&w), vec!["fade_out"]);

        // Unpausing while its scene is live starts playback (on_enter Fresh → next bag/cursor).
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: false,
        });
        assert!(!e.playlist(1).unwrap().paused);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert!(e.playback.track_id.is_some());
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
    }

    #[test]
    fn set_playlist_paused_reflects_live_pause_and_unpause_of_existing_voice() {
        let dir = TestDir::new("pause-cmd");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let track = e.playback.track_id;
        let _ = audio_kinds(&w);

        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: true,
        });
        assert_eq!(e.playback.state, PlayState::Paused);
        assert_eq!(e.playback.track_id, track);
        assert_eq!(audio_kinds(&w), vec!["fade_pause"]);
        // Same value again → no-op.
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: true,
        });
        assert!(audio_kinds(&w).is_empty());

        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: false,
        });
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(
            e.playback.track_id, track,
            "same voice resumed, not restarted"
        );
        assert_eq!(audio_kinds(&w), vec!["fade_resume"]);
    }

    #[test]
    fn paused_resume_playlist_resumes_its_saved_position_when_unpaused() {
        let dir = TestDir::new("paused-resume");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Resume,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 8);
        e.on_tick();
        assert_eq!(e.playback.position_ms, 8_000);

        // Pause the playlist flag while it is not live: its outgoing position is saved
        // when the scene changes, and returning stays silent.
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: true,
        });
        // (pausing while live freezes the voice; now leave the scene)
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Other".into(),
        }));
        assert_eq!(
            e.runtimes.get(&1).unwrap().saved,
            Some(ResumePoint {
                track_id: 101,
                position_ms: 8_000
            })
        );
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "S".into(),
        }));
        assert_eq!(
            e.playback.state,
            PlayState::Stopped,
            "paused playlist stays silent"
        );
        assert_eq!(e.playback.playlist_id, Some(1));
        assert!(audio_kinds(&w).iter().all(|k| *k != "play"));

        // Unpausing while live: Resume resumes track 101 at 8 s.
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: false,
        });
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.playback.position_ms, 8_000);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 8_000);
        assert_eq!(
            e.runtimes.get(&1).unwrap().saved,
            None,
            "resume point consumed"
        );
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
    }

    #[test]
    fn pausing_a_non_live_playlist_only_persists_the_flag() {
        let dir = TestDir::new("pause-other");
        let lib = fixture(dir.path(), 2);
        let pls = vec![
            playlist(
                1,
                "Live",
                Some("S1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
            playlist(
                2,
                "NotLive",
                Some("S2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S1");
        let _ = audio_kinds(&w);
        e.handle_command(Command::SetPlaylistPaused {
            id: 2,
            paused: true,
        });
        assert!(e.playlist(2).unwrap().paused);
        assert!(e.dirty.playlists);
        assert_eq!(
            e.playback.state,
            PlayState::Playing,
            "live playlist unaffected"
        );
        assert!(audio_kinds(&w).is_empty());

        // When Scene 2 becomes live later it stays silent because it is paused.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "S2".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, Some(2));
        assert_eq!(e.playback.track_id, None);
        assert_eq!(
            audio_kinds(&w),
            vec!["fade_out"],
            "going silent on a scene switch uses a fade-out under crossfade"
        );
    }

    // ------------------------------------------------------------------ transport commands

    #[test]
    fn ordered_next_prev_stop_and_wrap() {
        let dir = TestDir::new("transport");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(103));
        let _ = audio_kinds(&w);
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(101), "wraps to first");
        let _ = audio_kinds(&w);

        // Prev at position 0 goes to previous index wrapping (101 → 103).
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(103));
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(102));
        let _ = audio_kinds(&w);

        // Prev past 3 s restarts the current track from 0.
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 4);
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(102), "same track restarted");
        assert_eq!(e.playback.position_ms, 0);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 0);
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

        // At exactly 3 s or less it goes back normally.
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 3);
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // Stop: stops the voice, keeps the playlist, state Stopped.
        e.handle_command(Command::Stop);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert_eq!(e.playback.scene.as_deref(), Some("S"));
        assert!(e.manual_stopped);
        assert_eq!(audio_kinds(&w), vec!["stop"]);

        // The Stop-induced TrackEnded is swallowed.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert!(audio_kinds(&w).is_empty());

        // A later Next starts again from where the ordered cursor is.
        e.handle_command(Command::Next);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102));
        assert!(!e.manual_stopped);
        let _ = audio_kinds(&w);
    }

    #[test]
    fn stop_then_toggle_pause_starts_per_on_enter() {
        let dir = TestDir::new("stop-toggle");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Resume,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // Play 10 s, Stop: position saved as a resume point.
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 10);
        e.handle_command(Command::Stop);
        assert_eq!(
            e.runtimes.get(&1).unwrap().saved,
            Some(ResumePoint {
                track_id: 101,
                position_ms: 10_000
            })
        );
        assert_eq!(audio_kinds(&w), vec!["stop"]);
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // stale Stop end

        // TogglePause on a stopped live playlist: not paused flag, starts per on_enter
        // (Resume → 101 at 10 s).
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.playback.position_ms, 10_000);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 10_000);
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
    }

    #[test]
    fn toggle_pause_clears_paused_flag_when_starting_from_silence() {
        let dir = TestDir::new("toggle-unpause");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        e.playlists[0].paused = true;
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert!(audio_kinds(&w).is_empty());

        e.handle_command(Command::TogglePause);
        assert!(!e.playlist(1).unwrap().paused);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
    }

    #[test]
    fn next_unpauses_and_moves_on_from_a_paused_voice() {
        let dir = TestDir::new("next-paused");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let _ = audio_kinds(&w);
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        assert!(e.playlist(1).unwrap().paused);
        let _ = audio_kinds(&w);

        e.handle_command(Command::Next);
        assert!(
            !e.playlist(1).unwrap().paused,
            "explicit Next clears paused"
        );
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102));
        // Unpausing + Next: the new Play clears the pause gate and replaces the voice.
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
    }

    #[test]
    fn stop_then_scene_change_and_back_starts_again() {
        let dir = TestDir::new("stop-scene");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S1"),
            PlaybackMode::Ordered,
            OnEnter::Restart,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S1");
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));
        e.handle_command(Command::Stop);
        assert_eq!(e.playback.state, PlayState::Stopped);
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // stale

        // Same scene notification doesn't restart.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "S1".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);

        // Entering another scene and coming back restarts per on_enter.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "S2".into(),
        }));
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "S1".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(
            e.playback.track_id,
            Some(101),
            "Restart restarts from the top"
        );
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    }

    #[test]
    fn seek_restarts_current_track_and_preserves_paused_state() {
        let dir = TestDir::new("seek");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let gen0 = e.current.as_ref().unwrap().generation;
        let _ = audio_kinds(&w);
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5);
        e.handle_command(Command::Seek {
            position_ms: 30_000,
        });
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101), "same track");
        assert_eq!(e.playback.position_ms, 30_000);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 30_000);
        assert!(
            e.current.as_ref().unwrap().generation > gen0,
            "new source generation"
        );
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);

        // Seek while paused: the pause gate is set BEFORE Play so the new source
        // starts frozen without sounding even for a moment.
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        let _ = audio_kinds(&w);
        e.handle_command(Command::Seek {
            position_ms: 45_000,
        });
        assert_eq!(
            e.playback.state,
            PlayState::Paused,
            "paused state preserved"
        );
        assert_eq!(e.playback.position_ms, 45_000);
        assert!(e.playlist(1).unwrap().paused);
        assert_eq!(audio_kinds(&w), vec!["pause", "play"]);

        // Seek clamps to the known duration.
        e.handle_command(Command::Seek {
            position_ms: 999_999,
        });
        assert_eq!(e.playback.position_ms, 180_000);
        assert_eq!(audio_kinds(&w), vec!["pause", "play"]);

        // Seek with no loaded track does nothing.
        e.handle_command(Command::Stop);
        let _ = audio_kinds(&w);
        e.handle_command(Command::Seek { position_ms: 1000 });
        assert!(audio_kinds(&w).is_empty());
        assert_eq!(e.playback.state, PlayState::Stopped);
    }

    // ------------------------------------------------------------------ shuffle / mode toggle

    #[test]
    fn shuffle_next_cycles_through_all_items_without_boundary_repeat() {
        let dir = TestDir::new("shuffle-next");
        let lib = fixture(dir.path(), 4);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Shuffle,
            OnEnter::Fresh,
            &[101, 102, 103, 104],
        )];
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let mut seq = vec![e.playback.track_id.unwrap()];
        for _ in 0..15 {
            e.handle_command(Command::Next);
            seq.push(e.playback.track_id.unwrap());
        }
        // Every 4 picks are a full permutation starting from the first pick.
        assert_eq!(seq.len(), 16);
        for cycle in seq.chunks(4) {
            let mut v = cycle.to_vec();
            v.sort_unstable();
            assert_eq!(
                v,
                vec![101, 102, 103, 104],
                "each cycle plays every track once: {seq:?}"
            );
        }
        // No immediate repeat, including across cycle boundaries.
        for w in seq.windows(2) {
            assert_ne!(w[0], w[1], "no immediate repeat: {seq:?}");
        }
    }

    #[test]
    fn shuffle_skips_missing_files_and_removed_tracks() {
        let dir = TestDir::new("shuffle-skip");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Shuffle,
            OnEnter::Fresh,
            &[101, 102, 103, 104],
        )];
        // 104 is not in the library at all (stale item), and remove 102's file.
        std::fs::remove_file(dir.path().join("track2.mp3")).unwrap();
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20 {
            let id = e.playback.track_id.unwrap();
            assert!(
                id == 101 || id == 103,
                "only playable tracks (101, 103), got {id}"
            );
            seen.insert(id);
            e.handle_command(Command::Next);
        }
        assert_eq!(seen.len(), 2, "both playable items are played");

        // With nothing playable → silent, not stuck.
        std::fs::remove_file(dir.path().join("track1.mp3")).unwrap();
        std::fs::remove_file(dir.path().join("track3.mp3")).unwrap();
        e.handle_command(Command::Next);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert!(logs_contain(&e, "nothing playable"));
    }

    #[test]
    fn shuffle_prev_uses_history_and_restarts_current_when_empty() {
        let dir = TestDir::new("shuffle-prev");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Shuffle,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let a = e.playback.track_id.unwrap();
        e.handle_command(Command::Next);
        let b = e.playback.track_id.unwrap();
        e.handle_command(Command::Next);
        let c = e.playback.track_id.unwrap();
        assert_eq!(c, e.runtimes.get(&1).unwrap().last_played.unwrap());
        let _ = audio_kinds(&w);

        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(b), "back to previous via history");
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(a));
        let _ = audio_kinds(&w);

        // History exhausted → restart the current track from 0.
        set_frames(&mut e, audio::SAMPLE_RATE as u64);
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(a));
        assert_eq!(e.playback.position_ms, 0);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 0);
        let _ = audio_kinds(&w);

        // Single item playlist: Prev always restarts the same item.
        let (mut e2, _w2) = {
            let pls2 = vec![playlist(
                1,
                "One",
                Some("S"),
                PlaybackMode::Shuffle,
                OnEnter::Fresh,
                &[101],
            )];
            Engine::for_test(
                dir.path().to_path_buf(),
                fixture(dir.path(), 1),
                pls2,
                Settings::default(),
            )
        };
        obs_scene(&mut e2, "S");
        assert_eq!(e2.playback.track_id, Some(101));
        e2.handle_command(Command::Next);
        assert_eq!(e2.playback.track_id, Some(101));
        e2.handle_command(Command::Prev);
        assert_eq!(e2.playback.track_id, Some(101));
    }

    #[test]
    fn live_mode_toggle_keeps_current_track_and_rebuilds_next() {
        let dir = TestDir::new("mode-toggle");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let gen_before = e.current.as_ref().unwrap().generation;
        let _ = audio_kinds(&w);

        // Ordered → Shuffle: current voice untouched, bag rebuilt without 101 first.
        e.handle_command(Command::SetPlaylistMode {
            id: 1,
            mode: PlaybackMode::Shuffle,
        });
        assert!(
            audio_kinds(&w).is_empty(),
            "mode toggle never interrupts the voice"
        );
        assert_eq!(e.current.as_ref().unwrap().generation, gen_before);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert!(e.dirty.playlists);
        let rt = e.runtimes.get(&1).unwrap();
        assert_eq!(rt.bag.len(), 3);
        assert_ne!(
            rt.bag.front().copied(),
            Some(101),
            "current track not first in new bag"
        );
        let expected_next = rt.bag.front().copied().unwrap();

        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(expected_next));

        // Shuffle → Ordered: cursor is set to the current track, next is the item after it.
        let cur_id = expected_next;
        let cur_idx = e
            .playlist(1)
            .unwrap()
            .items
            .iter()
            .position(|&t| t == cur_id)
            .unwrap();
        e.handle_command(Command::SetPlaylistMode {
            id: 1,
            mode: PlaybackMode::Ordered,
        });
        assert_eq!(e.runtimes.get(&1).unwrap().cursor, Some(cur_idx));
        assert!(e.runtimes.get(&1).unwrap().bag.is_empty());
        e.handle_command(Command::Next);
        let after = e.playlist(1).unwrap().items[(cur_idx + 1) % 3];
        assert_eq!(e.playback.track_id, Some(after));

        // Setting the same mode again is a no-op.
        let dirties_before = e.dirty.playlists;
        e.handle_command(Command::SetPlaylistMode {
            id: 1,
            mode: PlaybackMode::Ordered,
        });
        assert_eq!(e.dirty.playlists, dirties_before);
    }

    // ------------------------------------------------------------------ natural end & failures

    #[test]
    fn natural_track_end_advances_and_stale_source_failure_is_ignored() {
        let dir = TestDir::new("natural-end");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // A source failure tagged with an old generation is ignored.
        let gen = e.current.as_ref().unwrap().generation;
        e.handle_internal(InternalEvent::Source {
            generation: gen + 100,
            event: SourceEvent::Failed {
                message: "stale".into(),
            },
        });
        assert!(e.pending_source_error.is_none());

        // TrackEnded with no failure → natural end → next track.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102));
        assert!(e.playback.last_error.is_none());
        assert_eq!(
            audio_kinds(&w),
            vec!["resume", "transition"],
            "natural advance fades the next track in (no Stop needed)"
        );

        // Natural end keeps wrapping.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.track_id, Some(103));
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.consecutive_failures, 0);
    }

    #[test]
    fn failure_skips_to_next_then_stops_after_all_failed() {
        let dir = TestDir::new("failures");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // Track 101 fails at the source, then its stream ends.
        let gen = e.current.as_ref().unwrap().generation;
        e.handle_internal(InternalEvent::Source {
            generation: gen,
            event: SourceEvent::Failed {
                message: "yt-dlp exploded".into(),
            },
        });
        assert_eq!(e.pending_source_error.as_ref().map(|(g, _)| *g), Some(gen));
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.consecutive_failures, 1);
        assert_eq!(e.playback.last_error.as_deref(), Some("yt-dlp exploded"));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102), "skipped to next");
        assert!(logs_contain(
            &e,
            "Playback failed: \"Track 101\": yt-dlp exploded"
        ));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);

        // Track 102 fails as well → limit (2 playable) reached → stop + log.
        let gen2 = e.current.as_ref().unwrap().generation;
        e.handle_internal(InternalEvent::Source {
            generation: gen2,
            event: SourceEvent::Failed {
                message: "decode error".into(),
            },
        });
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.consecutive_failures, 2);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert_eq!(e.playback.last_error.as_deref(), Some("decode error"));
        assert!(logs_contain(&e, "All tracks failed"));
        assert!(
            !audio_kinds(&w).contains(&"play"),
            "no further voice started"
        );

        // A manual command resets the failure counter and tries again.
        e.handle_command(Command::Next);
        assert_eq!(e.consecutive_failures, 0);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert!(e.playback.last_error.is_none());
    }

    #[test]
    fn failure_counter_resets_on_natural_end_and_scene_change() {
        let dir = TestDir::new("failure-reset");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");

        // Fail 101 → moves to 102 (failures = 1).
        let gen = e.current.as_ref().unwrap().generation;
        e.handle_internal(InternalEvent::Source {
            generation: gen,
            event: SourceEvent::Failed {
                message: "boom".into(),
            },
        });
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.consecutive_failures, 1);
        assert_eq!(e.playback.track_id, Some(102));

        // 102 ends naturally → counter resets.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.consecutive_failures, 0);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(
            e.playback.last_error.as_deref(),
            Some("boom"),
            "error stays until next user action / scene change"
        );

        // Failure again, then scene switch resets the counter and error.
        let gen = e.current.as_ref().unwrap().generation;
        e.handle_internal(InternalEvent::Source {
            generation: gen,
            event: SourceEvent::Failed {
                message: "boom2".into(),
            },
        });
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.consecutive_failures, 1);
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Other".into(),
        }));
        assert_eq!(e.consecutive_failures, 0);
        assert!(e.playback.last_error.is_none());
        // And switching back retries from the start of the playlist's on_enter rule.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "S".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Playing);
    }

    #[test]
    fn failure_on_last_remaining_track_stops_when_nothing_playable() {
        let dir = TestDir::new("failure-none");
        let lib = fixture(dir.path(), 1);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Shuffle,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let gen = e.current.as_ref().unwrap().generation;
        // Delete the file before the failure is processed: nothing playable is left.
        std::fs::remove_file(dir.path().join("track1.mp3")).unwrap();
        e.handle_internal(InternalEvent::Source {
            generation: gen,
            event: SourceEvent::Failed {
                message: "gone".into(),
            },
        });
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        // playable_count is now 0 → limit 1 → failure 1 stops with All tracks failed.
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert!(logs_contain(&e, "All tracks failed"));
    }

    // ------------------------------------------------------------------ audio device events

    #[test]
    fn device_started_and_error_update_audio_view() {
        let dir = TestDir::new("audio-events");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let _ = audio_kinds(&w);

        e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceStarted {
            name: "CABLE Input (VB-Audio Virtual Cable)".into(),
        }));
        assert_eq!(e.audio.device_name, "CABLE Input (VB-Audio Virtual Cable)");
        assert!(e.audio.device_ok);
        assert_eq!(e.audio.message, None);
        assert!(logs_contain(&e, "Audio output started"));

        // Device loss while a voice is active: stop the voice, do NOT count a failure,
        // do NOT start the next track. The TrackEnded the worker emits is swallowed.
        e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
            message: "device removed".into(),
        }));
        assert!(!e.audio.device_ok);
        assert_eq!(e.audio.message.as_deref(), Some("device removed"));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert_eq!(e.consecutive_failures, 0);
        assert_eq!(e.playback.last_error, None);
        assert_eq!(e.stale_ends, 1);
        assert!(logs_contain(&e, "Audio device error: device removed"));

        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.stale_ends, 0);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert!(
            audio_kinds(&w).is_empty(),
            "no restart / no spin after device loss"
        );

        // Recovery: DeviceStarted clears the message; user Next plays again.
        e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceStarted {
            name: "CABLE Input".into(),
        }));
        assert!(e.audio.device_ok);
        assert_eq!(e.audio.message, None);
        e.handle_command(Command::Next);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

        // DeviceError with no active voice: just updates the audio view.
        e.handle_command(Command::Stop);
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // stale stop end
        e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
            message: "gone".into(),
        }));
        assert_eq!(
            e.stale_ends, 0,
            "no voice was active → no TrackEnded to expect"
        );
        assert_eq!(e.playback.state, PlayState::Stopped);
    }

    // ------------------------------------------------------------------ stale ends

    #[test]
    fn replacing_a_voice_needs_no_stop_and_stale_ends_never_swallow_real_ends() {
        // Mixer semantics: Play replaces an active voice immediately and silently
        // (no TrackEnded). So switching tracks never sends Stop and never expects a
        // stale end; the next TrackEnded is always the new voice's own end.
        let dir = TestDir::new("stale-ends");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(e.stale_ends, 0);
        assert_eq!(
            audio_kinds(&w),
            vec!["resume", "transition"],
            "no Stop before replacement (track fade Transition)"
        );

        // The very next TrackEnded belongs to the new voice → advances to 103.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.track_id, Some(103));
        let _ = audio_kinds(&w);

        // Rapid Next presses: each Play replaces the previous voice silently.
        e.handle_command(Command::Next); // 101
        e.handle_command(Command::Next); // 102
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(e.stale_ends, 0);
        assert_eq!(
            audio_kinds(&w),
            vec!["resume", "transition", "resume", "transition"]
        );
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(
            e.playback.track_id,
            Some(103),
            "only one end was pending for 102"
        );
        let _ = audio_kinds(&w);

        // Stop: one Stop is sent and the engine forgets the voice. The fade-out
        // TrackEnded (and any other stray TrackEnded while idle) is ignored.
        e.handle_command(Command::Stop);
        assert!(e.current.is_none());
        assert_eq!(audio_kinds(&w), vec!["stop"]);
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // fade-out end
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // stray
        assert_eq!(e.stale_ends, 0);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);
        assert!(!audio_kinds(&w).contains(&"play"), "nothing restarted");
    }

    // ------------------------------------------------------------------ library/playlist commands

    #[test]
    fn import_local_files_command_adds_dedupes_and_marks_dirty() {
        let dir = TestDir::new("import-cmd");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        let a = touch(dir.path(), "New Song.MP3");
        let b = touch(dir.path(), "notes.txt");
        let c = dir.path().join("nope.wav");

        e.handle_command(Command::ImportLocalFiles(vec![a.clone(), b, c, a.clone()]));
        assert_eq!(e.library.tracks.len(), 3, "2 fixture tracks + 1 imported");
        assert!(e.dirty.library);
        let added = e
            .library
            .tracks
            .iter()
            .find(|t| t.title == "New Song")
            .unwrap();
        assert_eq!(added.id, 201);
        assert!(logs_contain(&e, "Imported 1 track(s) (skipped 1 duplicate(s), 1 unsupported file(s), 1 missing/unreadable)"));

        // Importing the same file again: duplicate only, stays not-quite-dirty (already dirty here).
        e.dirty.library = false;
        e.handle_command(Command::ImportLocalFiles(vec![a]));
        assert_eq!(e.library.tracks.len(), 3);
        assert!(!e.dirty.library, "no change → no save scheduled");
        assert!(logs_contain(&e, "Imported 0 track(s)"));
    }

    #[test]
    fn remove_track_command_cleans_playlists_and_advances_if_playing() {
        let dir = TestDir::new("remove-track");
        let lib = fixture(dir.path(), 3);
        let pls = vec![
            playlist(
                1,
                "P",
                Some("S"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101, 102, 103],
            ),
            playlist(
                2,
                "Q",
                Some("S2"),
                PlaybackMode::Shuffle,
                OnEnter::Fresh,
                &[102, 103],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // Remove the playing track 101.
        e.handle_command(Command::RemoveTrack(101));
        assert!(e.library.track(101).is_none());
        assert_eq!(e.playlist(1).unwrap().items, vec![102, 103]);
        assert!(e.dirty.library && e.dirty.playlists);
        // The next track's Play replaces the old voice silently.
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(e.playback.playlist_id, Some(1));
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

        // Remove a non-playing track that is in playlist 2 as well.
        let _ = audio_kinds(&w);
        e.handle_command(Command::RemoveTrack(103));
        assert_eq!(e.playlist(1).unwrap().items, vec![102]);
        assert_eq!(e.playlist(2).unwrap().items, vec![102]);
        assert!(e
            .runtimes
            .get(&2)
            .is_none_or(|r| !r.bag.contains(&103) && !r.history.contains(&103)));
        assert_eq!(e.playback.track_id, Some(102), "playback untouched");
        assert!(audio_kinds(&w).is_empty());
        assert!(logs_contain(
            &e,
            "Removed track \"Track 103\" and from 2 playlist(s)"
        ));

        // Unknown id is a no-op.
        e.dirty.library = false;
        e.handle_command(Command::RemoveTrack(999));
        assert!(!e.dirty.library);
    }

    #[test]
    fn remove_track_of_paused_live_playlist_stays_silent() {
        let dir = TestDir::new("remove-paused");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        let _ = audio_kinds(&w);
        e.handle_command(Command::RemoveTrack(101));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert!(e.playlist(1).unwrap().paused, "pause flag persists");
        assert_eq!(audio_kinds(&w), vec!["stop"]);
        // Unpausing now starts the remaining track.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // stale from stop
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102));
    }

    #[test]
    fn legacy_playlist_create_delete_and_scene_commands_are_safe() {
        let dir = TestDir::new("playlist-cmds");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "Existing",
            Some("S1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let settings = Settings {
            default_on_enter: OnEnter::Resume,
            ..Settings::default()
        };
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
        obs_scene(&mut e, "S1");
        assert_eq!(e.playback.playlist_id, Some(1));
        // obs_scene reported [S1, Other]: "Other" got its own auto-created playlist.
        let other = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("Other"))
            .cloned()
            .expect("Other playlist auto-created");
        assert_eq!(other.name, "Other");
        assert_eq!(other.mode, PlaybackMode::Shuffle);
        assert_eq!(other.on_enter, OnEnter::Resume);
        let _ = audio_kinds(&w);
        e.dirty.playlists = false;

        // Create with no scene is ignored: never an unbound playlist.
        e.handle_command(Command::CreatePlaylist {
            name: "Loose".into(),
            scene: None,
        });
        assert!(!e.dirty.playlists);
        assert_eq!(e.playlists.len(), 2);
        assert!(logs_contain(&e, "Ignored CreatePlaylist without a scene"));
        assert!(audio_kinds(&w).is_empty());

        // Create for a scene that already has a playlist (even the live one) is a
        // no-op: no duplicate, playback untouched.
        e.handle_command(Command::CreatePlaylist {
            name: "Duplicate".into(),
            scene: Some("S1".into()),
        });
        assert!(!e.dirty.playlists);
        assert_eq!(e.playlists.len(), 2);
        assert_eq!(e.playlist(1).unwrap().name, "Existing");
        assert!(audio_kinds(&w).is_empty());

        // Create for a scene without a playlist: that scene's one playlist, named
        // after the trimmed scene (the requested name is ignored) with the default
        // on_enter.
        e.handle_command(Command::CreatePlaylist {
            name: "Second".into(),
            scene: Some(" S2 ".into()),
        });
        let created = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("S2"))
            .cloned()
            .expect("S2 playlist created");
        assert_eq!(created.name, "S2");
        assert_eq!(created.mode, PlaybackMode::Shuffle);
        assert_eq!(created.on_enter, OnEnter::Resume);
        assert!(!created.paused);
        assert!(created.items.is_empty());
        assert!(e.dirty.playlists);
        assert_eq!(e.playback.playlist_id, Some(1), "new scene is not live");
        assert!(audio_kinds(&w).is_empty());

        // A second create for the same scene does nothing.
        e.dirty.playlists = false;
        e.handle_command(Command::CreatePlaylist {
            name: "Again".into(),
            scene: Some("S2".into()),
        });
        assert!(!e.dirty.playlists);
        assert_eq!(e.playlist(created.id).unwrap().name, "S2");

        // Every scene playlist is simply named after its scene (no custom names).
        e.handle_command(Command::CreatePlaylist {
            name: "   ".into(),
            scene: Some("S3".into()),
        });
        let blank = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("S3"))
            .cloned()
            .unwrap();
        assert_eq!(blank.name, "S3");
        e.handle_command(Command::CreatePlaylist {
            name: "playlist".into(),
            scene: Some("S4".into()),
        });
        let dup = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("S4"))
            .cloned()
            .unwrap();
        assert_eq!(dup.name, "S4");

        // Rename is retired: the name stays tied to the scene, no dirty/save.
        e.dirty.playlists = false;
        e.handle_command(Command::RenamePlaylist {
            id: 1,
            name: "  Renamed ".into(),
        });
        assert_eq!(e.playlist(1).unwrap().name, "Existing", "name unchanged");
        assert_eq!(e.playlist(1).unwrap().scene.as_deref(), Some("S1"));
        assert_eq!(e.live_playlist_id(), Some(1));
        assert!(!e.dirty.playlists, "rename never dirties playlists");
        assert!(logs_contain(&e, "Ignored RenamePlaylist"));

        // Delete is ignored: the live playlist keeps playing.
        let _ = audio_kinds(&w);
        e.dirty.playlists = false;
        e.handle_command(Command::DeletePlaylist(1));
        assert!(e.playlist(1).is_some());
        assert_eq!(e.playlist(1).unwrap().scene.as_deref(), Some("S1"));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert!(!e.dirty.playlists);
        assert!(audio_kinds(&w).is_empty());

        // SetPlaylistScene is ignored: bindings are fixed to scenes.
        e.handle_command(Command::SetPlaylistScene {
            id: 1,
            scene: Some("Other".into()),
        });
        assert_eq!(e.playlist(1).unwrap().scene.as_deref(), Some("S1"));
        assert_eq!(
            e.playlist(other.id).unwrap().scene.as_deref(),
            Some("Other")
        );
        assert!(!e.dirty.playlists);
        assert!(audio_kinds(&w).is_empty());
    }

    #[test]
    fn scenes_events_create_one_playlist_per_scene_and_keep_missing_ones() {
        let dir = TestDir::new("scene-playlists");
        let lib = fixture(dir.path(), 2);
        let settings = Settings {
            default_on_enter: OnEnter::Restart,
            ..Settings::default()
        };
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
        e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
            version: "5.5.0".into(),
        }));
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec!["A".into(), "B".into()],
            current: Some("B".into()),
        }));
        assert_eq!(e.playlists.len(), 2, "one playlist per scene");
        let a = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("A"))
            .cloned()
            .unwrap();
        let b = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("B"))
            .cloned()
            .unwrap();
        assert_eq!(a.name, "A");
        assert_eq!(a.mode, PlaybackMode::Shuffle);
        assert_eq!(a.on_enter, OnEnter::Restart);
        assert!(a.items.is_empty());
        assert!(!a.paused);
        assert_eq!(b.scene.as_deref(), Some("B"));
        assert!(e.dirty.playlists);
        // B is the program scene: live but empty → silent with its playlist id.
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, Some(b.id));
        assert_eq!(e.playback.scene.as_deref(), Some("B"));
        assert!(audio_kinds(&w).is_empty());

        // Put an item in B, then OBS drops B from its scene list: B keeps its
        // playlist and items (never unassigned or deleted), C gets a new one.
        e.handle_command(Command::AddToPlaylist {
            playlist_id: b.id,
            track_ids: vec![101],
        });
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec!["A".into(), "C".into()],
            current: Some("A".into()),
        }));
        assert!(
            e.playlist(b.id).is_some(),
            "missing scene keeps its playlist"
        );
        assert_eq!(e.playlist(b.id).unwrap().items, vec![101]);
        assert_eq!(e.playlists.len(), 3, "C added, A/B kept");
        let c = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("C"))
            .cloned()
            .unwrap();
        assert_eq!(c.name, "C");
        assert_eq!(e.obs.current_scene.as_deref(), Some("A"));
        assert_eq!(e.playback.playlist_id, Some(a.id));
        assert_eq!(e.playback.state, PlayState::Stopped);

        // A current scene not in the reported list also gets its playlist.
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec!["A".into(), "C".into()],
            current: Some("Hidden".into()),
        }));
        let hidden = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("Hidden"))
            .cloned()
            .expect("current scene outside the list gets a playlist");
        assert_eq!(hidden.name, "Hidden");
        assert_eq!(e.playback.playlist_id, Some(hidden.id));
        assert_eq!(e.obs.scenes, vec!["A".to_string(), "C".to_string()]);

        // A scene first seen only through CurrentScene gets its playlist too.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Z".into(),
        }));
        let z = e
            .playlists
            .iter()
            .find(|p| p.scene.as_deref() == Some("Z"))
            .cloned()
            .expect("CurrentScene creates the scene playlist");
        assert_eq!(z.name, "Z");
        assert_eq!(e.playback.playlist_id, Some(z.id));
        assert_eq!(e.playback.scene.as_deref(), Some("Z"));
        assert_eq!(e.playlists.len(), 5);

        // Re-reporting the same scenes creates nothing new.
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec![
                "A".into(),
                "C".into(),
                "Z".into(),
                "Hidden".into(),
                "B".into(),
            ],
            current: Some("Z".into()),
        }));
        assert_eq!(e.playlists.len(), 5);
    }

    #[test]
    fn add_remove_move_playlist_items() {
        let dir = TestDir::new("items");
        let lib = fixture(dir.path(), 4); // ids 101..104 + 200
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));
        let _ = audio_kinds(&w);

        // Add: duplicates and unknown ids ignored.
        e.dirty.playlists = false;
        e.handle_command(Command::AddToPlaylist {
            playlist_id: 1,
            track_ids: vec![101, 104, 999, 104],
        });
        assert_eq!(e.playlist(1).unwrap().items, vec![101, 102, 103, 104]);
        assert!(e.dirty.playlists);
        e.handle_command(Command::AddToPlaylist {
            playlist_id: 1,
            track_ids: vec![101],
        });
        assert_eq!(e.playlist(1).unwrap().items.len(), 4);
        assert!(
            audio_kinds(&w).is_empty(),
            "adding items never interrupts playback"
        );

        // Move while playing: current track uninterrupted, cursor follows track 102.
        e.dirty.playlists = false;
        e.handle_command(Command::MovePlaylistItem {
            playlist_id: 1,
            from: 0,
            to: 3,
        });
        assert!(
            audio_kinds(&w).is_empty(),
            "moving items never interrupts playback"
        );
        assert_eq!(e.playlist(1).unwrap().items, vec![102, 103, 104, 101]);
        assert_eq!(
            e.runtimes.get(&1).unwrap().cursor,
            Some(0),
            "cursor still on 102"
        );
        assert!(e.dirty.playlists);
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(103));

        // Invalid move (from out of range) → no dirty, no change.
        e.dirty.playlists = false;
        e.handle_command(Command::MovePlaylistItem {
            playlist_id: 1,
            from: 9,
            to: 0,
        });
        assert!(!e.dirty.playlists);
        e.handle_command(Command::MovePlaylistItem {
            playlist_id: 1,
            from: 1,
            to: 1,
        });
        assert!(!e.dirty.playlists, "no-op move is not dirty");

        // Remove the currently playing item (103 at index 1 now): next track's Play
        // replaces the voice silently and continues from the adjusted cursor.
        let _ = audio_kinds(&w);
        e.handle_command(Command::RemoveFromPlaylist {
            playlist_id: 1,
            index: 1,
        });
        assert_eq!(e.playlist(1).unwrap().items, vec![102, 104, 101]);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(104), "next after removed");
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

        // Remove a non-playing item: playback untouched.
        e.dirty.playlists = false;
        let _ = audio_kinds(&w);
        e.handle_command(Command::RemoveFromPlaylist {
            playlist_id: 1,
            index: 2,
        }); // 101
        assert_eq!(e.playlist(1).unwrap().items, vec![102, 104]);
        assert!(e.dirty.playlists);
        assert_eq!(e.playback.track_id, Some(104));
        assert!(audio_kinds(&w).is_empty());

        // Out-of-bounds remove → no-op.
        e.dirty.playlists = false;
        e.handle_command(Command::RemoveFromPlaylist {
            playlist_id: 1,
            index: 9,
        });
        assert!(!e.dirty.playlists);
    }

    #[test]
    fn removing_the_current_track_from_a_paused_playlist_stays_silent() {
        let dir = TestDir::new("items-paused");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        e.handle_command(Command::TogglePause);
        let _ = audio_kinds(&w);
        e.handle_command(Command::RemoveFromPlaylist {
            playlist_id: 1,
            index: 0,
        });
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert!(e.playlist(1).unwrap().paused);
        assert_eq!(audio_kinds(&w), vec!["stop"]);
    }

    #[test]
    fn group_commands() {
        let dir = TestDir::new("groups");
        let lib = fixture(dir.path(), 3);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        e.handle_command(Command::CreateGroup {
            name: "Lo-fi".into(),
            track_ids: vec![101, 102, 999],
        });
        assert_eq!(e.library.groups.len(), 1);
        let gid = e.library.groups[0].id;
        assert_eq!(e.library.track(101).unwrap().group_id, Some(gid));
        assert_eq!(e.library.track(102).unwrap().group_id, Some(gid));
        assert!(e.dirty.library);

        e.dirty.library = false;
        e.handle_command(Command::RenameGroup {
            id: gid,
            name: "Chill".into(),
        });
        assert_eq!(e.library.group(gid).unwrap().name, "Chill");
        assert!(e.dirty.library);

        e.dirty.library = false;
        e.handle_command(Command::SetGroupCollapsed {
            id: gid,
            collapsed: true,
        });
        assert!(e.library.group(gid).unwrap().collapsed);
        assert!(e.dirty.library);
        e.dirty.library = false;
        e.handle_command(Command::SetGroupCollapsed {
            id: gid,
            collapsed: true,
        });
        assert!(!e.dirty.library, "same value is a no-op");

        e.dirty.library = false;
        e.handle_command(Command::SetTracksGroup {
            track_ids: vec![103],
            group_id: Some(gid),
        });
        assert_eq!(e.library.track(103).unwrap().group_id, Some(gid));
        assert!(e.dirty.library);
        e.handle_command(Command::SetTracksGroup {
            track_ids: vec![101],
            group_id: None,
        });
        assert_eq!(e.library.track(101).unwrap().group_id, None);
        // Unknown group → no change, not dirty.
        e.dirty.library = false;
        e.handle_command(Command::SetTracksGroup {
            track_ids: vec![101],
            group_id: Some(999),
        });
        assert_eq!(e.library.track(101).unwrap().group_id, None);
        assert!(!e.dirty.library);

        e.handle_command(Command::DeleteGroup(gid));
        assert!(e.library.groups.is_empty());
        assert!(e.library.tracks.iter().all(|t| t.group_id.is_none()));
        // Unknown group rename/delete are no-ops.
        e.dirty.library = false;
        e.handle_command(Command::RenameGroup {
            id: 77,
            name: "X".into(),
        });
        e.handle_command(Command::DeleteGroup(77));
        assert!(!e.dirty.library);
    }

    // ------------------------------------------------------------------ settings & OBS commands

    #[test]
    fn set_volume_clamps_and_sends_to_audio() {
        let dir = TestDir::new("volume");
        let lib = fixture(dir.path(), 1);
        let (mut e, w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        e.handle_command(Command::SetVolume(2.5));
        assert_eq!(e.settings.volume, 1.0);
        assert!(e.dirty.settings);
        assert_eq!(audio_kinds(&w), vec!["volume"]);
        e.dirty.settings = false;
        e.handle_command(Command::SetVolume(1.0));
        assert!(!e.dirty.settings, "same volume → not dirty");
        e.handle_command(Command::SetVolume(-1.0));
        assert_eq!(e.settings.volume, 0.0);
        assert!(e.dirty.settings);
        e.handle_command(Command::SetVolume(f32::NAN));
        assert_eq!(e.settings.volume, 0.0, "non-finite value ignored");
    }

    #[test]
    fn update_settings_diffs_obs_device_and_volume() {
        let dir = TestDir::new("update-settings");
        let lib = fixture(dir.path(), 1);
        let initial = Settings {
            output_device: Some("dev-old".into()),
            output_device_name: "Old Device".into(),
            ..Settings::default()
        };
        let (mut e, w) =
            Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), initial.clone());

        // Unchanged settings (e.g. UI echoes snapshot back) → nothing sent, not dirty.
        e.handle_command(Command::UpdateSettings(Box::new(initial.clone())));
        assert!(w.audio_cmds().is_empty());
        assert!(w.obs_cmds().is_empty());
        assert!(!e.dirty.settings);

        // Volume only.
        let mut s = initial.clone();
        s.volume = 0.25;
        e.handle_command(Command::UpdateSettings(Box::new(s.clone())));
        assert_eq!(e.settings.volume, 0.25);
        assert!(e.dirty.settings);
        assert_eq!(audio_kinds(&w), vec!["volume"]);
        assert!(w.obs_cmds().is_empty());

        // OBS fields → Connect with new config.
        e.dirty.settings = false;
        let mut s = s.clone();
        s.obs_host = " 10.0.0.5 ".into();
        s.obs_port = 4466;
        s.obs_password = "pw".into();
        s.obs_source_name = "Music".into();
        e.handle_command(Command::UpdateSettings(Box::new(s.clone())));
        assert_eq!(e.settings.obs_host, "10.0.0.5", "normalized (trimmed)");
        assert!(e.dirty.settings);
        let obs_cmds = w.obs_cmds();
        assert_eq!(obs_cmds.len(), 1);
        match &obs_cmds[0] {
            ObsCommand::Connect(cfg) => {
                assert_eq!(cfg.host, "10.0.0.5");
                assert_eq!(cfg.port, 4466);
                assert_eq!(cfg.password, "pw");
                assert_eq!(cfg.source_name, "Music");
            }
            other => panic!("expected Connect, got {other:?}"),
        }

        // Output device → SetDevice (and the friendly name is refreshed when the
        // device list can resolve it; here the list is unavailable so we keep what
        // the UI sent for the new device).
        let mut s = s.clone();
        s.output_device = Some("dev-new".into());
        s.output_device_name = "New Device".into();
        e.handle_command(Command::UpdateSettings(Box::new(s.clone())));
        assert_eq!(e.settings.output_device.as_deref(), Some("dev-new"));
        assert_eq!(e.settings.output_device_name, "New Device");
        match audio_kinds(&w).as_slice() {
            ["device"] => {}
            other => panic!("expected one device command, got {other:?}"),
        }
        assert!(
            w.obs_cmds().is_empty(),
            "no OBS reconnect when OBS fields unchanged"
        );

        // Changing a non-device field keeps the engine-derived device name even if
        // the UI sent a stale one.
        let mut s = s.clone();
        s.output_device_name = "stale".into();
        s.default_on_enter = OnEnter::Restart;
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(e.settings.output_device_name, "New Device");
        assert_eq!(e.settings.default_on_enter, OnEnter::Restart);
    }

    #[test]
    fn changing_output_device_while_playing_resumes_on_new_endpoint() {
        let dir = TestDir::new("device-switch-playing");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let initial = Settings {
            output_device: Some("old".into()),
            output_device_name: "Old".into(),
            ..Settings::default()
        };
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, initial);
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);
        let gen_before = e.current.as_ref().unwrap().generation;

        // 12 s of audio played.
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 12);
        e.on_tick();
        assert_eq!(e.playback.position_ms, 12_000);

        // Change output device while playing: SetDevice (the mixer drops the voice
        // silently, no TrackEnded), then the same track restarts at the same offset.
        let mut s = e.settings.clone();
        s.output_device = Some("new".into());
        s.output_device_name = "New".into();
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(audio_kinds(&w), vec!["device", "resume", "play"]);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.playback.playlist_id, Some(1));
        assert_eq!(e.playback.position_ms, 12_000);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 12_000);
        assert!(
            e.current.as_ref().unwrap().generation > gen_before,
            "fresh source"
        );
        assert_eq!(
            e.runtimes.get(&1).unwrap().saved,
            Some(ResumePoint {
                track_id: 101,
                position_ms: 12_000
            }),
            "a failed reopen can still resume from here"
        );
        assert_eq!(e.stale_ends, 0, "SetDevice emits no TrackEnded");

        // The next TrackEnded is the restarted voice's own end → advances normally.
        set_frames(&mut e, 0); // mixer resets frames_played on Play
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.track_id, Some(102));
        let _ = audio_kinds(&w);

        // Pause, play 3 s, then switch device again: stays paused, gate set BEFORE
        // Play, position preserved.
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 3);
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        assert_eq!(e.playback.position_ms, 3_000);
        let _ = audio_kinds(&w);
        let mut s = e.settings.clone();
        s.output_device = None; // back to the system default device
        s.output_device_name = String::new();
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(audio_kinds(&w), vec!["device", "pause", "play"]);
        assert_eq!(
            e.playback.state,
            PlayState::Paused,
            "pause preserved across device change"
        );
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(e.playback.position_ms, 3_000);
        assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 3_000);
        assert!(
            e.playlist(1).unwrap().paused,
            "playlist pause flag untouched"
        );
        assert_eq!(e.settings.output_device, None);

        // Changing the device while nothing is loaded just sends SetDevice.
        e.handle_command(Command::Stop);
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // Stop fade end: ignored
        let mut s = e.settings.clone();
        s.output_device = Some("third".into());
        s.output_device_name = "Third".into();
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(audio_kinds(&w), vec!["device"]);
        assert_eq!(e.playback.state, PlayState::Stopped);
    }

    #[test]
    fn obs_request_commands_forward_to_worker() {
        let dir = TestDir::new("obs-cmds");
        let lib = fixture(dir.path(), 1);
        let (mut e, w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        e.handle_command(Command::RefreshObsScenes);
        e.handle_command(Command::SetupObsSource);
        e.handle_command(Command::ReconnectObs);
        let cmds = w.obs_cmds();
        assert_eq!(cmds.len(), 3);
        assert!(matches!(cmds[0], ObsCommand::RefreshScenes));
        assert!(matches!(cmds[1], ObsCommand::SetupSource));
        match &cmds[2] {
            ObsCommand::Connect(cfg) => {
                assert_eq!(cfg.host, "127.0.0.1");
                assert_eq!(cfg.port, 4455);
            }
            other => panic!("expected Connect, got {other:?}"),
        }
    }

    // ------------------------------------------------------------------ OBS events

    #[test]
    fn obs_disconnect_keeps_playing_and_reconnect_resyncs() {
        let dir = TestDir::new("obs-events");
        let lib = fixture(dir.path(), 2);
        let pls = vec![
            playlist(
                1,
                "One",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
            playlist(
                2,
                "Two",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());

        // Scenes before Connected is ignored for playback (worker always connects first).
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec!["Scene 1".into(), "Scene 2".into()],
            current: Some("Scene 1".into()),
        }));
        assert!(!e.obs.connected);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.obs.current_scene.as_deref(), Some("Scene 1"));
        assert!(audio_kinds(&w).is_empty());

        e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
            version: "33.0.3".into(),
        }));
        assert!(e.obs.connected);
        assert_eq!(e.obs.version, "33.0.3");
        assert!(e.obs.error.is_none());
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec!["Scene 1".into(), "Scene 2".into()],
            current: Some("Scene 1".into()),
        }));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // Disconnect: keep playing, keep live_scene, record the error.
        e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
            reason: "connection reset".into(),
        }));
        assert!(!e.obs.connected);
        assert_eq!(e.obs.error.as_deref(), Some("connection reset"));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
        assert!(audio_kinds(&w).is_empty());

        // Reconnect on the same scene: nothing restarts.
        e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
            version: "33.0.3".into(),
        }));
        assert!(e.obs.error.is_none());
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec!["Scene 1".into(), "Scene 2".into()],
            current: Some("Scene 1".into()),
        }));
        assert!(
            audio_kinds(&w).is_empty(),
            "same scene after reconnect: no restart"
        );
        assert_eq!(e.playback.track_id, Some(101));

        // Reconnect reporting a different scene: switch.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(e.obs.current_scene.as_deref(), Some("Scene 2"));
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

        // SetupResult and Log.
        e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
            ok: true,
            message: "source ready".into(),
        }));
        assert_eq!(e.obs.setup_message.as_deref(), Some("source ready"));
        assert!(logs_contain(&e, "OBS setup: source ready"));
        e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
            ok: false,
            message: "no scenes".into(),
        }));
        assert_eq!(e.obs.setup_message.as_deref(), Some("no scenes"));
        assert!(logs_contain(&e, "OBS setup failed: no scenes"));
        e.handle_internal(InternalEvent::Obs(ObsEvent::Log {
            message: "worker says hi".into(),
        }));
        assert!(logs_contain(&e, "worker says hi"));
    }

    #[test]
    fn repeated_disconnect_retries_do_not_spam_logs() {
        // While OBS is closed the worker retries with backoff and emits one
        // Disconnected per failed attempt with the same reason. Only the first one
        // (and any change of reason) should be logged / surfaced.
        let dir = TestDir::new("obs-retry-spam");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        let disconnect_logs = |e: &Engine| {
            e.logs
                .iter()
                .filter(|l| l.text.starts_with("OBS disconnected"))
                .count()
        };

        // First retry while never connected: logged once, error surfaced.
        for _ in 0..10 {
            e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
                reason: "connection refused".into(),
            }));
        }
        assert!(!e.obs.connected);
        assert_eq!(e.obs.error.as_deref(), Some("connection refused"));
        assert_eq!(
            disconnect_logs(&e),
            1,
            "same failed attempt reported repeatedly"
        );

        // A different reason (e.g. auth failure after the port opens) is surfaced.
        e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
            reason: "authentication failed".into(),
        }));
        assert_eq!(e.obs.error.as_deref(), Some("authentication failed"));
        assert_eq!(disconnect_logs(&e), 2);
        e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
            reason: "authentication failed".into(),
        }));
        assert_eq!(disconnect_logs(&e), 2);

        // Connected → error cleared; a later disconnect is a real transition and logs.
        e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
            version: "5.5.0".into(),
        }));
        assert!(e.obs.error.is_none());
        e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
            reason: "connection refused".into(),
        }));
        assert!(!e.obs.connected);
        assert_eq!(e.obs.error.as_deref(), Some("connection refused"));
        assert_eq!(disconnect_logs(&e), 3);

        // Config-driven reconnect while connected looks like Disconnected → Connected
        // and never stops playback or clears the live scene.
        let dir2 = TestDir::new("obs-reconnect");
        let lib2 = fixture(dir2.path(), 1);
        let pls = vec![playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e2, w2) =
            Engine::for_test(dir2.path().to_path_buf(), lib2, pls, Settings::default());
        obs_scene(&mut e2, "Scene 1");
        let _ = audio_kinds(&w2);
        e2.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
            reason: "Reconnecting to OBS with new settings".into(),
        }));
        assert_eq!(e2.playback.state, PlayState::Playing);
        assert_eq!(e2.live_scene.as_deref(), Some("Scene 1"));
        assert!(
            audio_kinds(&w2).is_empty(),
            "config reconnect must not disturb playback"
        );
        e2.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
            version: "5.5.0".into(),
        }));
        e2.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec!["Scene 1".into()],
            current: Some("Scene 1".into()),
        }));
        assert!(
            audio_kinds(&w2).is_empty(),
            "same scene after reconnect: no restart"
        );
        assert_eq!(e2.playback.state, PlayState::Playing);
    }

    #[test]
    fn scenes_event_with_no_current_scene_keeps_playing() {
        let dir = TestDir::new("obs-none");
        let lib = fixture(dir.path(), 1);
        let pls = vec![playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "Scene 1");
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
            scenes: vec![],
            current: None,
        }));
        assert_eq!(e.obs.current_scene, None);
        assert!(e.obs.scenes.is_empty());
        assert_eq!(
            e.playback.state,
            PlayState::Playing,
            "unknown scene doesn't stop music"
        );
        assert!(audio_kinds(&w).is_empty());
    }

    // ------------------------------------------------------------------ YouTube resolution

    #[test]
    fn youtube_video_resolution_adds_track_and_removes_job() {
        let dir = TestDir::new("yt-video");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        // Simulate a pending job created by AddYoutubeUrl.
        e.pending_jobs
            .insert(7, "https://www.youtube.com/watch?v=v1".into());
        e.jobs.push(JobView {
            id: 7,
            label: "Resolving YouTube: v1".into(),
        });
        e.dirty.library = false;

        e.handle_internal(InternalEvent::YoutubeResolved {
            url: "https://www.youtube.com/watch?v=v1".into(),
            result: Ok(YoutubeInfo::Video {
                title: "My Video".into(),
                channel: Some("Chan".into()),
                duration_ms: Some(180_000),
                url: "https://www.youtube.com/watch?v=v1".into(),
            }),
        });
        assert!(e.jobs.is_empty(), "job removed");
        assert!(e.pending_jobs.is_empty());
        assert!(e.dirty.library);
        let t = e
            .library
            .tracks
            .iter()
            .find(|t| t.youtube_url() == Some("https://www.youtube.com/watch?v=v1"))
            .unwrap();
        assert_eq!(t.title, "My Video");
        assert_eq!(t.channel.as_deref(), Some("Chan"));
        assert_eq!(t.duration_ms, Some(180_000));
        assert!(logs_contain(&e, "Added YouTube track \"My Video\""));

        // Resolving the same URL again (still present) → no duplicate, logged.
        e.dirty.library = false;
        e.handle_internal(InternalEvent::YoutubeResolved {
            url: "https://www.youtube.com/watch?v=v1".into(),
            result: Ok(YoutubeInfo::Video {
                title: "My Video".into(),
                channel: None,
                duration_ms: None,
                url: "https://www.youtube.com/watch?v=v1".into(),
            }),
        });
        assert!(!e.dirty.library);
        assert!(logs_contain(&e, "Already in library"));
    }

    #[test]
    fn youtube_playlist_resolution_caps_and_skips_duplicates() {
        let dir = TestDir::new("yt-playlist");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        e.pending_jobs
            .insert(1, "https://www.youtube.com/playlist?list=PL1".into());
        e.jobs.push(JobView {
            id: 1,
            label: "Resolving YouTube: playlist".into(),
        });
        e.dirty.library = false;

        let mut entries: Vec<source::YoutubeEntry> = (0..320)
            .map(|i| source::YoutubeEntry {
                url: format!("https://youtu.be/v{i}"),
                title: format!("Song {i}"),
                channel: None,
                duration_ms: Some(1000),
            })
            .collect();
        // Duplicate inside the considered range.
        entries[5].url = entries[4].url.clone();
        e.handle_internal(InternalEvent::YoutubeResolved {
            url: "https://www.youtube.com/playlist?list=PL1".into(),
            result: Ok(YoutubeInfo::Playlist {
                title: "My Mix".into(),
                entries,
            }),
        });
        assert!(e.jobs.is_empty());
        let added = e
            .library
            .tracks
            .iter()
            .filter(|t| t.is_youtube() && t.id != 200)
            .count();
        assert_eq!(added, 299, "300 entries considered, one duplicate skipped");
        assert!(e.dirty.library);
        assert!(logs_contain(
            &e,
            "Added 299 tracks from YouTube playlist \"My Mix\""
        ));
        assert!(logs_contain(&e, "320 entries, capped at 300"));
    }

    #[test]
    fn youtube_resolution_failure_only_logs_and_clears_job() {
        let dir = TestDir::new("yt-fail");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        e.pending_jobs.insert(3, "https://youtu.be/bad".into());
        e.jobs.push(JobView {
            id: 3,
            label: "Resolving YouTube: bad".into(),
        });
        e.dirty.library = false;
        e.handle_internal(InternalEvent::YoutubeResolved {
            url: "https://youtu.be/bad".into(),
            result: Err("yt-dlp not found".into()),
        });
        assert!(e.jobs.is_empty());
        assert!(e.pending_jobs.is_empty());
        assert!(!e.dirty.library);
        assert_eq!(
            e.playback.last_error, None,
            "resolver errors don't pollute playback.last_error"
        );
        assert!(logs_contain(
            &e,
            "YouTube resolve failed for https://youtu.be/bad: yt-dlp not found"
        ));
    }

    #[test]
    fn youtube_tracks_are_always_considered_playable() {
        let dir = TestDir::new("yt-playable");
        let lib = fixture(dir.path(), 1);
        // Playlist of only the YouTube track (id 200).
        let pls = vec![playlist(
            1,
            "YT",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[200],
        )];
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(200));
        assert_eq!(e.current.as_ref().unwrap().track_id, 200);
    }

    // ------------------------------------------------------------------ persistence / tick / snapshot

    #[test]
    fn tick_flushes_dirty_state_after_debounce() {
        let dir = TestDir::new("tick-save");
        let sub = dir.path().join("config");
        let lib = fixture(dir.path(), 1);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, _w) = Engine::for_test(sub.clone(), lib, pls, Settings::default());

        // Not dirty → tick writes nothing.
        e.on_tick();
        assert!(!sub.join("library.json").exists());

        e.handle_command(Command::ImportLocalFiles(vec![touch(
            dir.path(),
            "extra.flac",
        )]));
        assert!(e.dirty.library);
        // Too early: debounce not elapsed.
        e.last_save = Instant::now();
        e.on_tick();
        assert!(!sub.exists(), "no write before the debounce window");
        assert!(e.dirty.library);

        // Backdate the last save and tick → flushed.
        e.last_save = Instant::now() - Duration::from_secs(2);
        e.on_tick();
        assert!(!e.dirty.any());
        assert!(sub.join("library.json").is_file());
        let loaded = storage::load_library(&sub);
        assert_eq!(loaded.tracks.len(), 3, "2 fixture tracks + imported extra");
        assert!(loaded.tracks.iter().any(|t| t.title == "extra"));
        assert!(!sub.join("library.json.tmp").exists());
    }

    #[test]
    fn tick_updates_position_and_publishes_only_while_playing() {
        let dir = TestDir::new("tick-publish");
        let lib = fixture(dir.path(), 1);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        e.publish();
        let snap1 = e.snap_slot.lock().unwrap().clone();

        // Stopped: tick neither updates position nor publishes.
        e.on_tick();
        assert!(Arc::ptr_eq(&snap1, &e.snap_slot.lock().unwrap().clone()));

        obs_scene(&mut e, "S");
        set_frames(&mut e, audio::SAMPLE_RATE as u64 * 7);
        e.on_tick();
        assert_eq!(e.playback.position_ms, 7_000);
        let snap2 = e.snap_slot.lock().unwrap().clone();
        assert!(!Arc::ptr_eq(&snap1, &snap2), "published while playing");
        assert_eq!(snap2.playback.position_ms, 7_000);
        assert_eq!(snap2.playback.state, PlayState::Playing);
        assert_eq!(snap2.playback.title, "Track 101");

        // Pause: position frozen, no re-publish on tick.
        e.handle_command(Command::TogglePause);
        e.publish();
        let snap3 = e.snap_slot.lock().unwrap().clone();
        e.on_tick();
        assert_eq!(e.playback.position_ms, 7_000, "paused position stays fixed");
        assert!(Arc::ptr_eq(&snap3, &e.snap_slot.lock().unwrap().clone()));
        // First snapshot after inline commands: publish() must be called explicitly in tests.
        assert_eq!(snap3.playback.state, PlayState::Paused);
    }

    #[test]
    fn snapshot_reflects_full_state() {
        let dir = TestDir::new("snapshot");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        e.publish();
        let snap = e.snap_slot.lock().unwrap().clone();
        assert_eq!(snap.library.tracks.len(), 3);
        assert_eq!(
            snap.playlists.len(),
            2,
            "S plus the auto-created playlist for the other reported scene"
        );
        assert!(snap
            .playlists
            .iter()
            .any(|p| p.scene.as_deref() == Some("Other")));
        assert_eq!(snap.playback.track_id, Some(101));
        assert_eq!(snap.obs.scenes, vec!["S".to_string(), "Other".to_string()]);
        assert!(snap.covers.is_empty());
        assert_eq!(snap.ytdlp_install, None);
        assert!(snap.custom_themes.is_empty());
        assert_eq!(snap.theme_notice, None);
        assert!(!snap.logs.is_empty());
        assert!(snap.logs.len() <= MAX_LOGS);
    }

    #[test]
    fn log_ring_is_capped_at_200() {
        let dir = TestDir::new("log-cap");
        let lib = fixture(dir.path(), 0);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        for i in 0..500 {
            e.log("info", format!("line {i}"));
        }
        assert_eq!(e.logs.len(), MAX_LOGS);
        assert_eq!(e.logs.first().unwrap().text, "line 300");
        assert_eq!(e.logs.last().unwrap().text, "line 499");
    }

    #[test]
    fn drop_flushes_dirty_state() {
        let dir = TestDir::new("drop-save");
        let sub = dir.path().join("config");
        {
            let lib = fixture(dir.path(), 1);
            let (mut e, _w) = Engine::for_test(sub.clone(), lib, Vec::new(), Settings::default());
            e.handle_command(Command::SetVolume(0.5));
            assert!(e.dirty.settings);
            // Engine dropped here without shutdown(): Drop must persist.
        }
        assert!(sub.join("settings.json").is_file());
        let s = storage::load_settings(&sub);
        assert_eq!(s.volume, 0.5);
    }

    #[test]
    fn spawn_core_in_end_to_end_import_playlist_and_persist() {
        // Drives the real `spawn_core_in`: bootstrap (storage load, audio/OBS worker
        // spawn, device selection), the select! loop, snapshot publishing, debounced
        // saves and shutdown. Settings point the OBS worker at a closed local port so
        // no real OBS instance (even one running on this machine) is ever contacted
        // and no auto-created scene playlists appear.
        let dir = TestDir::new("e2e");
        let cfg = dir.path().join("config");
        let audio_file = touch(dir.path(), "Hello E2E.flac");
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let settings = Settings {
            obs_port: closed_port,
            ..Settings::default()
        };
        storage::save_settings(&cfg, &settings).expect("write test settings");
        let handle = crate::core::spawn_core_in(cfg.clone());

        let wait_for = |pred: &dyn Fn(&Snapshot) -> bool| -> Option<Arc<Snapshot>> {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(15) {
                let s = handle.snapshot();
                if pred(&s) {
                    return Some(s);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            None
        };

        // The engine publishes a real snapshot once bootstrap has finished.
        let first = wait_for(&|s| s.logs.iter().any(|l| l.text.starts_with("Loaded ")))
            .expect("engine should publish its first snapshot");
        assert!(first.playlists.is_empty());
        assert!(first.library.tracks.is_empty());
        assert!(cfg.is_dir(), "bootstrap creates the config dir");

        // Import local files: one supported file passed twice + one missing path.
        handle.send(Command::ImportLocalFiles(vec![
            audio_file.clone(),
            audio_file.clone(),
            dir.path().join("missing.mp3"),
        ]));
        let snap = wait_for(&|s| s.library.tracks.iter().any(|t| t.title == "Hello E2E"))
            .expect("imported track appears in a published snapshot");
        assert_eq!(
            snap.library.tracks.len(),
            1,
            "duplicate path is not added twice"
        );
        let track_id = snap.library.tracks[0].id;

        // Create a playlist bound to a scene no real OBS instance uses, add the track.
        // Playlist names follow their scene, so the requested custom name is ignored.
        handle.send(Command::CreatePlaylist {
            name: "E2E List".into(),
            scene: Some("Scene E2E".into()),
        });
        let snap = wait_for(&|s| s.playlists.iter().any(|p| p.name == "Scene E2E"))
            .expect("playlist appears in a published snapshot");
        let pid = snap
            .playlists
            .iter()
            .find(|p| p.name == "Scene E2E")
            .unwrap()
            .id;

        handle.send(Command::AddToPlaylist {
            playlist_id: pid,
            track_ids: vec![track_id, track_id, 424242],
        });
        let snap = wait_for(&|s| {
            s.playlists
                .iter()
                .any(|p| p.id == pid && p.items == vec![track_id])
        })
        .expect("playlist item appears in a published snapshot");
        let pl = snap.playlists.iter().find(|p| p.id == pid).unwrap();
        assert_eq!(
            pl.items,
            vec![track_id],
            "duplicates and unknown ids ignored"
        );
        assert_eq!(pl.scene.as_deref(), Some("Scene E2E"));
        assert_eq!(
            snap.playback.state,
            PlayState::Stopped,
            "no matching OBS scene → nothing plays"
        );

        // Debounced saves: library.json and playlists.json show up within ~1.5 s.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            if cfg.join("library.json").is_file() && cfg.join("playlists.json").is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(cfg.join("library.json").is_file(), "library.json persisted");
        assert!(
            cfg.join("playlists.json").is_file(),
            "playlists.json persisted"
        );

        // Dropping the handle disconnects the command channel → the engine exits its
        // loop and shuts down its workers (flush included).
        drop(handle);

        let lib = storage::load_library(&cfg);
        assert_eq!(lib.tracks.len(), 1);
        assert_eq!(lib.tracks[0].title, "Hello E2E");
        assert_eq!(
            lib.tracks[0].source,
            TrackSource::Local { path: audio_file }
        );
        let pls = storage::load_playlists(&cfg);
        assert_eq!(pls.len(), 1);
        assert_eq!(pls[0].name, "Scene E2E");
        assert_eq!(pls[0].scene.as_deref(), Some("Scene E2E"));
        assert_eq!(pls[0].items, vec![track_id]);
        assert!(!cfg.join("library.json.tmp").exists());
    }

    #[test]
    fn next_and_prev_without_live_scene_are_harmless() {
        let dir = TestDir::new("no-scene");
        let lib = fixture(dir.path(), 1);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        e.handle_command(Command::Next);
        e.handle_command(Command::Prev);
        e.handle_command(Command::TogglePause);
        e.handle_command(Command::Stop);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert!(audio_kinds(&w).is_empty());
        assert!(logs_contain(&e, "Next: no live scene playlist"));
    }

    // ------------------------------------------------------------------ scene transitions

    #[test]
    fn scene_switch_with_cut_or_zero_ms_uses_immediate_play_and_stop() {
        for (tag, settings) in [
            (
                "cut",
                Settings {
                    scene_transition: SceneTransition::Cut,
                    ..Settings::default()
                },
            ),
            (
                "zero",
                Settings {
                    scene_transition: SceneTransition::Crossfade,
                    scene_transition_ms: 0,
                    ..Settings::default()
                },
            ),
        ] {
            let dir = TestDir::new(tag);
            let lib = fixture(dir.path(), 2);
            let pls = vec![
                playlist(
                    1,
                    "One",
                    Some("Scene 1"),
                    PlaybackMode::Ordered,
                    OnEnter::Fresh,
                    &[101],
                ),
                playlist(
                    2,
                    "Two",
                    Some("Scene 2"),
                    PlaybackMode::Ordered,
                    OnEnter::Fresh,
                    &[102],
                ),
                playlist(
                    3,
                    "Empty",
                    Some("Scene 3"),
                    PlaybackMode::Ordered,
                    OnEnter::Fresh,
                    &[],
                ),
            ];
            let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
            obs_scene(&mut e, "Scene 1");
            assert_eq!(e.playback.track_id, Some(101));
            assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag}");

            // Scene switch to a playing scene: immediate Play, no Transition.
            e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
                scene: "Scene 2".into(),
            }));
            assert_eq!(e.playback.track_id, Some(102));
            assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag}");

            // Scene switch to an empty scene: Stop, not FadeOut.
            e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
                scene: "Scene 3".into(),
            }));
            assert_eq!(e.playback.state, PlayState::Stopped);
            assert_eq!(audio_kinds(&w), vec!["stop"], "{tag}");

            // From silence into a playing scene: plain Play.
            e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
                scene: "Scene 1".into(),
            }));
            assert_eq!(e.playback.track_id, Some(101));
            assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag}");
        }
    }

    #[test]
    fn scene_switch_crossfade_uses_transition_and_fade_out() {
        let dir = TestDir::new("transition-cross");
        let lib = fixture(dir.path(), 2);
        let mut pls = vec![
            playlist(
                1,
                "One",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
            playlist(
                2,
                "Two",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102],
            ),
            playlist(
                3,
                "Empty",
                Some("Scene 3"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[],
            ),
            playlist(
                4,
                "Paused",
                Some("Scene 4"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
        ];
        pls[3].paused = true;
        let settings = Settings::default();
        assert_eq!(settings.scene_transition, SceneTransition::Crossfade);
        assert_eq!(settings.scene_transition_ms, 500);
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);

        // Initial scene activation also crossfades in.
        obs_scene(&mut e, "Scene 1");
        assert_eq!(e.playback.track_id, Some(101));
        let cmds = w.audio_cmds();
        assert_eq!(cmds.len(), 2);
        assert!(matches!(cmds[0], AudioCommand::SetPaused(false)));
        match &cmds[1] {
            AudioCommand::Transition {
                fade_out_ms,
                fade_in_ms,
                ..
            } => {
                assert_eq!((*fade_out_ms, *fade_in_ms), (500, 500));
            }
            other => panic!("expected Transition, got {other:?}"),
        }

        // Next inside the same scene uses the track fade (not the scene switch), with
        // the same shared duration.
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
        // Natural track end also uses the track fade.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

        // Switch to another playing scene: Transition replaces the old voice.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(e.playback.track_id, Some(102));
        let cmds = w.audio_cmds();
        assert_eq!(cmds.len(), 2);
        assert!(matches!(cmds[0], AudioCommand::SetPaused(false)));
        match &cmds[1] {
            AudioCommand::Transition {
                fade_out_ms,
                fade_in_ms,
                ..
            } => assert_eq!((*fade_out_ms, *fade_in_ms), (500, 500)),
            other => panic!("expected Transition, got {other:?}"),
        }

        // Switch to an empty scene: FadeOut of the active voice (no Stop).
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 3".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);
        let cmds = w.audio_cmds();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            cmds[0],
            AudioCommand::FadeOut { duration_ms: 500 }
        ));
        // Its TrackEnded arrives while no voice is loaded → ignored.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);

        // From silence straight into a playing scene: Transition (fade-in only).
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert_eq!(e.playback.track_id, Some(101));
        let cmds = w.audio_cmds();
        assert_eq!(cmds.len(), 2);
        assert!(matches!(
            cmds[1],
            AudioCommand::Transition {
                fade_out_ms: 500,
                fade_in_ms: 500,
                ..
            }
        ));

        // Into a paused playlist from a playing scene: FadeOut, never Transition.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 4".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, Some(4));
        let cmds = w.audio_cmds();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            cmds[0],
            AudioCommand::FadeOut { duration_ms: 500 }
        ));

        // Between silent scenes (empty → paused) there is no voice to fade.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 3".into(),
        }));
        assert!(w.audio_cmds().is_empty());
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 4".into(),
        }));
        assert!(w.audio_cmds().is_empty());
    }

    #[test]
    fn scene_transition_setting_changes_apply_to_next_scene_switch() {
        let dir = TestDir::new("transition-settings");
        let lib = fixture(dir.path(), 2);
        let pls = vec![
            playlist(
                1,
                "One",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
            playlist(
                2,
                "Two",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "Scene 1");
        let _ = audio_kinds(&w);

        // Change the crossfade duration via UpdateSettings.
        let mut s = e.settings.clone();
        s.scene_transition_ms = 250;
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert!(w.audio_cmds().is_empty(), "settings-only change");
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        let cmds = w.audio_cmds();
        assert!(matches!(
            cmds.last(),
            Some(AudioCommand::Transition {
                fade_out_ms: 250,
                fade_in_ms: 250,
                ..
            })
        ));

        // Switch to Cut: immediate Play on the next scene switch.
        let mut s = e.settings.clone();
        s.scene_transition = SceneTransition::Cut;
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
    }

    // ------------------------------------------------------------------ yt-dlp install / covers

    #[test]
    fn ytdlp_installed_updates_state_settings_and_snapshot() {
        let dir = TestDir::new("ytdlp-install");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        // Simulate the Running state + job created by Command::InstallYtdlp.
        e.ytdlp_install = Some(YtdlpInstallView {
            state: YtdlpInstallState::Downloading,
            message: "Downloading yt-dlp…".into(),
        });
        e.jobs.push(JobView {
            id: 7,
            label: "Downloading yt-dlp…".into(),
        });
        e.ytdlp_job = Some(7);
        e.dirty.settings = false;

        let installed = dir.path().join("tools").join("yt-dlp.exe");
        e.handle_internal(InternalEvent::YtdlpInstalled {
            result: Ok(installed.clone()),
        });
        assert!(e.jobs.is_empty(), "install job removed");
        assert_eq!(e.settings.ytdlp_path, installed.display().to_string());
        assert!(e.dirty.settings, "new yt-dlp path persists");
        let view = e.ytdlp_install.clone().expect("install view");
        assert_eq!(view.state, YtdlpInstallState::Done);
        assert!(view.message.contains("yt-dlp installed at"));
        assert!(view.message.contains("yt-dlp.exe"));
        assert!(logs_contain(&e, "yt-dlp installed at"));
        let snap = e.snapshot();
        assert_eq!(snap.ytdlp_install, Some(view));

        // Same path reported again does not dirty settings.
        e.dirty.settings = false;
        e.handle_internal(InternalEvent::YtdlpInstalled {
            result: Ok(installed.clone()),
        });
        assert!(!e.dirty.settings);
        assert_eq!(
            e.ytdlp_install.as_ref().unwrap().state,
            YtdlpInstallState::Done
        );

        // Failure: Failed state with the message, job removed, settings unchanged.
        e.jobs.push(JobView {
            id: 8,
            label: "Downloading yt-dlp…".into(),
        });
        e.ytdlp_job = Some(8);
        e.handle_internal(InternalEvent::YtdlpInstalled {
            result: Err("network down".into()),
        });
        assert!(e.jobs.is_empty());
        let view = e.ytdlp_install.clone().unwrap();
        assert_eq!(view.state, YtdlpInstallState::Failed);
        assert_eq!(view.message, "network down");
        assert_eq!(
            e.settings.ytdlp_path,
            installed.display().to_string(),
            "a failed install leaves settings unchanged"
        );
        assert!(!e.dirty.settings);
        assert!(logs_contain(&e, "yt-dlp install failed: network down"));
    }

    #[test]
    fn install_ytdlp_is_ignored_while_already_downloading() {
        let dir = TestDir::new("ytdlp-busy");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        let busy = YtdlpInstallView {
            state: YtdlpInstallState::Downloading,
            message: "Downloading yt-dlp…".into(),
        };
        e.ytdlp_install = Some(busy.clone());
        e.handle_command(Command::InstallYtdlp);
        assert!(e.jobs.is_empty(), "no second job");
        assert!(e.ytdlp_job.is_none());
        assert_eq!(e.ytdlp_install, Some(busy));
    }

    fn rgba_cover(r: u8) -> Arc<CoverImage> {
        Arc::new(CoverImage {
            width: 1,
            height: 1,
            rgba: Arc::from(vec![r, 0, 0, 255].into_boxed_slice()),
        })
    }

    #[test]
    fn cover_loaded_is_cached_published_and_missing_blocks_retry() {
        let dir = TestDir::new("covers");
        let lib = fixture(dir.path(), 2);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );

        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: 101,
            cover: Some(rgba_cover(10)),
        });
        assert!(e.covers.contains_key(&101));
        assert!(e.cover_inflight.is_empty());
        e.publish();
        let snap = e.snap_slot.lock().unwrap().clone();
        let c = snap.covers.get(&101).expect("cover in published snapshot");
        assert_eq!(c.width, 1);
        assert_eq!(c.rgba.as_ref(), &[10, 0, 0, 255]);

        // Requesting a cached track or an unknown track spawns no loader.
        e.handle_command(Command::RequestCover(101));
        e.handle_command(Command::RequestCover(999));
        assert!(e.cover_inflight.is_empty());

        // A load in flight is not requested twice.
        e.cover_inflight.insert(102);
        e.handle_command(Command::RequestCover(102));
        assert_eq!(e.cover_inflight.len(), 1, "duplicate request ignored");
        e.cover_inflight.remove(&102);

        // A missing cover is remembered; later requests never retry it.
        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: 102,
            cover: None,
        });
        assert!(e.cover_missing.contains(&102));
        assert!(!e.covers.contains_key(&102));
        e.handle_command(Command::RequestCover(102));
        assert!(
            e.cover_inflight.is_empty(),
            "missing covers are never retried"
        );
        assert!(!e.covers.contains_key(&102));

        // A cover arriving for a track no longer in the library is dropped.
        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: 999,
            cover: Some(rgba_cover(1)),
        });
        assert!(!e.covers.contains_key(&999));
        assert!(e.cover_missing.is_empty() || !e.cover_missing.contains(&999));
    }

    #[test]
    fn cover_cache_is_capped_and_ejects_oldest() {
        let dir = TestDir::new("covers-cap");
        let lib = fixture(dir.path(), 70); // local ids 101..=170
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        for id in 101..=170u64 {
            e.handle_internal(InternalEvent::CoverLoaded {
                track_id: id,
                cover: Some(rgba_cover((id % 251) as u8)),
            });
        }
        assert_eq!(e.covers.len(), COVER_CACHE_CAP);
        assert_eq!(e.cover_order.len(), COVER_CACHE_CAP);
        for id in 101..=106u64 {
            assert!(!e.covers.contains_key(&id), "track {id} evicted");
        }
        assert!(e.covers.contains_key(&170));
        assert_eq!(e.cover_order.front().copied(), Some(107));
        assert_eq!(e.cover_order.back().copied(), Some(170));
    }

    #[test]
    fn remove_track_clears_cover_caches() {
        let dir = TestDir::new("covers-remove");
        let lib = fixture(dir.path(), 2);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: 101,
            cover: Some(rgba_cover(5)),
        });
        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: 102,
            cover: None,
        });
        e.cover_inflight.insert(101);
        assert!(e.covers.contains_key(&101));
        assert!(e.cover_missing.contains(&102));

        e.handle_command(Command::RemoveTrack(101));
        assert!(!e.covers.contains_key(&101));
        assert!(!e.cover_order.contains(&101));
        assert!(!e.cover_inflight.contains(&101));
        e.handle_command(Command::RemoveTrack(102));
        assert!(!e.cover_missing.contains(&102));

        // A late CoverLoaded for a removed track never re-populates the cache.
        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: 101,
            cover: Some(rgba_cover(9)),
        });
        assert!(!e.covers.contains_key(&101));
    }

    #[test]
    fn remove_track_removes_cover_disk_cache_unless_shared() {
        let dir = TestDir::new("covers-remove-disk");
        let lib = fixture(dir.path(), 2); // 101, 102 local + 200 yt
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        let covers_dir = dir.path().join("covers");
        std::fs::create_dir_all(&covers_dir).unwrap();
        let t101 = e.library.track(101).unwrap().clone();
        let t102 = e.library.track(102).unwrap().clone();
        let p101 = crate::covers::cache_prefix(&t101);
        let p102 = crate::covers::cache_prefix(&t102);
        for size in [32u32, 96, 128] {
            std::fs::write(covers_dir.join(format!("{p101}-{size}.rgba")), b"cache").unwrap();
        }
        std::fs::write(covers_dir.join(format!("{p102}-96.rgba")), b"cache").unwrap();

        // Removing 101 deletes all its cached sizes, leaves 102's cache alone.
        e.handle_command(Command::RemoveTrack(101));
        assert!(!covers_dir.join(format!("{p101}-32.rgba")).exists());
        assert!(!covers_dir.join(format!("{p101}-96.rgba")).exists());
        assert!(!covers_dir.join(format!("{p101}-128.rgba")).exists());
        assert!(covers_dir.join(format!("{p102}-96.rgba")).exists());
        assert!(logs_contain(&e, "Removed 3 cached cover file(s)"));

        // In-memory cleanup still works alongside disk cleanup.
        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: 102,
            cover: Some(rgba_cover(7)),
        });
        assert!(e.covers.contains_key(&102));
        e.handle_command(Command::RemoveTrack(102));
        assert!(!e.covers.contains_key(&102));
        assert!(!covers_dir.join(format!("{p102}-96.rgba")).exists());

        // Two library tracks sharing a cache prefix (the same YouTube video in two
        // URL forms): removing one keeps the cache until the last owner is gone.
        let shared_lib = Library {
            tracks: vec![
                yt_track(1, "https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
                yt_track(2, "https://youtu.be/dQw4w9WgXcQ"),
            ],
            groups: Vec::new(),
        };
        let (mut e2, _w2) = Engine::for_test(
            dir.path().to_path_buf(),
            shared_lib,
            Vec::new(),
            Settings::default(),
        );
        let t1 = e2.library.track(1).unwrap().clone();
        let prefix = crate::covers::cache_prefix(&t1);
        let shared_file = covers_dir.join(format!("{prefix}-96.rgba"));
        std::fs::write(&shared_file, b"shared").unwrap();
        e2.handle_command(Command::RemoveTrack(1));
        assert!(
            shared_file.exists(),
            "other track still shares the cache prefix"
        );
        e2.handle_command(Command::RemoveTrack(2));
        assert!(!shared_file.exists(), "last owner removed the cache");
    }

    // ------------------------------------------------------------------ directory import

    #[test]
    fn import_local_files_scans_directories_recursively() {
        let dir = TestDir::new("import-dir");
        let lib = fixture(dir.path(), 1); // 101 + yt 200
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        let album = dir.path().join("album");
        let disc = album.join("disc1");
        std::fs::create_dir_all(&disc).unwrap();
        std::fs::write(album.join("root song.mp3"), b"").unwrap();
        std::fs::write(disc.join("nested.wav"), b"").unwrap();
        std::fs::write(disc.join("notes.txt"), b"").unwrap();

        e.handle_command(Command::ImportLocalFiles(vec![album]));
        assert_eq!(
            e.library.tracks.len(),
            4,
            "2 fixture tracks + 2 directory files"
        );
        assert!(e.dirty.library);
        let titles: Vec<String> = e.library.tracks.iter().map(|t| t.title.clone()).collect();
        assert!(titles.contains(&"root song".to_string()), "{titles:?}");
        assert!(titles.contains(&"nested".to_string()), "{titles:?}");
        assert!(logs_contain(
            &e,
            "Imported 2 track(s) (skipped 1 unsupported file(s))"
        ));

        // Importing the directory again adds nothing (all duplicates).
        e.dirty.library = false;
        e.handle_command(Command::ImportLocalFiles(vec![dir.path().join("album")]));
        assert_eq!(e.library.tracks.len(), 4);
        assert!(!e.dirty.library);
        assert!(logs_contain(
            &e,
            "Imported 0 track(s) (skipped 2 duplicate(s), 1 unsupported file(s))"
        ));
    }

    // ------------------------------------------------------------------ pause/resume fades

    #[test]
    fn pause_and_resume_use_fade_commands_when_enabled_and_cut_when_disabled() {
        for (tag, settings, pause_kind, resume_kind) in [
            ("default", Settings::default(), "fade_pause", "fade_resume"),
            (
                "toggle-off",
                Settings {
                    pause_crossfade: false,
                    ..Settings::default()
                },
                "pause",
                "resume",
            ),
            (
                "zero-ms",
                Settings {
                    pause_crossfade: true,
                    scene_transition_ms: 0,
                    ..Settings::default()
                },
                "pause",
                "resume",
            ),
        ] {
            let dir = TestDir::new(&format!("pause-fade-{tag}"));
            let lib = fixture(dir.path(), 2);
            let pls = vec![playlist(
                1,
                "P",
                Some("S"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101, 102],
            )];
            let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
            obs_scene(&mut e, "S");
            let _ = audio_kinds(&w);

            // TogglePause
            e.handle_command(Command::TogglePause);
            assert_eq!(e.playback.state, PlayState::Paused, "{tag}");
            assert!(e.playlist(1).unwrap().paused, "{tag}");
            assert_eq!(audio_kinds(&w), vec![pause_kind], "{tag} toggle pause");
            e.handle_command(Command::TogglePause);
            assert_eq!(e.playback.state, PlayState::Playing, "{tag}");
            assert!(!e.playlist(1).unwrap().paused, "{tag}");
            assert_eq!(audio_kinds(&w), vec![resume_kind], "{tag} toggle resume");

            // SetPlaylistPaused
            e.handle_command(Command::SetPlaylistPaused {
                id: 1,
                paused: true,
            });
            assert_eq!(e.playback.state, PlayState::Paused, "{tag}");
            assert_eq!(audio_kinds(&w), vec![pause_kind], "{tag} playlist pause");
            e.handle_command(Command::SetPlaylistPaused {
                id: 1,
                paused: false,
            });
            assert_eq!(e.playback.state, PlayState::Playing, "{tag}");
            assert_eq!(audio_kinds(&w), vec![resume_kind], "{tag} playlist resume");
        }

        // Default pause/resume fades use the shared transition duration (500 ms).
        let dir = TestDir::new("pause-fade-duration");
        let lib = fixture(dir.path(), 1);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let _ = audio_kinds(&w);
        e.handle_command(Command::TogglePause);
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [AudioCommand::FadePause { duration_ms: 500 }]
            ),
            "{cmds:?}"
        );
        e.handle_command(Command::TogglePause);
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [AudioCommand::FadeResume { duration_ms: 500 }]
            ),
            "{cmds:?}"
        );
    }

    #[test]
    fn paused_playlist_track_ended_during_pause_fade_does_not_advance() {
        let dir = TestDir::new("paused-track-ended");
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

        // A pending source error + TrackEnded during the pause fade: never advance,
        // never log a failure, clear the pending error and stay silent.
        let gen = e.current.as_ref().unwrap().generation;
        e.handle_internal(InternalEvent::Source {
            generation: gen,
            event: SourceEvent::Failed {
                message: "late error".into(),
            },
        });
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.track_id, None);
        assert_eq!(e.playback.playlist_id, Some(1));
        assert!(e.playlist(1).unwrap().paused, "pause flag persists");
        assert!(e.pending_source_error.is_none());
        assert_eq!(e.consecutive_failures, 0);
        assert!(!logs_contain(&e, "Playback failed"));
        assert!(audio_kinds(&w).is_empty(), "no next track started");

        // Unpausing the silent live playlist starts per on_enter.
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: false,
        });
        assert_eq!(e.playback.state, PlayState::Playing);
        assert!(e.playback.track_id.is_some());
        assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
    }

    // ------------------------------------------------------------------ track-change fades

    #[test]
    fn track_fade_applies_to_next_prev_and_natural_advance() {
        let dir = TestDir::new("track-fade");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let _ = audio_kinds(&w);

        // Next: SetPaused(false) then Transition with fade_out/fade_in = 500.
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));
        let cmds = w.audio_cmds();
        assert_eq!(cmds.len(), 2);
        assert!(matches!(cmds[0], AudioCommand::SetPaused(false)));
        assert!(matches!(
            cmds[1],
            AudioCommand::Transition {
                fade_out_ms: 500,
                fade_in_ms: 500,
                ..
            }
        ));

        // Prev: same.
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.track_id, Some(101));
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [
                    AudioCommand::SetPaused(false),
                    AudioCommand::Transition {
                        fade_out_ms: 500,
                        fade_in_ms: 500,
                        ..
                    }
                ]
            ),
            "{cmds:?}"
        );

        // Natural advance: fades the next track in.
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
        assert_eq!(e.playback.track_id, Some(102));
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [
                    AudioCommand::SetPaused(false),
                    AudioCommand::Transition {
                        fade_out_ms: 500,
                        fade_in_ms: 500,
                        ..
                    }
                ]
            ),
            "{cmds:?}"
        );

        // Seek stays immediate (no Transition).
        e.handle_command(Command::Seek { position_ms: 1000 });
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
            ),
            "{cmds:?}"
        );

        // Next from stopped uses the track fade too (fade-in of the new voice).
        e.handle_command(Command::Stop);
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded)); // stale stop end
        e.handle_command(Command::Next);
        assert_eq!(e.playback.state, PlayState::Playing);
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [
                    AudioCommand::SetPaused(false),
                    AudioCommand::Transition {
                        fade_out_ms: 500,
                        fade_in_ms: 500,
                        ..
                    }
                ]
            ),
            "{cmds:?}"
        );

        // Disabled track fade (toggle off or 0 ms): Next and natural advance use Play.
        for (tag, settings) in [
            (
                "off",
                Settings {
                    track_crossfade: false,
                    ..Settings::default()
                },
            ),
            (
                "zero",
                Settings {
                    track_crossfade: true,
                    scene_transition_ms: 0,
                    ..Settings::default()
                },
            ),
        ] {
            let dir = TestDir::new(&format!("track-fade-{tag}"));
            let lib = fixture(dir.path(), 2);
            let pls = vec![playlist(
                1,
                "P",
                Some("S"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101, 102],
            )];
            let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
            obs_scene(&mut e, "S");
            let _ = audio_kinds(&w);
            e.handle_command(Command::Next);
            assert_eq!(e.playback.track_id, Some(102));
            assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag} Next");
            e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded));
            assert_eq!(
                audio_kinds(&w),
                vec!["resume", "play"],
                "{tag} natural advance"
            );
        }
    }

    #[test]
    fn next_while_paused_replaces_held_voice_without_transition() {
        let dir = TestDir::new("next-paused-no-transition");
        let lib = fixture(dir.path(), 3);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "S");
        let _ = audio_kinds(&w);
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

        // Next from a held paused voice: immediate replacement, no Transition.
        e.handle_command(Command::Next);
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102));
        assert!(!e.playlist(1).unwrap().paused);
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
            ),
            "{cmds:?}"
        );

        // Prev while paused replaces immediately too.
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        let _ = audio_kinds(&w);
        e.handle_command(Command::Prev);
        assert_eq!(e.playback.state, PlayState::Playing);
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
            ),
            "{cmds:?}"
        );
    }

    #[test]
    fn scene_switch_from_paused_voice_does_not_wake_it() {
        let dir = TestDir::new("scene-from-paused");
        let lib = fixture(dir.path(), 2);
        let mut pls = vec![
            playlist(
                1,
                "One",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
            playlist(
                2,
                "Two",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102],
            ),
            playlist(
                3,
                "Silent",
                Some("Scene 3"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[],
            ),
            playlist(
                4,
                "Paused",
                Some("Scene 4"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
        ];
        pls[3].paused = true;
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, Settings::default());
        obs_scene(&mut e, "Scene 1");
        assert_eq!(e.playback.track_id, Some(101));
        let _ = audio_kinds(&w);

        // Pause (held voice).
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

        // Switch to a playing scene: the held paused voice is not woken by a
        // Transition; the new scene's track starts with an immediate Play.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Playing);
        assert_eq!(e.playback.track_id, Some(102));
        let cmds = w.audio_cmds();
        assert!(
            matches!(
                cmds.as_slice(),
                [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
            ),
            "{cmds:?}"
        );

        // Pause again, then switch to a paused scene: Stop, not FadeOut/Transition.
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 4".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, Some(4));
        let cmds = w.audio_cmds();
        assert!(matches!(cmds.as_slice(), [AudioCommand::Stop]), "{cmds:?}");

        // Same with an empty scene (after resuming Scene 1 and pausing it again).
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert!(e.playlist(1).unwrap().paused);
        assert_eq!(e.playback.state, PlayState::Stopped);
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: false,
        });
        assert_eq!(e.playback.state, PlayState::Playing);
        let _ = audio_kinds(&w);
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused);
        let _ = audio_kinds(&w);
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 3".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);
        let cmds = w.audio_cmds();
        assert!(matches!(cmds.as_slice(), [AudioCommand::Stop]), "{cmds:?}");
    }

    // ------------------------------------------------------------------ custom themes

    fn theme_json(name: &str, accent: &str) -> String {
        format!(
            r##"{{
                "name": "{name}",
                "light": false,
                "bg": "#101010",
                "panel": "#202020",
                "panel_deep": "#303030",
                "card": "#404040",
                "card_hover": "#505050",
                "field": "#606060",
                "border": "#707070",
                "border_soft": "#808080",
                "text": "#e0e0e0",
                "muted": "#b0b0b0",
                "faint": "#909090",
                "accent": "{accent}",
                "accent_soft": "#123456",
                "purple": "#aabbcc",
                "amber": "#ddeeff",
                "red": "#ff0000"
            }}"##
        )
    }

    #[test]
    fn theme_initial_load_loads_custom_themes_and_skips_corrupt_files() {
        let dir = TestDir::new("theme-load");
        let themes_dir = storage::themes_dir(dir.path());
        std::fs::create_dir_all(&themes_dir).unwrap();
        std::fs::write(
            themes_dir.join("ocean.json"),
            theme_json("Ocean", "#0097ff"),
        )
        .unwrap();
        std::fs::write(themes_dir.join("broken.json"), "{ not json").unwrap();

        let lib = fixture(dir.path(), 1);
        let settings = Settings {
            theme: "ocean".into(),
            ..Settings::default()
        };
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
        e.dirty.settings = false;
        let (warnings, reset) = e.load_themes_into_state();
        assert_eq!(warnings, 1, "corrupt theme file warned once");
        assert_eq!(reset, None, "selected custom theme exists");
        assert_eq!(e.settings.theme, "ocean");
        assert!(!e.dirty.settings);
        assert_eq!(e.custom_themes.len(), 1);
        assert_eq!(e.custom_themes[0].id, "ocean");
        assert_eq!(e.custom_themes[0].palette.name, "Ocean");
        assert!(logs_contain(&e, "Skipped theme file 'broken.json'"));
        let snap = e.snapshot();
        assert_eq!(snap.custom_themes, e.custom_themes);
        assert_eq!(snap.theme_notice, None);

        // Built-in selections are kept without dirtying settings.
        e.settings.theme = "mocha".into();
        let (_, reset) = e.load_themes_into_state();
        assert_eq!(reset, None);
        assert_eq!(e.settings.theme, "mocha");
        assert!(!e.dirty.settings);

        // Custom ids match case-insensitively.
        e.settings.theme = "Ocean".into();
        let (_, reset) = e.load_themes_into_state();
        assert_eq!(reset, None);
        assert_eq!(e.settings.theme, "Ocean");
    }

    #[test]
    fn theme_missing_selected_theme_falls_back_to_graphite() {
        let dir = TestDir::new("theme-missing");
        let lib = fixture(dir.path(), 1);
        let settings = Settings {
            theme: "ghost".into(),
            ..Settings::default()
        };
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
        e.dirty.settings = false;
        let (warnings, reset) = e.load_themes_into_state();
        assert_eq!(warnings, 0);
        assert_eq!(reset.as_deref(), Some("ghost"));
        assert_eq!(e.settings.theme, "graphite");
        assert!(e.dirty.settings, "fallback must persist");
        assert!(logs_contain(
            &e,
            "Theme \"ghost\" not found; using Graphite"
        ));
    }

    #[test]
    fn theme_import_reload_template_delete_commands_publish_notices() {
        let dir = TestDir::new("theme-cmds");
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(
            dir.path().to_path_buf(),
            lib,
            Vec::new(),
            Settings::default(),
        );
        let incoming = dir.path().join("incoming");
        std::fs::create_dir_all(&incoming).unwrap();

        // Invalid JSON import: error notice seq 1, themes untouched.
        let bad = incoming.join("broken.json");
        std::fs::write(&bad, "{ nope").unwrap();
        e.handle_command(Command::ImportCustomTheme { path: bad });
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 1);
        assert!(!n.ok);
        assert!(
            n.message.contains("Could not import theme"),
            "{}",
            n.message
        );
        assert!(e.custom_themes.is_empty());
        assert!(!storage::themes_dir(dir.path()).join("broken.json").exists());

        // Built-in id import: error notice seq 2.
        let builtin = incoming.join("Graphite.json");
        std::fs::write(&builtin, theme_json("Graphite", "#0097ff")).unwrap();
        e.handle_command(Command::ImportCustomTheme { path: builtin });
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 2);
        assert!(!n.ok);
        assert!(n.message.contains("built-in"), "{}", n.message);
        assert!(e.custom_themes.is_empty());

        // Valid import: copied under themes/, loaded, ok notice seq 3.
        let good = incoming.join("Ocean-Blue.json");
        std::fs::write(&good, theme_json("  Ocean Blue  ", "#0097FF")).unwrap();
        e.handle_command(Command::ImportCustomTheme { path: good });
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 3);
        assert!(n.ok);
        assert!(n.message.contains("Ocean Blue"), "{}", n.message);
        assert!(n.message.contains("ocean-blue"), "{}", n.message);
        assert!(storage::themes_dir(dir.path())
            .join("ocean-blue.json")
            .is_file());
        assert_eq!(e.custom_themes.len(), 1);
        assert_eq!(e.custom_themes[0].id, "ocean-blue");
        e.publish();
        let snap = e.snap_slot.lock().unwrap().clone();
        assert_eq!(snap.custom_themes, e.custom_themes);
        assert_eq!(snap.theme_notice.as_ref(), Some(&n));

        // Select the custom theme, then delete it: resets selection to Graphite.
        let mut s = e.settings.clone();
        s.theme = "ocean-blue".into();
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(e.settings.theme, "ocean-blue");
        e.handle_command(Command::DeleteCustomTheme {
            id: "Ocean-Blue".into(),
        });
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 4);
        assert!(n.ok);
        assert!(n.message.contains("Deleted custom theme"), "{}", n.message);
        assert!(n.message.contains("reset to Graphite"), "{}", n.message);
        assert_eq!(e.settings.theme, "graphite");
        assert!(e.dirty.settings);
        assert!(e.custom_themes.is_empty());
        assert!(!storage::themes_dir(dir.path())
            .join("ocean-blue.json")
            .exists());

        // Deleting the same (missing) theme again is an error notice.
        e.handle_command(Command::DeleteCustomTheme {
            id: "ocean-blue".into(),
        });
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 5);
        assert!(!n.ok);
        assert!(
            n.message.contains("Could not delete theme"),
            "{}",
            n.message
        );

        // Deleting a built-in id is an error notice too.
        e.handle_command(Command::DeleteCustomTheme {
            id: "graphite".into(),
        });
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 6);
        assert!(!n.ok);
        assert!(n.message.contains("built-in"), "{}", n.message);

        // Template: creates themes/custom-theme.json, loads it, notice has the path.
        e.handle_command(Command::CreateCustomThemeTemplate);
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 7);
        assert!(n.ok);
        let template_path = storage::themes_dir(dir.path()).join("custom-theme.json");
        assert!(template_path.is_file());
        assert!(
            n.message.contains(&template_path.display().to_string()),
            "{}",
            n.message
        );
        assert_eq!(e.custom_themes.len(), 1);
        assert_eq!(e.custom_themes[0].id, "custom-theme");

        // Creating the template again fails (already exists).
        e.handle_command(Command::CreateCustomThemeTemplate);
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 8);
        assert!(!n.ok);
        assert!(
            n.message.contains("Could not create theme template"),
            "{}",
            n.message
        );

        // Reload picks up a newly added file and skips a corrupt one with a warning.
        std::fs::write(
            storage::themes_dir(dir.path()).join("lagoon.json"),
            theme_json("Lagoon", "#00ffaa"),
        )
        .unwrap();
        std::fs::write(storage::themes_dir(dir.path()).join("bad.json"), "{oops").unwrap();
        e.handle_command(Command::ReloadCustomThemes);
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 9);
        assert!(n.ok);
        assert!(
            n.message.contains("Reloaded 2 custom theme(s)"),
            "{}",
            n.message
        );
        assert!(n.message.contains("1 warning"), "{}", n.message);
        let ids: Vec<&str> = e.custom_themes.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["custom-theme", "lagoon"]);
        assert!(logs_contain(&e, "Skipped theme file 'bad.json'"));
    }

    #[test]
    fn theme_reload_missing_selection_and_update_settings_validation() {
        let dir = TestDir::new("theme-reload-reset");
        let lib = fixture(dir.path(), 1);
        let themes_dir = storage::themes_dir(dir.path());
        std::fs::create_dir_all(&themes_dir).unwrap();
        std::fs::write(
            themes_dir.join("ocean.json"),
            theme_json("Ocean", "#0097ff"),
        )
        .unwrap();
        let settings = Settings {
            theme: "goner".into(),
            ..Settings::default()
        };
        let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
        e.dirty.settings = false;

        e.handle_command(Command::ReloadCustomThemes);
        let n = e.theme_notice.clone().unwrap();
        assert_eq!(n.seq, 1);
        assert!(n.ok);
        assert!(
            n.message.contains("Reloaded 1 custom theme(s)"),
            "{}",
            n.message
        );
        assert!(n.message.contains("goner"), "{}", n.message);
        assert!(n.message.contains("reset to Graphite"), "{}", n.message);
        assert_eq!(e.settings.theme, "graphite");
        assert!(e.dirty.settings);
        assert!(logs_contain(
            &e,
            "Theme \"goner\" not found; using Graphite"
        ));

        // UpdateSettings: unknown themes fall back to Graphite; custom/built-in kept.
        let mut s = e.settings.clone();
        s.theme = "does-not-exist".into();
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(e.settings.theme, "graphite");
        assert!(logs_contain(
            &e,
            "Theme \"does-not-exist\" not found; using Graphite"
        ));

        let mut s = e.settings.clone();
        s.theme = "ocean".into();
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(e.settings.theme, "ocean");

        let mut s = e.settings.clone();
        s.theme = "mocha".into();
        e.handle_command(Command::UpdateSettings(Box::new(s)));
        assert_eq!(e.settings.theme, "mocha");
    }
}
