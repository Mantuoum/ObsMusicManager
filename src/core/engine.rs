//! The core engine thread: owns all state, handles commands from the UI, pumps
//! audio/source/OBS events through one internal channel, ticks every 250 ms for
//! progress + debounced saves, and publishes a fresh `Snapshot` after every change.
//!
//! Nothing in here blocks the UI thread: the UI only sends `Command`s and reads the
//! shared snapshot slot.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};

use crate::api::{
    audio_tracks_label, is_builtin_theme_id, obs_source_name, AudioRoute, AudioView, Command,
    CoverImage, CustomTheme, JobView, Library, LogLine, Notice, NoticeLevel, ObsSourcePresence,
    ObsState, PlayState, PlaybackMode, PlaybackView, Playlist, PlaylistId, PluginInstallState,
    PluginInstallView, PluginLinkState, PluginLinkView, PreviewView, SceneTransition, Settings,
    Snapshot, ThemePalette, TrackId, TrackSource, YtdlpInstallState, YtdlpInstallView,
};
use crate::audio::{self, AudioCommand, AudioEvent, AudioHandle};
use crate::obs::{self, CleanupSource, ObsCommand, ObsConfig, ObsEvent, ObsHandle};
use crate::plugin::install::{InstallCommand, InstallContext, InstallEvent, InstallHandle};
use crate::plugin::{LinkHandle, PluginEvent};
use crate::source::{self, SourceEvent, StreamInput, YoutubeInfo};
use crate::storage;

use super::auto_source;
use super::library as lib_logic;
use super::player::{self, PlaylistRuntime, ResumePoint, Rng};
use super::playlists as pl_logic;
use super::StartupSettingsSlot;

/// Progress / debounce tick.
const TICK_MS: u64 = 250;
/// Extra time after a fade deadline before its outgoing source is cancelled, so the
/// mixer finishes fading it out before the decoder stops feeding it.
const FADE_CANCEL_GUARD: Duration = Duration::from_millis(50);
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
/// Recent transient notices kept for the UI (oldest→newest).
const MAX_RECENT_NOTICES: usize = 8;
/// How long an in-flight OBS audio track apply blocks OBS→app track adoption before
/// it is assumed lost (the worker always answers; safety net only).
const TRACKS_APPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum attempts for one audio-track selection (initial send + one retry).
const TRACK_APPLY_MAX_ATTEMPTS: u32 = 2;
/// Upper bound on pending cleanup identities (defensive; each is an exact source).
const MAX_PENDING_CLEANUP: usize = 8;

/// Signature of one `SyncAutoSources` request: reconciliation sends only when this
/// changes (or after a failed attempt when one of its inputs changes).
#[derive(Clone, Debug, PartialEq, Eq)]
struct AutoSyncSignature {
    route: AudioRoute,
    target_scenes: Vec<String>,
    cleanup_scenes: Vec<String>,
    /// Pending exact sources to clean up (previous routes / old names), never the
    /// active route+name.
    cleanup_sources: Vec<CleanupSource>,
    audio_tracks: Vec<u8>,
    /// Plugin readiness (link state + install state) on the plugin route; pinned to a
    /// constant on the cable route so plugin events never resend a cable sync.
    plugin_ready: (PluginLinkState, PluginInstallState),
    /// Target scenes where OBS currently has no top-level item of the source (from
    /// the last observed presence, updated optimistically after a successful sync).
    missing_targets: Vec<String>,
}

/// An app-side `SetInputAudioTracks` apply that is in flight: stale OBS polls must not
/// overwrite the newly requested selection while it is pending (loop prevention).
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingTracksApply {
    route: AudioRoute,
    tracks: Vec<u8>,
    at: Instant,
    /// 1-based attempt number for this selection (initial send = 1, retry = 2).
    attempt: u32,
    /// Set when the pending apply is carried by a `SyncAutoSources` request with this
    /// generation; `None` for a direct `ApplySourceAudioTracks`.
    generation: Option<u64>,
}

/// Engine-side state for automatic source management and two-way OBS track sync.
#[derive(Default)]
struct AutoSyncState {
    last_signature: Option<AutoSyncSignature>,
    /// True after a successful manual source removal until the user explicitly sets
    /// the source up again / changes route / toggles auto management / disconnects.
    suppressed: bool,
    /// Exact sources that still need their scene items removed (previous routes,
    /// old source names). Cleared only once a sync confirms them.
    cleanup_pending: Vec<CleanupSource>,
    /// Cleanup entries included in the newest sync request (cleared on its result).
    sent_cleanup: Vec<CleanupSource>,
    /// Monotonic generation of the newest `SyncAutoSources` request; stale results
    /// (older generation) are ignored.
    sync_generation: u64,
    pending_tracks: Option<PendingTracksApply>,
    /// Last audio-track selection confirmed in OBS (or ensured by a successful sync)
    /// for a route. Never seeded from settings: `None` until confirmed.
    confirmed_tracks: Option<(AudioRoute, Vec<u8>)>,
    /// Attempts sent for the current (route, tracks) selection (bounded retry).
    track_attempts: Option<(AudioRoute, Vec<u8>, u32)>,
    /// Selection whose apply failed/timed out after the retry budget; the next OBS
    /// observation adopts (reverts to) the observed OBS value.
    tracks_apply_failed: Option<(AudioRoute, Vec<u8>)>,
    /// Last track-apply error message surfaced as a Warning notice (dedupe).
    last_track_error: Option<String>,
    /// Last auto-sync failure message surfaced as a Warning notice (dedupe).
    last_auto_error_notice: Option<String>,
}

impl AutoSyncState {
    fn for_settings(_settings: &Settings) -> Self {
        // Desired tracks start unconfirmed; the first trigger after connecting
        // applies them (or a successful sync carries and confirms them).
        AutoSyncState::default()
    }
}

pub(crate) type SnapSlot = Arc<Mutex<Arc<Snapshot>>>;

/// Everything that arrives on the engine's internal event channel, in order.
#[derive(Debug)]
pub(crate) enum InternalEvent {
    Audio(AudioEvent),
    Source {
        generation: u64,
        event: SourceEvent,
    },
    /// An event from the independent Library-preview mixer, tagged with the
    /// preview-mixer session that produced it (events from an older session are
    /// ignored once a fresh preview mixer is spawned).
    PreviewAudio {
        session: u64,
        event: AudioEvent,
    },
    /// A source failure from the Library-preview decoder, tagged by its
    /// preview source generation.
    PreviewSource {
        generation: u64,
        event: SourceEvent,
    },
    Obs(ObsEvent),
    /// An event from the direct-audio OBS source plugin link.
    Plugin(PluginEvent),
    /// An event from the OBS plugin installer worker.
    PluginInstall(InstallEvent),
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
    LocalScanReady {
        scan: lib_logic::LocalScan,
    },
    LocalDurations {
        updates: Vec<(TrackId, u64)>,
    },
    OutputDeviceResolved {
        device_id: Option<String>,
        name: Option<String>,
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
    /// Voice token mirrored from the mixer: increments on every `Play` and
    /// `Transition` sent, so `TrackEnded`/`DeviceError` can be matched to the
    /// voice the engine currently believes is loaded.
    voice_token: u64,
    /// Cancellation token for this voice's source thread; set when the voice is
    /// stopped, replaced or released so the decoder stops promptly and quietly.
    cancel: Arc<AtomicBool>,
}

/// The voice currently loaded in the independent preview mixer (if any).
#[derive(Clone, Debug)]
struct PreviewCurrent {
    track_id: TrackId,
    /// Monotonic id of the preview source; stale preview failures are ignored.
    generation: u64,
    /// Voice token mirrored from the preview mixer's `Play` counter.
    voice_token: u64,
    /// Cancellation token for this preview's source thread.
    cancel: Arc<AtomicBool>,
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
    /// Library preview playback view (independent of OBS/main playback).
    preview: PreviewView,
    jobs: Vec<JobView>,
    logs: Vec<LogLine>,
    covers: BTreeMap<TrackId, Arc<CoverImage>>,
    ytdlp_install: Option<YtdlpInstallView>,
    custom_themes: Vec<CustomTheme>,
    /// Pipe link state of the direct OBS source plugin.
    plugin_link: PluginLinkView,
    /// OBS plugin discovery/install state.
    plugin_install: PluginInstallView,
    /// Set when a plugin-link loss warning was shown while playback was active on
    /// the plugin route; cleared on reconnect so an Info reconnect notice follows.
    plugin_link_loss_warned: bool,
    /// Automatic OBS source management / two-way audio track sync state.
    auto_sync: AutoSyncState,
    notice: Option<Notice>,
    /// Bounded history of recent notices, oldest→newest (includes `notice`).
    recent_notices: VecDeque<Notice>,

    // ----- runtime state -----
    /// Monotonic sequence for `notice` (starts at 1).
    notice_seq: u64,
    /// Tracks with a cover load in flight (worker thread running).
    cover_inflight: HashSet<TrackId>,
    /// Tracks whose cover loader could not be started; never retried. (A missing
    /// real cover now falls back to the generated showcase cover instead.)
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
    /// Next voice token for `Play`/`Transition`; mirrors the mixer's counter.
    next_voice_token: u64,
    /// Sources that must keep decoding while the mixer fades them out (`Transition`
    /// / `FadeOut`); each is cancelled once its `(deadline, token)` time passes.
    deferred_cancels: Vec<(Instant, Arc<AtomicBool>)>,
    /// Voice currently loaded in the independent preview mixer (lazy: only after
    /// the first `PreviewTrack`).
    preview_current: Option<PreviewCurrent>,
    /// Next preview source generation (monotonic; stale failures are ignored).
    next_preview_generation: u64,
    /// Next preview voice token; mirrors the preview mixer's `Play` counter.
    next_preview_voice_token: u64,
    /// Monotonic session id of the current preview mixer (incremented whenever a
    /// fresh preview mixer is spawned; stale `PreviewAudio` events are ignored).
    preview_audio_session: u64,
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
    /// WASAPI capture endpoint ("CABLE Output") id discovered once at bootstrap.
    capture_device_id: Option<String>,

    // ----- persistence bookkeeping -----
    dirty: Dirty,
    last_save: Instant,

    // ----- wiring -----
    ev_tx: Sender<InternalEvent>,
    ev_rx: Receiver<InternalEvent>,
    cmd_rx: Receiver<Command>,
    audio_cmd: Sender<AudioCommand>,
    frames_played: Arc<AtomicU64>,
    /// Voice token the mixer's `frames_played` currently counts (0 = none).
    /// Compared against `Current.voice_token`: a mismatch means the mixer has
    /// not started the current voice yet (e.g. a `Transition` is still fading
    /// the outgoing voice out).
    mixer_voice_token: Arc<AtomicU64>,
    /// Sender to the lazily-spawned preview mixer (None while no preview audio
    /// engine is running). Dropped after a best-effort `Shutdown`.
    preview_audio: Option<Sender<AudioCommand>>,
    /// Test injection point: when `Some`, preview playback sends commands to this
    /// channel instead of spawning a real audio worker. Always `None` in production.
    preview_audio_inject: Option<Sender<AudioCommand>>,
    obs_cmd: Sender<ObsCommand>,
    /// Handle to the direct-audio pipe server, kept alive for the engine's lifetime
    /// (the audio mixer holds a clone too). `None` in unit tests.
    plugin_link_handle: Option<LinkHandle>,
    /// Handle to the OBS plugin installer worker. `None` in unit tests.
    install: Option<InstallHandle>,
    /// Test injection point: when `Some`, installer commands go to this channel
    /// instead of the real worker. Always `None` in production.
    #[cfg(test)]
    install_inject: Option<Sender<InstallCommand>>,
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
        startup_settings: StartupSettingsSlot,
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
        // Publish the loaded settings immediately, before spawning workers or
        // enumerating audio devices (which can block on COM), so UI startup can read
        // `start_minimized` and friends without waiting for the first full snapshot.
        {
            let (lock, cvar) = &*startup_settings;
            let mut slot = lock.lock().unwrap_or_else(|p| p.into_inner());
            *slot = Some(settings.clone());
            cvar.notify_all();
        }

        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<InternalEvent>();

        // --- direct OBS source plugin link + event pump (always listening) ---
        let (plugin_link_handle, plugin_events) = crate::plugin::spawn();
        {
            let tx = ev_tx.clone();
            let _ = std::thread::Builder::new()
                .name("omm-plugin-ev".into())
                .spawn(move || {
                    while let Ok(ev) = plugin_events.recv() {
                        if tx.send(InternalEvent::Plugin(ev)).is_err() {
                            break;
                        }
                    }
                });
        }

        // --- OBS plugin installer worker + event pump ---
        let (install, install_events) = crate::plugin::install::spawn(
            dir.clone(),
            std::env::current_exe().unwrap_or_default(),
            settings.obs_install_path.clone(),
        );
        {
            let tx = ev_tx.clone();
            let _ = std::thread::Builder::new()
                .name("omm-plugin-install-ev".into())
                .spawn(move || {
                    while let Ok(ev) = install_events.recv() {
                        if tx.send(InternalEvent::PluginInstall(ev)).is_err() {
                            break;
                        }
                    }
                });
        }

        // --- audio worker + event pump ---
        // Start on the persisted route immediately: the mixer opens the plugin
        // sink directly for `ObsPlugin` (no transient cable device), and keeps
        // the VB-Cable sink for `Cable`.
        let initial_route = settings.audio_route;
        let AudioHandle {
            cmd_tx: audio_cmd,
            frames_played,
            current_voice_token: mixer_voice_token,
            events: audio_events,
        } = audio::spawn_with_link(plugin_link_handle.clone(), initial_route);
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
        if !settings.output_device_selected && settings.output_device.is_none() {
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
        // Capture endpoint discovery runs once here at startup; it is cached on the
        // engine so reconnects and settings changes never enumerate COM endpoints on
        // the engine thread.
        let capture_device_id = audio::find_capture_device("cable output")
            .or_else(|| audio::find_capture_device("cable"))
            .map(|d| d.id);
        let _ = obs_cmd.send(ObsCommand::Connect(ObsConfig {
            host: settings.obs_host.clone(),
            port: settings.obs_port,
            password: settings.obs_password.clone(),
            source_name: settings.obs_source_name.clone(),
            capture_device_id: capture_device_id.clone(),
        }));
        // Watch the active route's source for two-way track/presence sync.
        let _ = obs_cmd.send(ObsCommand::WatchSource {
            route: initial_route,
        });
        let auto_sync = AutoSyncState::for_settings(&settings);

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
            preview: PreviewView::default(),
            jobs: Vec::new(),
            logs: Vec::new(),
            covers: BTreeMap::new(),
            ytdlp_install: None,
            custom_themes: Vec::new(),
            plugin_link: PluginLinkView::default(),
            plugin_install: PluginInstallView::default(),
            plugin_link_loss_warned: false,
            auto_sync,
            notice: None,
            recent_notices: VecDeque::new(),
            notice_seq: 1,
            cover_inflight: HashSet::new(),
            cover_missing: HashSet::new(),
            cover_order: VecDeque::new(),
            ytdlp_job: None,
            runtimes: HashMap::new(),
            live_scene: None,
            current: None,
            next_voice_token: 0,
            deferred_cancels: Vec::new(),
            preview_current: None,
            next_preview_generation: 1,
            next_preview_voice_token: 0,
            preview_audio_session: 0,
            pending_source_error: None,
            consecutive_failures: 0,
            manual_stopped: false,
            rng: Rng::from_entropy(),
            next_job_id: 1,
            next_generation: 1,
            pending_jobs: HashMap::new(),
            capture_device_id,
            dirty,
            last_save: Instant::now(),
            ev_tx,
            ev_rx,
            cmd_rx,
            audio_cmd,
            frames_played,
            mixer_voice_token,
            preview_audio: None,
            preview_audio_inject: None,
            obs_cmd,
            plugin_link_handle: Some(plugin_link_handle),
            install: Some(install),
            #[cfg(test)]
            install_inject: None,
            snap_slot,
        };
        // Custom themes: load every valid `themes/*.json` (bad files are logged and
        // skipped), then make sure the selected theme still exists (built-in or
        // custom), falling back to Graphite before the first save/publish.
        let _ = engine.load_themes_into_state();
        let theme_count = engine.custom_themes.len();
        engine.log("info", format!("Custom themes: {theme_count} loaded"));
        let loaded = format!(
            "Loaded {} and {} from {}",
            plural(engine.library.tracks.len(), "track"),
            plural(engine.playlists.len(), "playlist"),
            engine.dir.display()
        );
        engine.log("info", loaded);
        if dropped_playlists > 0 {
            engine.log(
                "info",
                format!(
                    "Dropped {} without a scene binding",
                    plural(dropped_playlists, "playlist")
                ),
            );
        }
        engine.spawn_missing_duration_probe();
        engine.sync_install_context();
        engine
    }

    /// Probe durations for existing local tracks saved before imports recorded them.
    /// Runs on a worker thread (`omm-durations`) and reports back with
    /// `InternalEvent::LocalDurations`, so bootstrap and the engine loop never block
    /// on file metadata.
    fn spawn_missing_duration_probe(&mut self) {
        let missing: Vec<(TrackId, PathBuf)> = self
            .library
            .tracks
            .iter()
            .filter(|t| t.duration_ms.is_none())
            .filter_map(|t| match &t.source {
                TrackSource::Local { path } => Some((t.id, path.clone())),
                TrackSource::Youtube { .. } => None,
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        let tx = self.ev_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("omm-durations".into())
            .spawn(move || {
                let mut updates = Vec::new();
                for (id, path) in missing {
                    if let Some(ms) = lib_logic::local_audio_duration_ms(&path) {
                        updates.push((id, ms));
                    }
                }
                if !updates.is_empty() {
                    let _ = tx.send(InternalEvent::LocalDurations { updates });
                }
            });
        if spawned.is_err() {
            self.log("warn", "Could not start the local duration worker");
        }
    }

    /// Main loop: commands, internal events, and a 250 ms tick.
    pub(crate) fn run(&mut self) {
        let tick = crossbeam_channel::tick(Duration::from_millis(TICK_MS));
        loop {
            crossbeam_channel::select! {
                recv(self.cmd_rx) -> msg => match msg {
                    Ok(Command::Shutdown { ack }) => {
                        self.shutdown();
                        let _ = ack.send(());
                        return;
                    }
                    Ok(cmd) => {
                        self.handle_command(cmd);
                        self.publish();
                    }
                    Err(_) => break, // UI handle dropped
                },
                recv(self.ev_rx) -> msg => match msg {
                    Ok(ev) => {
                        if self.handle_internal(ev) {
                            self.publish();
                        }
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
        self.cancel_deferred_cancels();
        self.stop_preview_internal();
        // Stop the installer worker promptly: join it (bounded) in production; unit
        // tests inject a command channel instead of a real worker.
        if let Some(install) = &self.install {
            let _ = install.shutdown(Duration::from_millis(2000));
        } else {
            self.send_install(InstallCommand::Shutdown);
        }
        if let Some(link) = &self.plugin_link_handle {
            link.shutdown();
        }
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
            preview: self.preview.clone(),
            jobs: self.jobs.clone(),
            logs: self.logs.clone(),
            covers: self.covers.clone(),
            ytdlp_install: self.ytdlp_install.clone(),
            custom_themes: self.custom_themes.clone(),
            notice: self.notice.clone(),
            recent_notices: self.recent_notices.iter().cloned().collect(),
            plugin_link: self.plugin_link.clone(),
            plugin_install: self.plugin_install.clone(),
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

    // ------------------------------------------------------------------ plugin link / installer

    /// Forward an installer command to the worker (or the test injection channel).
    fn send_install(&self, cmd: InstallCommand) {
        #[cfg(test)]
        if let Some(tx) = &self.install_inject {
            let _ = tx.send(cmd);
            return;
        }
        if let Some(handle) = &self.install {
            handle.send(cmd);
        }
    }

    /// Push the current link/OBS state to the installer worker (status classification
    /// and restart guards depend on it).
    fn sync_install_context(&self) {
        self.send_install(InstallCommand::Context(InstallContext {
            link: self.plugin_link.clone(),
            obs_connected: self.obs.connected,
            obs_streaming: self.obs.streaming,
            obs_recording: self.obs.recording,
        }));
    }

    fn handle_plugin_event(&mut self, ev: PluginEvent) -> bool {
        match ev {
            PluginEvent::Link(view) => self.apply_plugin_link(view),
            PluginEvent::Log { level, text } => {
                self.log(&level, text);
                true
            }
        }
    }

    /// Apply a link view from the plugin server. Logs and notifies the installer only
    /// on meaningful changes (state/handshake/detail), never on stats-only refreshes.
    /// Stats are still stored internally, but a stats-only refresh returns `false` so
    /// the engine loop skips publishing a new snapshot (no idle repaint).
    fn apply_plugin_link(&mut self, view: PluginLinkView) -> bool {
        let old = std::mem::replace(&mut self.plugin_link, view);
        let new = self.plugin_link.clone();
        let meaningful = old.state != new.state
            || old.plugin_version != new.plugin_version
            || old.protocol != new.protocol
            || old.obs_version != new.obs_version
            || old.detail != new.detail;
        if !meaningful {
            return false;
        }
        match new.state {
            PluginLinkState::Connected => {
                let version = new.plugin_version.as_deref().unwrap_or("unknown");
                let protocol = new
                    .protocol
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "unknown".into());
                let mut text =
                    format!("OBS plugin connected: version {version} (protocol {protocol})");
                if let Some(obs) = new.obs_version.as_deref().filter(|v| !v.is_empty()) {
                    text.push_str(&format!(", OBS {obs}"));
                }
                if let Some(detail) = new.detail.as_deref().filter(|d| !d.is_empty()) {
                    text.push_str(&format!("; {detail}"));
                }
                self.log("info", text);
            }
            PluginLinkState::Incompatible => {
                let mut text = "OBS plugin link incompatible".to_string();
                if let Some(version) = new.plugin_version.as_deref().filter(|v| !v.is_empty()) {
                    text.push_str(&format!(" (plugin version {version})"));
                }
                if let Some(detail) = new.detail.as_deref().filter(|d| !d.is_empty()) {
                    text.push_str(&format!(": {detail}"));
                }
                self.log("warn", text);
            }
            PluginLinkState::Error => {
                let detail = new.detail.as_deref().unwrap_or("unknown pipe error");
                self.log("error", format!("OBS plugin link error: {detail}"));
            }
            PluginLinkState::Listening => {
                let text = match old.state {
                    PluginLinkState::Connected => "OBS plugin disconnected; listening again",
                    PluginLinkState::Incompatible | PluginLinkState::Error => {
                        "OBS plugin link reset; listening again"
                    }
                    PluginLinkState::Listening => "OBS plugin link listening",
                };
                self.log("info", text);
            }
        }
        // Surface link loss/refusal while audio is actively routed through the
        // plugin: OBS silently stops receiving audio otherwise. One notice per
        // Connected -> unhealthy transition; stats-only refreshes returned above.
        let active_on_plugin_route = self.active_on_plugin_route();
        if active_on_plugin_route
            && old.state == PluginLinkState::Connected
            && is_unhealthy_link_state(new.state)
        {
            self.plugin_link_loss_warned = true;
            let detail = new.detail.as_deref().filter(|d| !d.is_empty());
            self.set_notice(
                NoticeLevel::Warning,
                plugin_unhealthy_notice(new.state, detail),
            );
        }
        if new.state == PluginLinkState::Connected && self.plugin_link_loss_warned {
            self.plugin_link_loss_warned = false;
            if active_on_plugin_route {
                self.set_notice(
                    NoticeLevel::Info,
                    "OBS plugin reconnected — OBS is receiving audio",
                );
            }
        }
        self.sync_install_context();
        // Link state is part of the auto-sync signature (plugin readiness): a plugin
        // link becoming ready retries a previously failed plugin-route sync.
        self.reconcile_auto_sources();
        true
    }

    /// True when a voice is active (playing or paused) and the main audio route
    /// is the direct OBS plugin.
    fn active_on_plugin_route(&self) -> bool {
        self.settings.audio_route == AudioRoute::ObsPlugin
            && self.current.is_some()
            && matches!(self.playback.state, PlayState::Playing | PlayState::Paused)
    }

    /// Switching onto the plugin route while the link is already unhealthy and a
    /// voice is active: warn once, since no Connected -> unhealthy transition can
    /// fire for a link that was already down before the switch.
    fn warn_if_plugin_route_unhealthy(&mut self, route: AudioRoute) {
        if route != AudioRoute::ObsPlugin || !self.active_on_plugin_route() {
            return;
        }
        let state = self.plugin_link.state;
        if !is_unhealthy_link_state(state) {
            return;
        }
        self.plugin_link_loss_warned = true;
        let detail = self.plugin_link.detail.clone().filter(|d| !d.is_empty());
        self.set_notice(
            NoticeLevel::Warning,
            plugin_unhealthy_notice(state, detail.as_deref()),
        );
    }

    // ------------------------------------------------------------------ automatic OBS source management

    /// True when `scene` is excluded from automatic source management.
    fn scene_excluded(&self, scene: &str) -> bool {
        self.settings
            .source_excluded_scenes
            .iter()
            .any(|excluded| excluded == scene)
    }

    /// Signature of the sync that would currently be sent (route, target/cleanup
    /// scenes, pending cleanup sources, audio tracks, plugin readiness, missing target
    /// scenes).
    fn auto_sync_signature(&self) -> AutoSyncSignature {
        let route = self.settings.audio_route;
        let active_name = obs_source_name(&self.settings.obs_source_name, route);
        let cleanup_sources: Vec<CleanupSource> = self
            .auto_sync
            .cleanup_pending
            .iter()
            .filter(|source| !(source.route == route && source.name == active_name))
            .cloned()
            .collect();
        let target_scenes = auto_source::source_target_scenes(
            &self.obs.scenes,
            &self.settings.source_excluded_scenes,
            &self.playlists,
        );
        let cleanup_scenes =
            auto_source::cleanup_scenes(&self.obs.scenes, &self.settings.source_excluded_scenes);
        let missing_targets: Vec<String> = target_scenes
            .iter()
            .filter(|scene| !self.obs.source_presence.present_in(scene))
            .cloned()
            .collect();
        let plugin_ready = match route {
            AudioRoute::ObsPlugin => (self.plugin_link.state, self.plugin_install.state),
            AudioRoute::Cable => (PluginLinkState::Connected, PluginInstallState::Current),
        };
        AutoSyncSignature {
            route,
            target_scenes,
            cleanup_scenes,
            cleanup_sources,
            audio_tracks: self.settings.obs_source_audio_tracks.clone(),
            plugin_ready,
            missing_targets,
        }
    }

    fn active_cleanup_protected(&self, source: &CleanupSource) -> bool {
        let route = self.settings.audio_route;
        source.route == route
            && source.name == obs_source_name(&self.settings.obs_source_name, route)
    }

    /// Queue an exact source whose scene items should be cleaned from managed scenes.
    /// Never queues the active route's current exact source; dedupes; bounded.
    fn push_cleanup_source(&mut self, source: CleanupSource) {
        if self.active_cleanup_protected(&source) {
            return;
        }
        if self
            .auto_sync
            .cleanup_pending
            .iter()
            .any(|known| known == &source)
        {
            return;
        }
        while self.auto_sync.cleanup_pending.len() >= MAX_PENDING_CLEANUP {
            self.auto_sync.cleanup_pending.remove(0);
        }
        self.auto_sync.cleanup_pending.push(source);
    }

    /// Drops pending cleanup entries that became the active route's current source.
    fn prune_cleanup_pending(&mut self) {
        let route = self.settings.audio_route;
        let active_name = obs_source_name(&self.settings.obs_source_name, route);
        self.auto_sync
            .cleanup_pending
            .retain(|source| !(source.route == route && source.name == active_name));
    }

    /// Increment the sync generation without sending a request, so any in-flight
    /// `AutoSourcesSynced` result becomes stale and is ignored.
    fn invalidate_sync_requests(&mut self) {
        self.auto_sync.sync_generation = self.auto_sync.sync_generation.wrapping_add(1);
        if self
            .auto_sync
            .pending_tracks
            .as_ref()
            .is_some_and(|pending| pending.generation.is_some())
        {
            self.auto_sync.pending_tracks = None;
        }
        self.auto_sync.sent_cleanup.clear();
    }

    fn set_auto_source_suppressed(&mut self, suppressed: bool) {
        self.auto_sync.suppressed = suppressed;
        self.obs.auto_source_suppressed = suppressed;
    }

    fn clear_auto_source_error(&mut self) {
        self.obs.auto_source_error = None;
        self.auto_sync.last_auto_error_notice = None;
    }

    /// Records an auto-sync failure on `ObsState.auto_source_error` and surfaces one
    /// deduped Warning notice per distinct failure message.
    fn set_auto_source_error(&mut self, message: String) {
        self.obs.auto_source_error = Some(message.clone());
        if self.auto_sync.last_auto_error_notice.as_deref() != Some(message.as_str()) {
            self.auto_sync.last_auto_error_notice = Some(message.clone());
            self.set_notice(
                NoticeLevel::Warning,
                format!("OBS source auto-sync failed: {message}"),
            );
        }
    }

    /// Surfaces one deduped Warning notice per distinct track-apply error message.
    fn warn_track_error(&mut self, message: String) {
        if self.auto_sync.last_track_error.as_deref() == Some(message.as_str()) {
            return;
        }
        self.auto_sync.last_track_error = Some(message.clone());
        self.set_notice(NoticeLevel::Warning, message);
    }

    fn track_attempt_count(&self, route: AudioRoute, tracks: &[u8]) -> u32 {
        match &self.auto_sync.track_attempts {
            Some((kind, seen, count)) if *kind == route && seen.as_slice() == tracks => *count,
            _ => 0,
        }
    }

    /// Records one more attempt for `(route, tracks)` and returns the attempt number
    /// (1 = initial send, 2 = retry, ...).
    fn note_track_attempt(&mut self, route: AudioRoute, tracks: &[u8]) -> u32 {
        let next = self.track_attempt_count(route, tracks).saturating_add(1);
        self.auto_sync.track_attempts = Some((route, tracks.to_vec(), next));
        next
    }

    /// Reconcile automatic source management and audio track state with OBS. Cheap
    /// and safe to call from any trigger: it sends `SyncAutoSources` only when the
    /// computed signature differs from the last one sent, and otherwise only sends
    /// `ApplySourceAudioTracks` when the active route's tracks are not confirmed and
    /// no apply is in flight. Suppressed after a manual removal.
    fn reconcile_auto_sources(&mut self) {
        if !self.obs.connected || self.auto_sync.suppressed {
            return;
        }
        let route = self.settings.audio_route;
        if self.settings.auto_manage_obs_source && !self.obs.scenes.is_empty() {
            let signature = self.auto_sync_signature();
            if self.auto_sync.last_signature.as_ref() == Some(&signature) {
                return;
            }
            let audio_tracks = self.settings.obs_source_audio_tracks.clone();
            self.auto_sync.sync_generation = self.auto_sync.sync_generation.wrapping_add(1);
            let generation = self.auto_sync.sync_generation;
            let _ = self.obs_cmd.send(ObsCommand::SyncAutoSources {
                generation,
                route,
                target_scenes: signature.target_scenes.clone(),
                cleanup_scenes: signature.cleanup_scenes.clone(),
                cleanup_sources: signature.cleanup_sources.clone(),
                audio_tracks: audio_tracks.clone(),
            });
            let attempt = self.note_track_attempt(route, &audio_tracks);
            self.auto_sync.sent_cleanup = signature.cleanup_sources.clone();
            self.auto_sync.pending_tracks = Some(PendingTracksApply {
                route,
                tracks: audio_tracks,
                at: Instant::now(),
                attempt,
                generation: Some(generation),
            });
            self.auto_sync.last_signature = Some(signature);
        } else {
            self.ensure_tracks_applied();
        }
    }

    /// Tracks-only path (auto management off, or no scenes yet): applies the current
    /// audio track selection to the active route's source when that selection is not
    /// confirmed yet and no apply for it is in flight. A newer selection supersedes
    /// an in-flight apply; bounded retries leave a failed selection to revert on the
    /// next OBS observation.
    fn ensure_tracks_applied(&mut self) {
        if !self.obs.connected || self.auto_sync.suppressed {
            return;
        }
        let route = self.settings.audio_route;
        let tracks = self.settings.obs_source_audio_tracks.clone();
        if self.auto_sync.confirmed_tracks.as_ref() == Some(&(route, tracks.clone())) {
            return;
        }
        if self.auto_sync.tracks_apply_failed.as_ref() == Some(&(route, tracks.clone())) {
            return;
        }
        if self
            .auto_sync
            .pending_tracks
            .as_ref()
            .is_some_and(|pending| pending.route == route && pending.tracks == tracks)
        {
            return;
        }
        let attempt = self.note_track_attempt(route, &tracks);
        let _ = self.obs_cmd.send(ObsCommand::ApplySourceAudioTracks {
            route,
            audio_tracks: tracks.clone(),
        });
        self.auto_sync.pending_tracks = Some(PendingTracksApply {
            route,
            tracks,
            at: Instant::now(),
            attempt,
            generation: None,
        });
    }

    /// Records a route change for automatic source management: the previous route's
    /// exact source becomes a pending cleanup target, the sync signature / track
    /// confirmation / suppression / error reset, the old route's presence is dropped
    /// and the worker starts watching the new route.
    fn note_route_change_for_auto_sync(
        &mut self,
        old: AudioRoute,
        new: AudioRoute,
        old_source_name: &str,
    ) {
        if old == new {
            return;
        }
        let old_name = obs_source_name(old_source_name, old);
        self.invalidate_sync_requests();
        self.push_cleanup_source(CleanupSource {
            route: old,
            name: old_name,
        });
        self.prune_cleanup_pending();
        self.auto_sync.last_signature = None;
        self.auto_sync.pending_tracks = None;
        self.auto_sync.confirmed_tracks = None;
        self.auto_sync.track_attempts = None;
        self.auto_sync.tracks_apply_failed = None;
        self.auto_sync.last_track_error = None;
        self.set_auto_source_suppressed(false);
        self.clear_auto_source_error();
        self.obs.source_presence = ObsSourcePresence::default();
        let _ = self.obs_cmd.send(ObsCommand::WatchSource { route: new });
    }

    /// Records an `obs_source_name` change: the old exact names (both routes) become
    /// pending cleanup targets, stale state resets, the new source gets the saved
    /// track selection on the next trigger.
    fn note_source_name_change_for_auto_sync(&mut self, old_source_name: &str) {
        for route in [AudioRoute::Cable, AudioRoute::ObsPlugin] {
            let old_name = obs_source_name(old_source_name, route);
            let new_name = obs_source_name(&self.settings.obs_source_name, route);
            if old_name != new_name {
                self.push_cleanup_source(CleanupSource {
                    route,
                    name: old_name,
                });
            }
        }
        self.prune_cleanup_pending();
        self.invalidate_sync_requests();
        self.auto_sync.last_signature = None;
        self.auto_sync.pending_tracks = None;
        self.auto_sync.confirmed_tracks = None;
        self.auto_sync.track_attempts = None;
        self.auto_sync.tracks_apply_failed = None;
        self.auto_sync.last_track_error = None;
        self.obs.source_presence = ObsSourcePresence::default();
    }

    /// Keeps `obs.source_presence` scene lists in OBS scene order (so a signature
    /// computed before and after a poll compares equal when the set is the same).
    fn sort_presence_scenes(&mut self) {
        let scenes = &self.obs.scenes;
        let present = &mut self.obs.source_presence.present_scenes;
        present.sort_by_key(|scene| {
            scenes
                .iter()
                .position(|known| known == scene)
                .unwrap_or(usize::MAX)
        });
        let disabled = &mut self.obs.source_presence.disabled_scenes;
        disabled.sort_by_key(|scene| {
            scenes
                .iter()
                .position(|known| known == scene)
                .unwrap_or(usize::MAX)
        });
    }

    /// Auto-created/added source in the active scene while playback is stopped (not
    /// paused): start the scene's playlist through the normal scene-entry path
    /// (respects the playlist's `on_enter` rule and all playback notices).
    fn maybe_start_after_auto_source(&mut self, added_scenes: &[String]) {
        if !self.settings.auto_manage_obs_source {
            return;
        }
        let Some(scene) = self
            .live_scene
            .clone()
            .or_else(|| self.obs.current_scene.clone())
        else {
            return;
        };
        if !added_scenes.iter().any(|added| added == &scene) || self.scene_excluded(&scene) {
            return;
        }
        if self.playback.state != PlayState::Stopped {
            return; // playing is unaffected; a paused voice stays paused
        }
        if self.manual_stopped {
            return; // an explicit user Stop is never overridden by automatic management
        }
        let Some(pid) = self
            .playlists
            .iter()
            .find(|playlist| {
                playlist.scene.as_deref() == Some(scene.as_str())
                    && !playlist.items.is_empty()
                    && !playlist.paused
            })
            .map(|playlist| playlist.id)
        else {
            return;
        };
        self.consecutive_failures = 0;
        self.playback.last_error = None;
        self.playback.playlist_id = Some(pid);
        self.playback.scene = Some(scene.clone());
        self.live_scene = Some(scene.clone());
        self.log(
            "info",
            format!("OBS source is ready in \"{scene}\" \u{2014} starting playback"),
        );
        self.start_for_on_enter(pid, None);
    }

    fn handle_install_event(&mut self, ev: InstallEvent) {
        match ev {
            InstallEvent::View(view) => {
                let state_changed = self.plugin_install.state != view.state
                    || self.plugin_install.pending != view.pending;
                self.plugin_install = view;
                if state_changed {
                    // Plugin readiness changed (e.g. installed/current): retry a
                    // previously failed plugin-route auto-sync when connected.
                    self.reconcile_auto_sources();
                }
            }
            InstallEvent::PathAccepted(path) => {
                if self.settings.obs_install_path != path {
                    self.settings.obs_install_path = path.clone();
                    self.dirty.settings = true;
                }
                let (log_text, notice) = match &path {
                    Some(path) => (
                        format!("Using OBS folder {path}"),
                        format!("OBS folder set: {path}"),
                    ),
                    None => (
                        "Cleared the custom OBS folder; using automatic discovery".into(),
                        "OBS folder cleared; using automatic discovery".into(),
                    ),
                };
                self.log("info", log_text);
                self.set_notice(NoticeLevel::Info, notice);
            }
            InstallEvent::PathRejected { message, view } => {
                self.plugin_install = view;
                self.set_notice(NoticeLevel::Warning, message);
            }
            InstallEvent::Log { level, text } => self.log(&level, text),
            InstallEvent::Notice { level, message } => self.set_notice(level, message),
        }
    }

    // ------------------------------------------------------------------ tick / saves

    fn on_tick(&mut self) {
        let now = Instant::now();
        self.process_deferred_cancels(now);
        if self
            .auto_sync
            .pending_tracks
            .as_ref()
            .is_some_and(|pending| now.duration_since(pending.at) >= TRACKS_APPLY_TIMEOUT)
        {
            if let Some(pending) = self.auto_sync.pending_tracks.take() {
                self.on_tracks_apply_timeout(&pending);
            }
        }
        if self.dirty.any() && now.duration_since(self.last_save) >= SAVE_DEBOUNCE {
            self.flush_saves();
            self.last_save = now;
        }
        if self.playback.state == PlayState::Playing && self.current.is_some() {
            self.refresh_position();
            self.publish();
        }
    }

    /// An in-flight audio-track apply timed out: retry once for the same selection
    /// (fresh pending timestamp) and otherwise mark it failed so the next OBS
    /// observation reverts to the observed value. One Warning notice per failure.
    fn on_tracks_apply_timeout(&mut self, pending: &PendingTracksApply) {
        let route = pending.route;
        let tracks = pending.tracks.clone();
        let attempts = self
            .track_attempt_count(route, &tracks)
            .max(pending.attempt);
        if attempts < TRACK_APPLY_MAX_ATTEMPTS {
            self.log(
                "warn",
                format!(
                    "OBS audio track update timed out; retrying (attempt {})",
                    attempts + 1
                ),
            );
            // Resending goes through the same path that issued it (auto-sync carries
            // the selection while auto management is on with scenes; otherwise a
            // direct track apply is sent).
            self.auto_sync.last_signature = None;
            self.reconcile_auto_sources();
        } else {
            let message = "OBS did not confirm the audio track selection (timed out)";
            self.log("warn", "OBS audio track update timed out");
            self.fail_tracks_apply(route, tracks, message);
        }
    }

    /// Marks `(route, tracks)` as failed after its retry budget is spent and surfaces
    /// a deduped Warning notice; the next OBS observation adopts the OBS value back.
    fn fail_tracks_apply(&mut self, route: AudioRoute, tracks: Vec<u8>, message: &str) {
        self.auto_sync.tracks_apply_failed = Some((route, tracks));
        self.warn_track_error(format!("Could not set OBS audio tracks: {message}"));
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

    /// Frames elapsed (ms) attributed to the loaded voice `cur`.
    ///
    /// While the mixer's `frames_played` still counts an outgoing voice (a
    /// crossfade `Transition` is fading it out, or the mixer has not processed
    /// the `Play` yet), `mixer_voice_token` differs from `cur.voice_token`; the
    /// new voice has played zero frames yet so its elapsed time is 0. A paused
    /// loaded voice keeps its token, so its frozen frames still count.
    fn elapsed_ms_for(&self, cur: &Current) -> u64 {
        if self.swap_pending_for(cur) {
            0
        } else {
            self.frames_ms()
        }
    }

    /// True while the mixer has not started `cur` yet: its `frames_played` and
    /// `current_voice_token` still belong to the previous voice (or none).
    fn swap_pending_for(&self, cur: &Current) -> bool {
        self.mixer_voice_token.load(Ordering::Relaxed) != cur.voice_token
    }

    /// Position (ms) of the loaded voice `cur`: its start offset plus frames
    /// elapsed for it (ignoring frames that still belong to an outgoing voice).
    fn position_of(&self, cur: &Current) -> u64 {
        cur.base_offset_ms.saturating_add(self.elapsed_ms_for(cur))
    }

    fn refresh_position(&mut self) {
        if let Some(cur) = &self.current {
            let position_ms = self.position_of(cur);
            self.playback.position_ms = position_ms;
        }
    }

    fn current_position_ms(&self) -> u64 {
        match &self.current {
            Some(cur) => self.position_of(cur),
            None => self.playback.position_ms,
        }
    }

    /// Store `position_ms` as the loaded voice's saved resume point in its
    /// playlist runtime.
    fn remember_current_position(&mut self, position_ms: u64) {
        if let Some(cur) = self.current.clone() {
            if self.playlists.iter().any(|p| p.id == cur.playlist_id) {
                let rt = self.runtimes.entry(cur.playlist_id).or_default();
                rt.saved = Some(ResumePoint {
                    track_id: cur.track_id,
                    position_ms,
                });
            }
        }
    }

    /// Remember where the loaded voice is, in its playlist's runtime `saved` slot.
    fn save_current_to_runtime(&mut self) {
        let position_ms = self.current_position_ms();
        self.remember_current_position(position_ms);
    }

    /// Forget the active voice without telling the audio worker anything.
    ///
    /// Used when the next thing sent to the mixer replaces or drops the voice
    /// itself: `Play` replaces an active voice immediately and silently (no
    /// `TrackEnded`), and `SetDevice` drops it silently as well.
    ///
    /// `fade_ms` is `Some(ms)` (ms > 0) when the outgoing voice keeps sounding
    /// under a mixer fade (`Transition`): its source must keep decoding for the
    /// length of the fade, so its cancellation is deferred until the fade ends.
    /// Otherwise (`None` or `ms == 0`) the source and any pending deferrals are
    /// cancelled immediately.
    fn release_voice(&mut self, fade_ms: Option<u32>) {
        match fade_ms {
            Some(ms) if ms > 0 => {
                if let Some(cur) = self.current.take() {
                    self.defer_cancel(cur.cancel, ms);
                }
            }
            _ => {
                if let Some(cur) = self.current.take() {
                    cur.cancel.store(true, Ordering::Release);
                }
                self.cancel_deferred_cancels();
            }
        }
        self.pending_source_error = None;
    }

    /// Schedule a fading-out source to be cancelled once its fade has finished
    /// (the fade length plus a small guard so the mixer completes the fade).
    fn defer_cancel(&mut self, cancel: Arc<AtomicBool>, fade_ms: u32) {
        let deadline =
            Instant::now() + Duration::from_millis(u64::from(fade_ms)) + FADE_CANCEL_GUARD;
        self.deferred_cancels.push((deadline, cancel));
    }

    /// Cancel every deferred source whose fade deadline has passed.
    fn process_deferred_cancels(&mut self, now: Instant) {
        self.deferred_cancels.retain(|(deadline, cancel)| {
            if *deadline <= now {
                cancel.store(true, Ordering::Release);
                false
            } else {
                true
            }
        });
    }

    /// Cancel all deferred sources immediately and clear the queue (stop/shutdown).
    fn cancel_deferred_cancels(&mut self) {
        for (_, cancel) in self.deferred_cancels.drain(..) {
            cancel.store(true, Ordering::Release);
        }
    }

    // ------------------------------------------------------------------ sink swaps

    /// Capture the active voice before a sink change (route switch or output device
    /// change): remembers the position in the playlist runtime, cancels the old
    /// source immediately (no fade) and returns `(was_paused, playlist/track/position)`.
    /// The caller sends the new `SetRoute`/`SetDevice` command(s) and then calls
    /// [`Self::restart_voice_for_sink_change`].
    fn take_voice_for_sink_change(&mut self) -> (bool, Option<(PlaylistId, TrackId, u64)>) {
        let paused = self.playback.state == PlayState::Paused;
        let position_ms = self.current_position_ms();
        self.remember_current_position(position_ms);
        let resume = self.current.take().map(|cur| {
            cur.cancel.store(true, Ordering::Release);
            (cur.playlist_id, cur.track_id, position_ms)
        });
        // Sink changes drop every voice immediately, including any fade in flight.
        self.cancel_deferred_cancels();
        self.pending_source_error = None;
        (paused, resume)
    }

    /// Restart the voice captured by [`Self::take_voice_for_sink_change`] on the new
    /// sink at its captured position (paused stays paused, no crossfade, no
    /// `TrackEnded`). If the playlist/track vanished meanwhile, clear the playback
    /// track like a failed seek (playlist/scene binding kept).
    fn restart_voice_for_sink_change(
        &mut self,
        paused: bool,
        resume: Option<(PlaylistId, TrackId, u64)>,
    ) {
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

    /// Switch the main audio sink to `route`, restarting the active voice at its
    /// captured position (playing or paused) without touching playlist state.
    fn apply_audio_route(&mut self, route: AudioRoute) {
        let (paused, resume) = self.take_voice_for_sink_change();
        let _ = self.audio_cmd.send(AudioCommand::SetRoute(route));
        self.restart_voice_for_sink_change(paused, resume);
    }

    fn cmd_set_audio_route(&mut self, route: AudioRoute) {
        if route == self.settings.audio_route {
            return;
        }
        let old = self.settings.audio_route;
        self.settings.audio_route = route;
        self.dirty.settings = true;
        self.after_audio_route_changed(route);
        let source_name = self.settings.obs_source_name.clone();
        self.note_route_change_for_auto_sync(old, route, &source_name);
        self.reconcile_auto_sources();
    }

    fn after_audio_route_changed(&mut self, route: AudioRoute) {
        self.clear_setup_message();
        self.log("info", format!("Audio route: {}", audio_route_label(route)));
        self.apply_audio_route(route);
        self.warn_if_plugin_route_unhealthy(route);
    }

    fn cmd_set_obs_install_path(&mut self, path: Option<String>) {
        let normalized = normalize_obs_install_path(path);
        self.forward_obs_install_path(normalized);
    }

    fn forward_obs_install_path(&mut self, normalized: Option<String>) {
        match &normalized {
            Some(path) => self.log("info", format!("Checking OBS folder… ({path})")),
            None => self.log("info", "Clearing OBS folder…"),
        }
        self.send_install(InstallCommand::SetObsPath(normalized));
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
    /// active voice fades out over `ms` instead of the quick stop fade; its
    /// source keeps decoding until the fade ends.
    fn silence_voice(&mut self, crossfade_ms: Option<u32>) {
        let fade = match crossfade_ms {
            Some(ms) if ms > 0 => Some(ms),
            _ => None,
        };
        if let Some(cur) = self.current.take() {
            self.pending_source_error = None;
            match fade {
                Some(ms) => {
                    self.defer_cancel(cur.cancel, ms);
                    let _ = self
                        .audio_cmd
                        .send(AudioCommand::FadeOut { duration_ms: ms });
                }
                None => {
                    cur.cancel.store(true, Ordering::Release);
                    self.cancel_deferred_cancels();
                    let _ = self.audio_cmd.send(AudioCommand::Stop);
                }
            }
        } else if fade.is_none() {
            // Immediate stop (Stop command, shutdown) also cancels a fade in flight.
            self.cancel_deferred_cancels();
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

    /// Publish a user-facing notice as `Snapshot.notice` with a new monotonic sequence
    /// number (starts at 1) and log it at the matching level.
    fn set_notice(&mut self, level: NoticeLevel, message: impl Into<String>) {
        let seq = self.notice_seq;
        self.notice_seq = self.notice_seq.wrapping_add(1);
        let message = message.into();
        let log_level = match level {
            NoticeLevel::Success | NoticeLevel::Info => "info",
            NoticeLevel::Warning => "warn",
            NoticeLevel::Error => "error",
        };
        self.log(log_level, message.clone());
        let notice = Notice {
            seq,
            level,
            message,
        };
        self.recent_notices.push_back(notice.clone());
        while self.recent_notices.len() > MAX_RECENT_NOTICES {
            self.recent_notices.pop_front();
        }
        self.notice = Some(notice);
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

    /// Pause the active voice of `pid`. A normal voice is gated/faded as before.
    /// A voice still mid-crossfade (`Transition` pending, outgoing voice still
    /// fading) is replaced by a fresh paused voice at the incoming track's base
    /// offset instead: that cancels the outgoing source, drops the pending swap,
    /// resets `frames_played` (via `Play`) and keeps the incoming track silent
    /// behind the pause gate. Unpausing then continues from the base offset.
    fn pause_active_voice(&mut self, pid: PlaylistId) {
        let pending_swap = self
            .current
            .as_ref()
            .is_some_and(|cur| self.swap_pending_for(cur));
        if pending_swap {
            if let Some((track_id, position_ms)) = self
                .current
                .as_ref()
                .map(|cur| (cur.track_id, cur.base_offset_ms))
            {
                self.start_track(pid, track_id, position_ms, true, None);
            }
            return;
        }
        self.refresh_position();
        self.send_pause_voice();
        self.playback.state = PlayState::Paused;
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

    // ------------------------------------------------------------------ unavailable local files

    /// Local items of playlist `pid` whose file is missing on disk, as
    /// `(title, path)`. YouTube items and unknown track ids are ignored.
    fn unavailable_local_items(&self, pid: PlaylistId) -> Vec<(String, PathBuf)> {
        let Some(playlist) = self.playlist(pid) else {
            return Vec::new();
        };
        playlist
            .items
            .iter()
            .filter_map(|&id| {
                let track = self.library.track(id)?;
                match &track.source {
                    TrackSource::Local { path } if !path.is_file() => {
                        Some((track.title.clone(), path.clone()))
                    }
                    _ => None,
                }
            })
            .collect()
    }

    /// Report that `pid` yielded no playable track: a warning notice when local
    /// files are missing on disk, otherwise the existing plain log line.
    fn report_nothing_playable(&mut self, pid: PlaylistId) {
        let unavailable = self.unavailable_local_items(pid);
        let name = self.playlist_name(pid);
        if unavailable.is_empty() {
            self.log("warn", format!("Playlist \"{name}\" has nothing playable"));
        } else {
            self.set_notice(
                NoticeLevel::Warning,
                format!(
                    "Playlist \"{name}\" has nothing playable: {} not found on disk",
                    plural(unavailable.len(), "local file")
                ),
            );
        }
    }

    /// Log a warning when a playable track was picked but `pid` still contains
    /// unavailable local files (no toast, so advances do not spam notices).
    fn log_unavailable_in_playlist(&mut self, pid: PlaylistId) {
        let unavailable = self.unavailable_local_items(pid);
        if unavailable.is_empty() {
            return;
        }
        let name = self.playlist_name(pid);
        let count = unavailable.len();
        self.log(
            "warn",
            format!(
                "Skipped {} in playlist \"{name}\"",
                plural(count, "unavailable file")
            ),
        );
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
                self.log_unavailable_in_playlist(pid);
                self.start_track(pid, track_id, position_ms, false, crossfade_ms);
            }
            player::StartPlan::Silent => {
                self.silence_voice(crossfade_ms);
                self.set_silent(pid);
                if self.playlist(pid).is_some_and(|p| !p.items.is_empty()) {
                    self.report_nothing_playable(pid);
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
                self.log_unavailable_in_playlist(pid);
                let fade = self.track_fade_ms();
                self.start_track(pid, tid, 0, false, fade);
            }
            None => {
                self.stop_voice();
                self.set_silent(pid);
                self.report_nothing_playable(pid);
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
        // Only an unpaused `Transition` fade keeps the outgoing source alive; every
        // immediate replacement cancels it right away.
        let fade_ms = if paused {
            None
        } else {
            match crossfade_ms {
                Some(ms) if ms > 0 => Some(ms),
                _ => None,
            }
        };
        self.release_voice(fade_ms);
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
        let cancel = Arc::new(AtomicBool::new(false));
        let rx = source::spawn_stream_with_cancel(input, start_ms, src_tx, Arc::clone(&cancel));

        // Every `Play` or `Transition` sent opens a new engine-tracked voice and
        // carries the next monotonic token; the mixer assigns the same counter
        // in command order, so audio events can be matched back to `current`.
        self.next_voice_token = self.next_voice_token.wrapping_add(1);
        let voice_token = self.next_voice_token;

        if paused {
            // Set the pause gate before Play: the mixer keeps the gate across Play,
            // so the new voice starts frozen without playing a few milliseconds.
            let _ = self.audio_cmd.send(AudioCommand::SetPaused(true));
            let _ = self.audio_cmd.send(AudioCommand::Play { rx });
        } else {
            // Clear the gate (Stop / a finished voice / a device loss / SetDevice may
            // have left it set) before handing the mixer the new voice.
            let _ = self.audio_cmd.send(AudioCommand::SetPaused(false));
            match fade_ms {
                Some(ms) => {
                    let _ = self.audio_cmd.send(AudioCommand::Transition {
                        rx,
                        fade_out_ms: ms,
                        fade_in_ms: ms,
                    });
                }
                None => {
                    let _ = self.audio_cmd.send(AudioCommand::Play { rx });
                }
            }
        }

        self.current = Some(Current {
            playlist_id: pid,
            track_id,
            base_offset_ms: start_ms,
            generation,
            voice_token,
            cancel,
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
                    self.log(
                        "info",
                        format!("Updated group for {}", plural(changed, "track")),
                    );
                }
            }
            Command::SetGroupCollapsed { id, collapsed } => {
                if lib_logic::set_group_collapsed(&mut self.library, id, collapsed) {
                    self.dirty.library = true;
                }
            }

            // ----- Library preview -----
            Command::PreviewTrack(id) => self.cmd_preview_track(id),
            Command::StopPreview => self.cmd_stop_preview(),
            Command::SetPreviewVolume(v) => self.cmd_set_preview_volume(v),

            // ----- Playlists -----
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
            // Intercepted by `Engine::run` so the loop can exit after acking.
            Command::Shutdown { .. } => unreachable!("shutdown is handled in Engine::run"),
            Command::RefreshObsScenes => {
                let _ = self.obs_cmd.send(ObsCommand::RefreshScenes);
            }
            Command::SetupObsSource => {
                let route = self.settings.audio_route;
                let audio_tracks = self.settings.obs_source_audio_tracks.clone();
                let _ = self.obs_cmd.send(ObsCommand::SetupSource {
                    route,
                    audio_tracks: audio_tracks.clone(),
                });
                if self.obs.connected {
                    let attempt = self.note_track_attempt(route, &audio_tracks);
                    self.auto_sync.pending_tracks = Some(PendingTracksApply {
                        route,
                        tracks: audio_tracks,
                        at: Instant::now(),
                        attempt,
                        generation: None,
                    });
                }
                // The explicit click clears any manual-removal suppression (and a stale
                // auto-sync failure); a successful SetupResult reconciles fresh.
                self.set_auto_source_suppressed(false);
                self.clear_auto_source_error();
                self.log(
                    "info",
                    format!(
                        "Setting up OBS audio source ({})…",
                        audio_route_label(route)
                    ),
                );
            }
            Command::RemoveObsSource { route } => {
                let _ = self.obs_cmd.send(ObsCommand::RemoveSource { route });
                self.log(
                    "info",
                    format!("Removing OBS audio source ({})…", audio_route_label(route)),
                );
            }
            Command::ReconnectObs => {
                let cfg = self.build_obs_config();
                let _ = self.obs_cmd.send(ObsCommand::Connect(cfg));
                self.log("info", "Reconnecting to OBS…");
            }
            Command::SetAudioRoute(route) => self.cmd_set_audio_route(route),
            Command::SetObsInstallPath(path) => self.cmd_set_obs_install_path(path),
            Command::InstallOrUpdatePlugin => {
                self.log("info", "Installing or updating the OBS plugin…");
                self.send_install(InstallCommand::InstallOrUpdate);
            }
            Command::UninstallPlugin => {
                self.log("info", "Uninstalling the OBS plugin…");
                self.send_install(InstallCommand::Uninstall);
            }
            Command::RestartObsForPlugin => {
                self.log("info", "Restarting OBS for the plugin update…");
                self.send_install(InstallCommand::RestartObs);
            }

            // ----- Extras -----
            Command::InstallYtdlp => self.cmd_install_ytdlp(),
            Command::RequestCover(id) => self.cmd_request_cover(id),

            // ----- Themes -----
            Command::ImportCustomTheme { path } => self.cmd_import_custom_theme(path),
            Command::ReloadCustomThemes => self.cmd_reload_custom_themes(),
            Command::CreateCustomThemeTemplate => self.cmd_create_custom_theme_template(),
            Command::DeleteCustomTheme { id } => self.cmd_delete_custom_theme(id),
            Command::SaveCustomTheme { id, palette } => self.cmd_save_custom_theme(id, palette),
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

    /// Load (and cache) a track's cover on a worker thread. Tracks known missing or
    /// with a load in flight are skipped, as are unknown track ids. An already cached
    /// cover is re-emitted as `CoverLoaded` so the UI can re-acquire it after evicting
    /// its own bounded cache.
    fn cmd_request_cover(&mut self, id: TrackId) {
        if self.cover_missing.contains(&id) || self.cover_inflight.contains(&id) {
            return;
        }
        if let Some(cover) = self.covers.get(&id) {
            let _ = self.ev_tx.send(InternalEvent::CoverLoaded {
                track_id: id,
                cover: Some(Arc::clone(cover)),
            });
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
                // Every track gets a cover: when no real art is available the
                // deterministic showcase gradient is generated on demand (never
                // written to the on-disk cover cache).
                let cover = Some(Arc::new(
                    crate::covers::load_cover(&track, &cache_dir, COVER_SIZE).unwrap_or_else(
                        || crate::covers::showcase_cover_for_track(&track, COVER_SIZE),
                    ),
                ));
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
                self.set_notice(NoticeLevel::Success, message);
            }
            Err(e) => self.set_notice(NoticeLevel::Error, format!("Could not import theme: {e}")),
        }
    }

    fn cmd_reload_custom_themes(&mut self) {
        let (warnings, reset) = self.load_themes_into_state();
        let count = self.custom_themes.len();
        let mut message = format!("Reloaded {}", plural(count, "custom theme"));
        if warnings > 0 {
            message.push_str(&format!(
                " with {}; see the log",
                plural(warnings, "warning")
            ));
        }
        if let Some(old) = reset {
            message.push_str(&format!(
                "; selected theme \"{old}\" not found, reset to Graphite"
            ));
        }
        self.set_notice(NoticeLevel::Success, message);
    }

    fn cmd_create_custom_theme_template(&mut self) {
        match storage::create_custom_theme_template(&self.dir) {
            Ok(path) => {
                self.refresh_custom_themes();
                let message = format!(
                    "Created {} — edit the JSON, then press Reload",
                    path.display()
                );
                self.set_notice(NoticeLevel::Success, message);
            }
            Err(e) => self.set_notice(
                NoticeLevel::Error,
                format!("Could not create theme template: {e}"),
            ),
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
                self.set_notice(NoticeLevel::Success, message);
            }
            Err(e) => self.set_notice(NoticeLevel::Error, format!("Could not delete theme: {e}")),
        }
    }

    /// Save/update a user theme from the in-app theme maker, reload custom
    /// themes and select it (persisted via the settings save). On error the
    /// loaded custom themes and selected theme stay untouched.
    fn cmd_save_custom_theme(&mut self, id: String, palette: ThemePalette) {
        match storage::save_custom_theme(&self.dir, &id, &palette) {
            Ok(theme) => {
                let display = theme.palette.display_name(&theme.id);
                // Select the saved theme before reloading so the reconcile keeps it.
                // Only dirty settings when the selection actually changes: editing the
                // already-selected custom theme (or saving the same theme again) must not
                // rewrite settings.json.
                let previous = self.settings.theme.trim().to_ascii_lowercase();
                self.settings.theme = theme.id.clone();
                if previous != theme.id {
                    self.dirty.settings = true;
                }
                let (warnings, reset) = self.load_themes_into_state();
                let mut message = format!("Saved custom theme \"{display}\"");
                if warnings > 0 {
                    message.push_str(&format!(
                        " with {}; see the log",
                        plural(warnings, "warning")
                    ));
                }
                if let Some(old) = reset {
                    message.push_str(&format!(
                        "; selected theme \"{old}\" not found, reset to Graphite"
                    ));
                }
                self.set_notice(NoticeLevel::Success, message);
            }
            Err(e) => self.set_notice(NoticeLevel::Error, format!("Could not save theme: {e}")),
        }
    }

    /// Obs connection config for the worker. Uses the capture endpoint id discovered
    /// once at bootstrap (no COM enumeration on the engine thread).
    fn build_obs_config(&self) -> ObsConfig {
        ObsConfig {
            host: self.settings.obs_host.clone(),
            port: self.settings.obs_port,
            password: self.settings.obs_password.clone(),
            source_name: self.settings.obs_source_name.clone(),
            capture_device_id: self.capture_device_id.clone(),
        }
    }

    // ----- Library commands -----

    /// Scan local files/folders on a worker thread (`omm-import`); the scan comes back
    /// as `InternalEvent::LocalScanReady` and is applied on the engine thread.
    fn cmd_import_local_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let tx = self.ev_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("omm-import".into())
            .spawn(move || {
                let scan = lib_logic::scan_local_audio(&paths);
                let _ = tx.send(InternalEvent::LocalScanReady { scan });
            });
        if spawned.is_err() {
            self.set_notice(
                NoticeLevel::Error,
                "Could not start the local import worker",
            );
        }
    }

    fn handle_local_scan_ready(&mut self, scan: lib_logic::LocalScan) {
        let out = lib_logic::apply_local_scan(&mut self.library, &scan);
        if out.added > 0 {
            self.dirty.library = true;
        }
        let parts = import_skip_parts(&out);
        let skipped = out.skipped();
        let duplicate_only =
            out.added == 0 && out.duplicates > 0 && out.unsupported == 0 && out.not_files == 0;
        if out.added > 0 || skipped > 0 {
            let suffix = if parts.is_empty() {
                String::new()
            } else {
                format!(" (skipped {})", parts.join(", "))
            };
            let level = if out.added == 0 && !duplicate_only {
                "warn"
            } else {
                "info"
            };
            self.log(
                level,
                format!("Imported {}{}", plural(out.added, "track"), suffix),
            );
        }

        if out.added > 0 {
            let mut message = format!("Imported {}", plural(out.added, "track"));
            if skipped > 0 {
                message.push_str(&format!(" ({skipped} skipped: {})", parts.join(", ")));
            }
            self.set_notice(NoticeLevel::Success, message);
        } else if duplicate_only {
            self.set_notice(
                NoticeLevel::Info,
                format!(
                    "Already in library: {}",
                    plural(out.duplicates, "duplicate")
                ),
            );
        } else if skipped > 0 {
            let mut message = format!(
                "Could not import local files: {skipped} skipped ({})",
                parts.join(", ")
            );
            if !scan.skipped_examples.is_empty() {
                message.push_str("; ");
                message.push_str(&scan.skipped_examples.join("; "));
            }
            self.set_notice(NoticeLevel::Error, message);
        } else {
            self.set_notice(NoticeLevel::Info, "No supported audio files found");
        }
    }

    /// Apply probed durations to tracks that previously had none. The currently
    /// playing track's playback view is updated too.
    fn handle_local_durations(&mut self, updates: Vec<(TrackId, u64)>) {
        let playing_id = self.current.as_ref().map(|c| c.track_id);
        let mut updated = 0usize;
        for (id, duration_ms) in updates {
            if duration_ms == 0 {
                continue;
            }
            let Some(track) = self.library.track_mut(id) else {
                continue;
            };
            if track.duration_ms.is_some() {
                continue;
            }
            track.duration_ms = Some(duration_ms);
            updated += 1;
            if playing_id == Some(id) {
                self.playback.duration_ms = Some(duration_ms);
            }
        }
        if updated > 0 {
            self.dirty.library = true;
            self.log(
                "info",
                format!("Updated durations for {}", plural(updated, "local track")),
            );
        }
    }

    fn cmd_add_youtube_url(&mut self, url: String) {
        let url = url.trim().to_string();
        if url.is_empty() {
            self.set_notice(NoticeLevel::Warning, "YouTube URL is empty");
            return;
        }
        if self.library.has_youtube_url(&url) {
            self.set_notice(NoticeLevel::Info, format!("Already in library: {url}"));
            return;
        }
        if self.pending_jobs.values().any(|u| u == &url) {
            self.set_notice(NoticeLevel::Info, format!("Already resolving: {url}"));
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
                    self.set_notice(NoticeLevel::Info, format!("Already in library: {target}"));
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
                        self.set_notice(
                            NoticeLevel::Success,
                            format!("Added YouTube track \"{shown}\""),
                        );
                    }
                    None => self.set_notice(
                        NoticeLevel::Warning,
                        format!("YouTube URL could not be added: {target}"),
                    ),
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
                if added > 0 {
                    self.set_notice(
                        NoticeLevel::Success,
                        format!(
                            "Added {} from YouTube playlist \"{title}\"{suffix}",
                            plural(added, "track")
                        ),
                    );
                } else {
                    self.set_notice(
                        NoticeLevel::Info,
                        format!("No new tracks added from YouTube playlist \"{title}\"{suffix}"),
                    );
                }
            }
            Err(message) => {
                // Resolver problems become an error notice (full text) and a log line;
                // `playback.last_error` is reserved for playback failures.
                self.set_notice(
                    NoticeLevel::Error,
                    format!("YouTube resolve failed for {url}: {message}"),
                );
            }
        }
    }

    fn cmd_remove_track(&mut self, id: TrackId) {
        // A removed track that is currently being previewed stops the preview.
        let previewing = self
            .preview_current
            .as_ref()
            .is_some_and(|p| p.track_id == id)
            || self.preview.track_id == Some(id);
        if previewing {
            self.stop_preview_internal();
        }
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
                        "Removed {} for \"{}\"",
                        plural(removed, "cached cover file"),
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
            // A playlist may have become empty/non-empty: recheck which scenes need
            // the auto-managed source.
            self.reconcile_auto_sources();
        }
        let suffix = if affected > 0 {
            format!(" and from {}", plural(affected, "playlist"))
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
        self.set_notice(
            NoticeLevel::Success,
            format!("Created group \"{gname}\" with {}", plural(count, "track")),
        );
    }

    // ----- Playlist commands -----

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
                    self.pause_active_voice(id);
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
                format!("Added {} to playlist \"{name}\"", plural(added, "track")),
            );
            // The scene playlist has songs now: make sure its scene gets the source.
            self.reconcile_auto_sources();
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
        // A scene playlist may have just become empty: recheck auto-managed scenes.
        self.reconcile_auto_sources();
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
            Some(tid) => {
                self.log_unavailable_in_playlist(pid);
                self.start_track(pid, tid, 0, false, fade);
            }
            None => {
                self.stop_voice();
                self.set_silent(pid);
                self.report_nothing_playable(pid);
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
            Some(tid) => {
                self.log_unavailable_in_playlist(pid);
                self.start_track(pid, tid, 0, false, fade);
            }
            None => {
                self.set_silent(pid);
                self.report_nothing_playable(pid);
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
                self.pause_active_voice(pid);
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

    // ----- Library preview commands -----

    /// Tear down the preview mixer (best-effort `Shutdown`), clear the runtime
    /// preview state and reset the preview view to Stopped/empty. Returns true
    /// when a preview was active (so callers can decide whether to log).
    fn stop_preview_internal(&mut self) -> bool {
        let was_active = self.preview_current.is_some()
            || self.preview.state != PlayState::Stopped
            || self.preview.track_id.is_some();
        if let Some(tx) = self.preview_audio.take() {
            let _ = tx.send(AudioCommand::Shutdown);
        }
        if let Some(cur) = self.preview_current.take() {
            cur.cancel.store(true, Ordering::Release);
        }
        self.preview = PreviewView::default();
        was_active
    }

    /// Return the sender to the preview mixer, spawning an independent preview
    /// audio worker (and its event pump) on first use. Never called at bootstrap.
    /// Tests inject a channel through `preview_audio_inject` instead.
    fn ensure_preview_audio(&mut self) -> Option<Sender<AudioCommand>> {
        if let Some(tx) = &self.preview_audio {
            return Some(tx.clone());
        }
        // Each fresh preview mixer gets a new session id; queued events from an
        // older mixer (which may reuse the same voice-token numbers) are ignored.
        let session = self.preview_audio_session.wrapping_add(1);
        let tx = if let Some(inject) = &self.preview_audio_inject {
            inject.clone()
        } else {
            let AudioHandle { cmd_tx, events, .. } = audio::spawn();
            let ev_tx = self.ev_tx.clone();
            let spawned = std::thread::Builder::new()
                .name("omm-preview-ev".into())
                .spawn(move || {
                    while let Ok(event) = events.recv() {
                        if ev_tx
                            .send(InternalEvent::PreviewAudio { session, event })
                            .is_err()
                        {
                            break;
                        }
                    }
                });
            if spawned.is_err() {
                let _ = cmd_tx.send(AudioCommand::Shutdown);
                self.set_notice(
                    NoticeLevel::Warning,
                    "Preview unavailable: could not start the preview audio worker",
                );
                return None;
            }
            cmd_tx
        };
        self.preview_audio_session = session;
        self.preview_audio = Some(tx.clone());
        // A fresh preview mixer starts its voice token counter at 0; mirror that.
        self.next_preview_voice_token = 0;
        Some(tx)
    }

    fn cmd_preview_track(&mut self, id: TrackId) {
        let Some(track) = self.library.track(id).cloned() else {
            self.stop_preview_internal();
            self.set_notice(NoticeLevel::Warning, "Track is no longer in the library");
            return;
        };
        // Local files must still exist on disk before spawning any audio/decoder.
        if let TrackSource::Local { path } = &track.source {
            if !path.is_file() {
                self.stop_preview_internal();
                self.set_notice(
                    NoticeLevel::Warning,
                    format!(
                        "\"{}\" is unavailable: file not found on disk ({})",
                        track.title,
                        path.display()
                    ),
                );
                return;
            }
        }
        let input = match &track.source {
            TrackSource::Local { path } => StreamInput::File { path: path.clone() },
            TrackSource::Youtube { url } => StreamInput::Youtube {
                url: url.clone(),
                ytdlp: self.settings.ytdlp_path.clone(),
            },
        };
        // A new preview replaces any active one: cancel the old source promptly
        // before spawning the replacement.
        if let Some(old) = self.preview_current.take() {
            old.cancel.store(true, Ordering::Release);
        }
        let Some(audio_tx) = self.ensure_preview_audio() else {
            self.stop_preview_internal();
            return;
        };

        self.next_preview_generation = self.next_preview_generation.wrapping_add(1);
        let generation = self.next_preview_generation;
        let (src_tx, src_rx) = crossbeam_channel::unbounded::<SourceEvent>();
        let ev_tx = self.ev_tx.clone();
        let pump = std::thread::Builder::new()
            .name("omm-preview-src-ev".into())
            .spawn(move || {
                while let Ok(event) = src_rx.recv() {
                    if ev_tx
                        .send(InternalEvent::PreviewSource { generation, event })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        if let Err(err) = pump {
            self.stop_preview_internal();
            self.set_notice(
                NoticeLevel::Warning,
                format!(
                    "Preview failed for \"{}\": could not start the preview worker: {err}",
                    track.title
                ),
            );
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let rx = source::spawn_stream_with_cancel(input, 0, src_tx, Arc::clone(&cancel));

        // One `Play` per preview start: mirrors the preview mixer's voice counter.
        self.next_preview_voice_token = self.next_preview_voice_token.wrapping_add(1);
        let voice_token = self.next_preview_voice_token;
        let _ = audio_tx.send(AudioCommand::SetDevice(
            self.settings.preview_device.clone(),
        ));
        let _ = audio_tx.send(AudioCommand::SetVolume(self.settings.preview_volume));
        let _ = audio_tx.send(AudioCommand::SetPaused(false));
        let _ = audio_tx.send(AudioCommand::Play { rx });

        self.preview_current = Some(PreviewCurrent {
            track_id: id,
            generation,
            voice_token,
            cancel,
        });
        self.preview = PreviewView {
            track_id: Some(id),
            title: track.title.clone(),
            state: PlayState::Playing,
        };
        self.log("info", format!("Previewing: \"{}\"", track.title));
    }

    fn cmd_stop_preview(&mut self) {
        if self.stop_preview_internal() {
            self.log("info", "Preview stopped");
        }
    }

    fn cmd_set_preview_volume(&mut self, v: f32) {
        if !v.is_finite() {
            return;
        }
        let vol = v.clamp(0.0, 1.0);
        if let Some(tx) = &self.preview_audio {
            let _ = tx.send(AudioCommand::SetVolume(vol));
        }
        if (self.settings.preview_volume - vol).abs() > f32::EPSILON {
            self.settings.preview_volume = vol;
            self.dirty.settings = true;
        }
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
        let route_changed = old.audio_route != new.audio_route;
        let tracks_changed = old.obs_source_audio_tracks != new.obs_source_audio_tracks;
        let auto_manage_changed = old.auto_manage_obs_source != new.auto_manage_obs_source;
        let excluded_changed = old.source_excluded_scenes != new.source_excluded_scenes;
        // The OBS folder is validated by the installer worker; never persist the raw
        // candidate here. Keep our value and forward it; `PathAccepted` persists it.
        let install_path_candidate = if old.obs_install_path != new.obs_install_path {
            let candidate = new.obs_install_path.clone();
            new.obs_install_path = old.obs_install_path.clone();
            Some(candidate)
        } else {
            None
        };
        if device_changed {
            // Choosing a device (including Windows default = None) is an explicit
            // user choice that must persist across restarts.
            new.output_device_selected = true;
        } else {
            // A settings echo or unrelated edit must not change the explicit flag.
            new.output_device_selected = old.output_device_selected;
        }
        let volume_changed = (old.volume - new.volume).abs() > f32::EPSILON;
        let preview_device_changed = old.preview_device != new.preview_device;
        let preview_volume_changed = (old.preview_volume - new.preview_volume).abs() > f32::EPSILON;
        if !device_changed {
            // The friendly name is engine-derived (device id → name); keep ours.
            new.output_device_name = old.output_device_name.clone();
        }
        if !preview_device_changed {
            // Same for the preview endpoint's friendly name.
            new.preview_device_name = old.preview_device_name.clone();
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
        if preview_volume_changed {
            if let Some(tx) = &self.preview_audio {
                let _ = tx.send(AudioCommand::SetVolume(self.settings.preview_volume));
            }
        }
        if preview_device_changed {
            // The preview must restart on the new endpoint: stop/shut it down now
            // (the next `PreviewTrack` spawns a fresh preview renderer).
            self.stop_preview_internal();
            let shown = if self.settings.preview_device_name.is_empty() {
                "system default".to_string()
            } else {
                self.settings.preview_device_name.clone()
            };
            self.log("info", format!("Preview output device: {shown}"));
        }
        if device_changed || route_changed {
            // On the OBS plugin route a device-only change only updates the cable
            // endpoint remembered by the mixer (`SetDevice` leaves the active plugin
            // voice untouched), so the voice must not be taken/restarted there.
            let device_only_on_plugin = device_changed
                && !route_changed
                && self.settings.audio_route == AudioRoute::ObsPlugin;
            let restart_voice = !device_only_on_plugin;
            let (paused, resume) = if restart_voice {
                // `SetDevice`/`SetRoute` on the cable route (or a route switch) drop
                // an active voice silently (no `TrackEnded`) and clear the pause
                // gate, so forget the voice here and remember what to resume.
                self.take_voice_for_sink_change()
            } else {
                (false, None)
            };

            if device_changed {
                let _ = self
                    .audio_cmd
                    .send(AudioCommand::SetDevice(self.settings.output_device.clone()));
                // Resolve the new endpoint's friendly name off the engine thread; the
                // result arrives as `InternalEvent::OutputDeviceResolved` and is applied
                // only if the selection has not changed again.
                let device_id = self.settings.output_device.clone();
                let tx = self.ev_tx.clone();
                let spawned = std::thread::Builder::new()
                    .name("omm-devices".into())
                    .spawn(move || {
                        let name = match audio::list_output_devices() {
                            Ok(devices) => match device_id.as_deref() {
                                Some(id) => {
                                    devices.iter().find(|d| d.id == id).map(|d| d.name.clone())
                                }
                                None => devices
                                    .iter()
                                    .find(|d| d.is_default)
                                    .map(|d| d.name.clone()),
                            },
                            Err(_) => None,
                        };
                        let _ = tx.send(InternalEvent::OutputDeviceResolved { device_id, name });
                    });
                if spawned.is_err() {
                    self.log("warn", "Could not start the audio device lookup");
                }
                let shown = if self.settings.output_device_name.is_empty() {
                    "system default".to_string()
                } else {
                    self.settings.output_device_name.clone()
                };
                self.log("info", format!("Audio output device: {shown}"));
            }

            if route_changed {
                let route = self.settings.audio_route;
                self.clear_setup_message();
                let _ = self.audio_cmd.send(AudioCommand::SetRoute(route));
                self.log("info", format!("Audio route: {}", audio_route_label(route)));
            }

            if restart_voice {
                // Keep the music going on the new endpoint/route: restart the same
                // track at the same offset (still paused if it was paused). A failed
                // open will report DeviceError and be handled as a stop, never a retry
                // loop.
                self.restart_voice_for_sink_change(paused, resume);
            }
        }
        if route_changed {
            let route = self.settings.audio_route;
            self.warn_if_plugin_route_unhealthy(route);
        }
        if let Some(candidate) = install_path_candidate {
            self.forward_obs_install_path(candidate);
        }
        if obs_changed {
            let cfg = self.build_obs_config();
            let _ = self.obs_cmd.send(ObsCommand::Connect(cfg));
            self.log("info", "OBS connection settings changed; reconnecting");
        }
        // --- automatic OBS source management / two-way audio tracks ---
        if route_changed {
            let old_route = old.audio_route;
            let new_route = self.settings.audio_route;
            self.note_route_change_for_auto_sync(old_route, new_route, &old.obs_source_name);
        }
        let source_name_changed = old.obs_source_name != self.settings.obs_source_name;
        if source_name_changed {
            self.note_source_name_change_for_auto_sync(&old.obs_source_name);
        }
        if tracks_changed {
            // A new selection starts a fresh retry budget and must reach OBS (a sync
            // carries it when auto management is on; otherwise a direct apply).
            self.auto_sync.track_attempts = None;
            self.auto_sync.tracks_apply_failed = None;
            self.auto_sync.last_track_error = None;
        }
        if auto_manage_changed {
            // Re-enabling later sends a fresh sync; toggling also clears suppression,
            // the auto-source error and any in-flight sync state.
            self.auto_sync.last_signature = None;
            self.auto_sync.track_attempts = None;
            self.auto_sync.tracks_apply_failed = None;
            self.auto_sync.last_track_error = None;
            self.set_auto_source_suppressed(false);
            self.clear_auto_source_error();
            self.invalidate_sync_requests();
        }
        if route_changed
            || source_name_changed
            || tracks_changed
            || auto_manage_changed
            || excluded_changed
        {
            self.reconcile_auto_sources();
        }
    }

    // ------------------------------------------------------------------ internal events

    fn handle_internal(&mut self, ev: InternalEvent) -> bool {
        match ev {
            InternalEvent::Audio(e) => {
                self.handle_audio_event(e);
                true
            }
            InternalEvent::Source { generation, event } => {
                self.handle_source_event(generation, event)
            }
            InternalEvent::PreviewAudio { session, event } => {
                session == self.preview_audio_session && self.handle_preview_audio_event(event)
            }
            InternalEvent::PreviewSource { generation, event } => {
                self.handle_preview_source_event(generation, event)
            }
            InternalEvent::Obs(e) => self.handle_obs_event(e),
            InternalEvent::Plugin(ev) => self.handle_plugin_event(ev),
            InternalEvent::PluginInstall(ev) => {
                self.handle_install_event(ev);
                true
            }
            InternalEvent::YoutubeResolved { url, result } => {
                self.handle_youtube_resolved(url, result);
                true
            }
            InternalEvent::YtdlpInstalled { result } => {
                self.handle_ytdlp_installed(result);
                true
            }
            InternalEvent::CoverLoaded { track_id, cover } => {
                self.handle_cover_loaded(track_id, cover);
                true
            }
            InternalEvent::LocalScanReady { scan } => {
                self.handle_local_scan_ready(scan);
                true
            }
            InternalEvent::LocalDurations { updates } => {
                if updates.is_empty() {
                    false
                } else {
                    self.handle_local_durations(updates);
                    true
                }
            }
            InternalEvent::OutputDeviceResolved { device_id, name } => {
                self.handle_output_device_resolved(device_id, name);
                true
            }
        }
    }

    /// Apply a worker-resolved friendly name for the output endpoint. Ignored when the
    /// selection changed again while the lookup ran or when enumeration failed.
    fn handle_output_device_resolved(&mut self, device_id: Option<String>, name: Option<String>) {
        if self.settings.output_device != device_id {
            return;
        }
        let Some(name) = name else {
            return;
        };
        if self.settings.output_device_name != name {
            self.settings.output_device_name = name.clone();
            self.dirty.settings = true;
            self.log("info", format!("Audio output device: {name}"));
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
            AudioEvent::TrackEnded { voice_token } => self.handle_track_ended(voice_token),
            AudioEvent::DeviceStarted { name } => {
                self.audio.device_name = name.clone();
                self.audio.device_ok = true;
                self.audio.message = None;
                self.log("info", format!("Audio output started: {name}"));
            }
            AudioEvent::DeviceError {
                message,
                voice_token,
            } => {
                self.audio.device_ok = false;
                self.audio.message = Some(message.clone());
                self.log("error", format!("Audio device error: {message}"));
                // A device loss also ends the active voice: the mixer emits
                // DeviceError and, if a voice was active, exactly one TrackEnded
                // right after (and then goes idle). Treat that as a stop — not a
                // track failure and not a reason to retry Play here — but only
                // when the error belongs to the voice the engine currently
                // tracks. A stale error (a newer Play/Transition already started
                // another voice) must not touch `current`/playback; its
                // DeviceStarted/next track events will settle state.
                let matches_current = self
                    .current
                    .as_ref()
                    .is_some_and(|cur| Some(cur.voice_token) == voice_token);
                if matches_current {
                    if let Some(cur) = self.current.take() {
                        cur.cancel.store(true, Ordering::Release);
                    }
                    self.cancel_deferred_cancels();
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

    /// Handle an event from the independent preview mixer. Only the current
    /// preview voice's token is acted on; `DeviceStarted` and initial
    /// `DeviceError` chatter (`voice_token: None` / stale tokens) are ignored and
    /// never touch the main audio view or playback.
    fn handle_preview_audio_event(&mut self, ev: AudioEvent) -> bool {
        match ev {
            AudioEvent::TrackEnded { voice_token } => {
                let is_current = self
                    .preview_current
                    .as_ref()
                    .is_some_and(|p| p.voice_token == voice_token);
                if !is_current {
                    return false;
                }
                let title = self.preview.title.clone();
                self.stop_preview_internal();
                self.log("info", format!("Preview finished: \"{title}\""));
                true
            }
            AudioEvent::DeviceError {
                message,
                voice_token,
            } => {
                let Some(voice_token) = voice_token else {
                    return false; // initial default-device chatter: ignore
                };
                let is_current = self
                    .preview_current
                    .as_ref()
                    .is_some_and(|p| p.voice_token == voice_token);
                if !is_current {
                    return false;
                }
                self.stop_preview_internal();
                self.set_notice(
                    NoticeLevel::Warning,
                    format!("Preview unavailable: {message}"),
                );
                true
            }
            AudioEvent::DeviceStarted { .. } => {
                // Never changes the main audio view; the preview mixer opening the
                // default device before commands are sent is normal chatter.
                false
            }
        }
    }

    /// Handle a failure from the preview decoder; only the current preview
    /// source generation counts.
    fn handle_preview_source_event(&mut self, generation: u64, event: SourceEvent) -> bool {
        match event {
            SourceEvent::Failed { message } => {
                let is_current = self
                    .preview_current
                    .as_ref()
                    .is_some_and(|p| p.generation == generation);
                if !is_current {
                    return false;
                }
                let title = self.preview.title.clone();
                self.stop_preview_internal();
                self.set_notice(
                    NoticeLevel::Warning,
                    format!("Preview failed for \"{title}\": {message}"),
                );
                true
            }
        }
    }

    fn handle_source_event(&mut self, generation: u64, event: SourceEvent) -> bool {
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
                    true
                } else {
                    false
                }
            }
        }
    }

    fn handle_track_ended(&mut self, voice_token: u64) {
        // No active voice (a `Stop` fade finished, a duplicate, or a late event)
        // or a stale end from a voice that was already replaced: ignore it.
        let is_current = self
            .current
            .as_ref()
            .is_some_and(|cur| cur.voice_token == voice_token);
        if !is_current {
            return;
        }
        let Some(cur) = self.current.take() else {
            return;
        };
        cur.cancel.store(true, Ordering::Release);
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
        self.playback.last_error = Some(message.clone());
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        // Bounded retries: once every playable item has failed in a row, stop.
        let limit = (self.playable_count(pid).max(1)) as u32;
        if self.consecutive_failures >= limit {
            self.set_silent(pid);
            self.set_notice(
                NoticeLevel::Error,
                format!(
                    "All tracks failed in playlist \"{}\" ({})",
                    self.playlist_name(pid),
                    plural(
                        usize::try_from(limit).unwrap_or(usize::MAX),
                        "consecutive failure"
                    )
                ),
            );
            return;
        }
        self.set_notice(
            NoticeLevel::Warning,
            format!("Playback failed: \"{title}\": {message}"),
        );
        // Try the next track (missing local files are skipped at pick time). Failure
        // skips start immediately (`None`: no track fade), so a broken source does
        // not wait behind a fade-in.
        match self.pick_next_in(pid) {
            Some(tid) => {
                self.log_unavailable_in_playlist(pid);
                self.start_track(pid, tid, 0, false, None);
            }
            None => {
                self.set_silent(pid);
                self.report_nothing_playable(pid);
            }
        }
    }

    /// Clears the last OBS setup/removal result message and resets `setup_ok`
    /// to its neutral `true` state.
    fn clear_setup_message(&mut self) {
        self.obs.setup_message = None;
        self.obs.setup_ok = true;
    }

    /// Returns `true` when the event changed snapshot-visible state (the engine loop
    /// publishes a new snapshot only then).
    fn handle_obs_event(&mut self, ev: ObsEvent) -> bool {
        match ev {
            ObsEvent::Connected { version } => {
                self.obs.connected = true;
                self.obs.version = version.clone();
                self.obs.error = None;
                self.clear_setup_message();
                // Fresh OBS session: presence, track confirmation, sync signature and
                // generation start over (pending cleanup is kept so it still runs
                // after a reconnect). Re-establish the source watch explicitly.
                self.invalidate_sync_requests();
                self.obs.source_presence = ObsSourcePresence::default();
                self.auto_sync.last_signature = None;
                self.auto_sync.pending_tracks = None;
                self.auto_sync.confirmed_tracks = None;
                self.auto_sync.track_attempts = None;
                self.auto_sync.tracks_apply_failed = None;
                self.auto_sync.last_track_error = None;
                self.set_auto_source_suppressed(false);
                self.clear_auto_source_error();
                let route = self.settings.audio_route;
                let _ = self.obs_cmd.send(ObsCommand::WatchSource { route });
                self.log("info", format!("Connected to OBS (WebSocket {version})"));
                self.sync_install_context();
                self.reconcile_auto_sources();
                true
            }
            ObsEvent::Disconnected { reason } => {
                // While OBS is unreachable the worker retries with backoff and
                // reports the same failed attempt again and again. Only log /
                // surface the reason on a real transition (was connected) or when
                // the reason itself changes, so retries never spam the log.
                let was_connected = self.obs.connected;
                let reason_changed = self.obs.error.as_deref() != Some(reason.as_str());
                let visible_change = was_connected
                    || reason_changed
                    || !self.obs.scenes.is_empty()
                    || self.obs.current_scene.is_some()
                    || self.obs.streaming
                    || self.obs.recording
                    || self.obs.source_presence != ObsSourcePresence::default()
                    || self.obs.auto_source_error.is_some()
                    || self.auto_sync.suppressed;
                self.obs.connected = false;
                // Drop the stale scene view so the Scenes panel does not show
                // old cards or a false LIVE scene while disconnected.
                self.obs.scenes.clear();
                self.obs.current_scene = None;
                self.clear_setup_message();
                self.obs.streaming = false;
                self.obs.recording = false;
                self.obs.source_presence = ObsSourcePresence::default();
                self.invalidate_sync_requests();
                self.auto_sync.last_signature = None;
                self.auto_sync.pending_tracks = None;
                self.auto_sync.confirmed_tracks = None;
                self.auto_sync.track_attempts = None;
                self.auto_sync.tracks_apply_failed = None;
                self.auto_sync.last_track_error = None;
                self.set_auto_source_suppressed(false);
                self.clear_auto_source_error();
                if was_connected || reason_changed {
                    self.obs.error = Some(reason.clone());
                    // Keep playing and keep `live_scene`: a reconnect that reports
                    // the same program scene must not restart or stop playback.
                    self.log("warn", format!("OBS disconnected: {reason}"));
                }
                self.sync_install_context();
                visible_change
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
                self.sort_presence_scenes();
                self.reconcile_auto_sources();
                true
            }
            ObsEvent::CurrentScene { scene } => {
                // A scene can be reported before any scene list contains it.
                self.ensure_scene_playlist(&scene);
                self.obs.current_scene = Some(scene.clone());
                if self.live_scene.as_deref() != Some(scene.as_str()) {
                    self.activate_scene(scene);
                }
                self.reconcile_auto_sources();
                true
            }
            ObsEvent::SetupResult { ok, message } => {
                // Manual setup applies the current tracks too; the pending gate ends.
                self.auto_sync.pending_tracks = None;
                self.set_auto_source_suppressed(false);
                self.obs.setup_message = Some(message.clone());
                self.obs.setup_ok = ok;
                if ok {
                    self.clear_auto_source_error();
                    self.auto_sync.last_signature = None;
                    self.log("info", format!("OBS setup: {message}"));
                } else {
                    self.log("warn", format!("OBS setup failed: {message}"));
                }
                self.set_notice(
                    if ok {
                        NoticeLevel::Success
                    } else {
                        NoticeLevel::Warning
                    },
                    message,
                );
                if ok {
                    // A successful manual setup clears any manual-removal suppression
                    // and resumes automatic management on the next trigger.
                    self.reconcile_auto_sources();
                }
                true
            }
            ObsEvent::SourceRemoved {
                ok,
                changed,
                message,
            } => {
                self.obs.setup_message = Some(message.clone());
                self.obs.setup_ok = ok;
                if ok {
                    self.log("info", format!("OBS source removal: {message}"));
                } else {
                    self.log("warn", format!("OBS source removal: {message}"));
                }
                // No-ops (ok but nothing changed) are informational, never a
                // green success toast.
                let level = if !ok {
                    NoticeLevel::Warning
                } else if changed {
                    NoticeLevel::Success
                } else {
                    NoticeLevel::Info
                };
                self.set_notice(level, message);
                if ok {
                    // A successful manual removal suppresses automatic management
                    // (no re-add/cleanup via presence polls) until an explicit setup,
                    // route change, auto-manage toggle or disconnect.
                    self.set_auto_source_suppressed(true);
                    self.invalidate_sync_requests();
                }
                self.auto_sync.last_signature = None;
                true
            }
            ObsEvent::AutoSourcesSynced {
                generation,
                route,
                ok,
                changed: _,
                added_scenes,
                removed_scenes: _,
                cleanup_failed,
                message,
            } => {
                if generation != self.auto_sync.sync_generation {
                    return false; // stale / superseded result
                }
                let sent_cleanup = std::mem::take(&mut self.auto_sync.sent_cleanup);
                if self
                    .auto_sync
                    .pending_tracks
                    .as_ref()
                    .is_some_and(|pending| {
                        pending.route == route && pending.generation == Some(generation)
                    })
                {
                    self.auto_sync.pending_tracks = None;
                    self.auto_sync.track_attempts = None;
                }
                if ok {
                    if route == self.settings.audio_route {
                        // The cleanup entries carried by this request are confirmed.
                        self.auto_sync
                            .cleanup_pending
                            .retain(|source| !sent_cleanup.iter().any(|done| done == source));
                        // Tracks carried by a successful sync were applied to the
                        // ensured source.
                        if let Some(signature) = self.auto_sync.last_signature.as_ref() {
                            if signature.route == route {
                                self.auto_sync.confirmed_tracks =
                                    Some((route, signature.audio_tracks.clone()));
                                self.auto_sync.track_attempts = None;
                                self.auto_sync.tracks_apply_failed = None;
                                self.auto_sync.last_track_error = None;
                            }
                        }
                        self.clear_auto_source_error();
                        // Optimistically record the newly added scenes as present so the
                        // next poll confirms an already-accounted state (no echo sync).
                        if !added_scenes.is_empty() {
                            let presence = &mut self.obs.source_presence;
                            presence.source_found = true;
                            for scene in &added_scenes {
                                if !presence.present_scenes.iter().any(|known| known == scene) {
                                    presence.present_scenes.push(scene.clone());
                                }
                            }
                            self.sort_presence_scenes();
                        }
                        if self.settings.auto_manage_obs_source
                            && self.obs.connected
                            && !self.obs.scenes.is_empty()
                        {
                            let fresh = self.auto_sync_signature();
                            self.auto_sync.last_signature = Some(fresh);
                        }
                    }
                    self.log("info", format!("OBS source auto-sync: {message}"));
                    if route == self.settings.audio_route {
                        self.maybe_start_after_auto_source(&added_scenes);
                    }
                } else {
                    // Keep the attempted signature: repeated triggers with identical
                    // inputs do not resend; a changed input (scenes, tracks, plugin
                    // readiness) retries automatically. Pending cleanup failures keep
                    // their entries and retry on the next trigger instead.
                    self.log("warn", format!("OBS source auto-sync: {message}"));
                    if cleanup_failed {
                        self.auto_sync.last_signature = None;
                    }
                    self.set_auto_source_error(message);
                }
                true
            }
            ObsEvent::SourceTracksApplied {
                ok,
                route,
                audio_tracks,
                source_found,
                message,
            } => {
                let matches_pending =
                    self.auto_sync
                        .pending_tracks
                        .as_ref()
                        .is_some_and(|pending| {
                            pending.route == route
                                && pending.tracks == audio_tracks
                                && pending.generation.is_none()
                        });
                if !matches_pending {
                    return false; // stale/superseded result: never clear newer pending
                }
                let Some(pending) = self.auto_sync.pending_tracks.take() else {
                    return false;
                };
                if ok {
                    if source_found {
                        self.auto_sync.confirmed_tracks = Some((route, audio_tracks.clone()));
                        self.auto_sync.track_attempts = None;
                        self.auto_sync.tracks_apply_failed = None;
                        self.auto_sync.last_track_error = None;
                    } else {
                        // Missing source: ok no-op, selection stays unconfirmed and is
                        // applied when the source appears (first poll with found=true).
                        self.auto_sync.track_attempts = None;
                    }
                    self.log("info", format!("OBS audio tracks: {message}"));
                } else {
                    let attempts = self
                        .track_attempt_count(route, &pending.tracks)
                        .max(pending.attempt);
                    self.warn_track_error(format!("Could not set OBS audio tracks: {message}"));
                    if attempts < TRACK_APPLY_MAX_ATTEMPTS {
                        self.log(
                            "warn",
                            format!("OBS audio track update failed; retrying: {message}"),
                        );
                        self.auto_sync.last_signature = None;
                        self.reconcile_auto_sources();
                    } else {
                        self.log("warn", format!("OBS audio track update failed: {message}"));
                        self.auto_sync.tracks_apply_failed = Some((route, pending.tracks));
                    }
                }
                true
            }
            ObsEvent::SourceObserved {
                route,
                source_found,
                present_scenes,
                disabled_scenes,
                audio_tracks,
            } => {
                if route != self.settings.audio_route {
                    return false; // observation from the route we just left
                }
                let presence = ObsSourcePresence {
                    source_found,
                    present_scenes,
                    disabled_scenes,
                };
                let presence_changed = self.obs.source_presence != presence;
                if presence_changed {
                    self.obs.source_presence = presence;
                }
                let mut snapshot_changed = presence_changed;
                // Two-way track sync. First apply/confirm the saved selection before
                // adopting anything OBS reports; then adopt OBS-side changes.
                if !self.auto_sync.suppressed && source_found {
                    if let Some(tracks) = audio_tracks {
                        let pending_apply = self
                            .auto_sync
                            .pending_tracks
                            .as_ref()
                            .is_some_and(|pending| pending.route == route);
                        if !pending_apply {
                            let desired = self.settings.obs_source_audio_tracks.clone();
                            let confirmed = self.auto_sync.confirmed_tracks.as_ref()
                                == Some(&(route, desired.clone()));
                            let failed = self.auto_sync.tracks_apply_failed.as_ref()
                                == Some(&(route, desired.clone()));
                            if tracks == desired {
                                if !confirmed || failed {
                                    self.auto_sync.confirmed_tracks = Some((route, desired));
                                    self.auto_sync.track_attempts = None;
                                    self.auto_sync.tracks_apply_failed = None;
                                    self.auto_sync.last_track_error = None;
                                }
                            } else if failed {
                                // The selection exhausted its retries: revert to the
                                // observed OBS value (one edition, saved normally).
                                let label = audio_tracks_label(&tracks);
                                self.settings.obs_source_audio_tracks = tracks.clone();
                                self.dirty.settings = true;
                                self.auto_sync.confirmed_tracks = Some((route, tracks.clone()));
                                self.auto_sync.track_attempts = None;
                                self.auto_sync.tracks_apply_failed = None;
                                self.auto_sync.last_track_error = None;
                                if let Some(signature) = self.auto_sync.last_signature.as_mut() {
                                    if signature.route == route {
                                        signature.audio_tracks = tracks;
                                    }
                                }
                                self.log(
                                    "info",
                                    format!("OBS audio tracks changed in OBS \u{2014} now {label}"),
                                );
                                snapshot_changed = true;
                            } else if !confirmed {
                                // Saved selection is not confirmed yet (e.g. the source
                                // was absent when it was first applied): apply it now
                                // BEFORE adopting OBS's current tracks.
                                self.ensure_tracks_applied();
                            } else {
                                // Confirmed selection changed in OBS: adopt it.
                                let label = audio_tracks_label(&tracks);
                                self.settings.obs_source_audio_tracks = tracks.clone();
                                self.dirty.settings = true;
                                self.auto_sync.confirmed_tracks = Some((route, tracks.clone()));
                                self.auto_sync.track_attempts = None;
                                self.auto_sync.tracks_apply_failed = None;
                                self.auto_sync.last_track_error = None;
                                if let Some(signature) = self.auto_sync.last_signature.as_mut() {
                                    if signature.route == route {
                                        signature.audio_tracks = tracks;
                                    }
                                }
                                self.log(
                                    "info",
                                    format!("OBS audio tracks changed in OBS \u{2014} now {label}"),
                                );
                                snapshot_changed = true;
                            }
                        }
                    }
                }
                if presence_changed {
                    // A scene may now be missing the source (e.g. removed in OBS):
                    // the missing-target signature changes and re-syncs it.
                    self.reconcile_auto_sources();
                }
                snapshot_changed
            }
            ObsEvent::Activity {
                streaming,
                recording,
            } => {
                let was_streaming = self.obs.streaming;
                let was_recording = self.obs.recording;
                self.obs.streaming = streaming;
                self.obs.recording = recording;
                if streaming != was_streaming {
                    self.log(
                        "info",
                        if streaming {
                            "OBS started streaming"
                        } else {
                            "OBS stopped streaming"
                        },
                    );
                }
                if recording != was_recording {
                    self.log(
                        "info",
                        if recording {
                            "OBS started recording"
                        } else {
                            "OBS stopped recording"
                        },
                    );
                }
                if streaming != was_streaming || recording != was_recording {
                    self.sync_install_context();
                    true
                } else {
                    false
                }
            }
            ObsEvent::Log { message } => {
                self.log("info", message);
                true
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Stop any source still decoding for a fade.
        self.cancel_deferred_cancels();
        // Ensure no preview audio worker/device lingers when the engine goes away.
        self.stop_preview_internal();
        if let Some(link) = &self.plugin_link_handle {
            link.shutdown();
        }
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

/// Simple English count phrase: `1 track`, `2 tracks`.
fn plural(count: usize, singular: &str) -> String {
    format!("{count} {singular}{}", if count == 1 { "" } else { "s" })
}

/// Display label for the main playback audio route (log/status text).
fn audio_route_label(route: AudioRoute) -> &'static str {
    match route {
        AudioRoute::Cable => "VB-Cable",
        AudioRoute::ObsPlugin => "OBS plugin (direct)",
    }
}

/// True for link states in which OBS is not receiving plugin audio.
fn is_unhealthy_link_state(state: PluginLinkState) -> bool {
    matches!(
        state,
        PluginLinkState::Listening | PluginLinkState::Incompatible | PluginLinkState::Error
    )
}

/// User-facing Warning text for an unhealthy plugin link while audio is routed
/// through the plugin.
fn plugin_unhealthy_notice(state: PluginLinkState, detail: Option<&str>) -> String {
    let detail = detail.filter(|d| !d.is_empty());
    match state {
        PluginLinkState::Listening => {
            "OBS plugin link lost — OBS is not receiving audio".to_string()
        }
        PluginLinkState::Incompatible => match detail {
            Some(detail) => {
                format!("OBS plugin link incompatible — OBS is not receiving audio: {detail}")
            }
            None => "OBS plugin link incompatible — OBS is not receiving audio".to_string(),
        },
        _ => match detail {
            Some(detail) => {
                format!("OBS plugin link error — OBS is not receiving audio: {detail}")
            }
            None => "OBS plugin link error — OBS is not receiving audio".to_string(),
        },
    }
}

/// Normalize a user-supplied OBS folder path: trimmed; blank becomes `None`.
fn normalize_obs_install_path(path: Option<String>) -> Option<String> {
    path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty())
}

/// Human-readable skip-count parts for an import outcome log/notice line.
fn import_skip_parts(out: &lib_logic::ImportOutcome) -> Vec<String> {
    let mut parts = Vec::new();
    if out.duplicates > 0 {
        parts.push(plural(out.duplicates, "duplicate"));
    }
    if out.unsupported > 0 {
        parts.push(plural(out.unsupported, "unsupported file"));
    }
    if out.not_files > 0 {
        parts.push(format!("{} missing/unreadable", out.not_files));
    }
    parts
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
        pub preview_rx: Receiver<AudioCommand>,
        pub obs_rx: Receiver<ObsCommand>,
        pub install_rx: Receiver<InstallCommand>,
    }

    impl TestWiring {
        pub fn audio_cmds(&self) -> Vec<AudioCommand> {
            self.audio_rx.try_iter().collect()
        }
        pub fn preview_cmds(&self) -> Vec<AudioCommand> {
            self.preview_rx.try_iter().collect()
        }
        pub fn obs_cmds(&self) -> Vec<ObsCommand> {
            self.obs_rx.try_iter().collect()
        }
        pub fn install_cmds(&self) -> Vec<InstallCommand> {
            self.install_rx.try_iter().collect()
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
            let (preview_cmd, preview_rx) = crossbeam_channel::unbounded::<AudioCommand>();
            let (obs_cmd, obs_rx) = crossbeam_channel::unbounded::<ObsCommand>();
            let (install_cmd, install_rx) = crossbeam_channel::unbounded::<InstallCommand>();
            let (_cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<Command>();
            let snap_slot: SnapSlot = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
            let auto_sync = AutoSyncState::for_settings(&settings);
            let engine = Engine {
                dir,
                library,
                playlists,
                settings,
                obs: ObsState::default(),
                playback: PlaybackView::default(),
                audio: AudioView::default(),
                preview: PreviewView::default(),
                jobs: Vec::new(),
                logs: Vec::new(),
                covers: BTreeMap::new(),
                ytdlp_install: None,
                custom_themes: Vec::new(),
                plugin_link: PluginLinkView::default(),
                plugin_install: PluginInstallView::default(),
                plugin_link_loss_warned: false,
                auto_sync,
                notice: None,
                recent_notices: VecDeque::new(),
                notice_seq: 1,
                cover_inflight: HashSet::new(),
                cover_missing: HashSet::new(),
                cover_order: VecDeque::new(),
                ytdlp_job: None,
                runtimes: HashMap::new(),
                live_scene: None,
                current: None,
                next_voice_token: 0,
                deferred_cancels: Vec::new(),
                preview_current: None,
                next_preview_generation: 1,
                next_preview_voice_token: 0,
                preview_audio_session: 0,
                pending_source_error: None,
                consecutive_failures: 0,
                manual_stopped: false,
                rng: Rng::new(0xC0FFEE),
                next_job_id: 1,
                next_generation: 1,
                pending_jobs: HashMap::new(),
                capture_device_id: None,
                dirty: Dirty::default(),
                last_save: Instant::now(),
                ev_tx: ev_tx.clone(),
                ev_rx,
                cmd_rx,
                audio_cmd,
                frames_played: Arc::new(AtomicU64::new(0)),
                mixer_voice_token: Arc::new(AtomicU64::new(0)),
                preview_audio: None,
                preview_audio_inject: Some(preview_cmd),
                obs_cmd,
                plugin_link_handle: None,
                install: None,
                install_inject: Some(install_cmd),
                snap_slot,
            };
            (
                engine,
                TestWiring {
                    audio_rx,
                    preview_rx,
                    obs_rx,
                    install_rx,
                },
            )
        }
    }
}

#[cfg(test)]
mod tests;
