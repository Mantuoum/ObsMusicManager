//! Shared data types and the boundary between the UI and the core.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub type TrackId = u64;
pub type PlaylistId = u64;
pub type GroupId = u64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrackSource {
    Local { path: PathBuf },
    Youtube { url: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Track {
    pub id: TrackId,
    #[serde(flatten)]
    pub source: TrackSource,
    pub title: String,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub group_id: Option<GroupId>,
}

impl Track {
    pub fn youtube_url(&self) -> Option<&str> {
        match &self.source {
            TrackSource::Youtube { url } => Some(url),
            _ => None,
        }
    }

    pub fn local_path(&self) -> Option<&Path> {
        match &self.source {
            TrackSource::Local { path } => Some(path),
            _ => None,
        }
    }

    pub fn is_youtube(&self) -> bool {
        matches!(self.source, TrackSource::Youtube { .. })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Library {
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub groups: Vec<Group>,
}

impl Library {
    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn group_mut(&mut self, id: GroupId) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    pub fn has_local_path(&self, path: &Path) -> bool {
        let key = normalized_path(path);
        self.tracks
            .iter()
            .any(|t| t.local_path().is_some_and(|p| normalized_path(p) == key))
    }

    pub fn has_youtube_url(&self, url: &str) -> bool {
        let key = url.trim();
        self.tracks
            .iter()
            .any(|t| t.youtube_url().is_some_and(|u| u.trim() == key))
    }

    pub fn next_track_id(&self) -> TrackId {
        self.tracks.iter().map(|t| t.id).max().unwrap_or(0) + 1
    }

    pub fn next_group_id(&self) -> GroupId {
        self.groups.iter().map(|g| g.id).max().unwrap_or(0) + 1
    }
}

/// Lower-cased, forward-slash path string for duplicate checks (no filesystem calls).
pub fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim()
        .replace('\\', "/")
        .to_lowercase()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackMode {
    #[default]
    Shuffle,
    Ordered,
}

impl PlaybackMode {
    pub fn label(self) -> &'static str {
        match self {
            PlaybackMode::Shuffle => "Shuffle",
            PlaybackMode::Ordered => "Ordered",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            PlaybackMode::Shuffle => PlaybackMode::Ordered,
            PlaybackMode::Ordered => PlaybackMode::Shuffle,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OnEnter {
    #[default]
    Fresh,
    Resume,
    Restart,
}

impl OnEnter {
    pub const ALL: [OnEnter; 3] = [OnEnter::Fresh, OnEnter::Resume, OnEnter::Restart];

    pub fn label(self) -> &'static str {
        match self {
            OnEnter::Fresh => "Fresh track",
            OnEnter::Resume => "Resume where it left off",
            OnEnter::Restart => "Restart playlist",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            OnEnter::Fresh => "Fresh",
            OnEnter::Resume => "Resume",
            OnEnter::Restart => "Restart",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Playlist {
    pub id: PlaylistId,
    pub name: String,
    #[serde(default)]
    pub scene: Option<String>,
    #[serde(default)]
    pub mode: PlaybackMode,
    #[serde(default)]
    pub on_enter: OnEnter,
    #[serde(default)]
    pub items: Vec<TrackId>,
    #[serde(default)]
    pub paused: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub obs_host: String,
    pub obs_port: u16,
    pub obs_password: String,
    pub obs_source_name: String,
    /// WASAPI render endpoint id for the output (None = Windows default).
    pub output_device: Option<String>,
    pub output_device_name: String,
    pub volume: f32,
    pub default_on_enter: OnEnter,
    pub theme: String,
    pub minimize_to_tray: bool,
    pub start_minimized: bool,
    pub ytdlp_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            obs_host: "127.0.0.1".into(),
            obs_port: 4455,
            obs_password: String::new(),
            obs_source_name: "Scene Music".into(),
            output_device: None,
            output_device_name: String::new(),
            volume: 0.8,
            default_on_enter: OnEnter::Fresh,
            theme: "graphite".into(),
            minimize_to_tray: true,
            start_minimized: false,
            ytdlp_path: String::new(),
        }
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        self.obs_host = self.obs_host.trim().to_string();
        if self.obs_host.is_empty() {
            self.obs_host = "127.0.0.1".into();
        }
        if self.obs_port == 0 {
            self.obs_port = 4455;
        }
        self.obs_source_name = self.obs_source_name.trim().to_string();
        if self.obs_source_name.is_empty() {
            self.obs_source_name = "Scene Music".into();
        }
        if !self.volume.is_finite() {
            self.volume = 0.8;
        }
        self.volume = self.volume.clamp(0.0, 1.0);
        self.theme = self.theme.trim().to_lowercase();
        if self.theme.is_empty() {
            self.theme = "graphite".into();
        }
        self.ytdlp_path = self.ytdlp_path.trim().to_string();
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObsState {
    pub connected: bool,
    pub version: String,
    pub scenes: Vec<String>,
    pub current_scene: Option<String>,
    pub error: Option<String>,
    pub setup_message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlayState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaybackView {
    pub state: PlayState,
    /// The OBS program scene currently driving playback.
    pub scene: Option<String>,
    pub playlist_id: Option<PlaylistId>,
    pub track_id: Option<TrackId>,
    pub title: String,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioView {
    pub device_name: String,
    pub device_ok: bool,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobView {
    pub id: u64,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogLine {
    pub level: String,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub library: Library,
    pub playlists: Vec<Playlist>,
    pub settings: Settings,
    pub obs: ObsState,
    pub playback: PlaybackView,
    pub audio: AudioView,
    pub jobs: Vec<JobView>,
    pub logs: Vec<LogLine>,
}

impl Snapshot {
    /// Demo data for UI development and headless snapshots.
    pub fn demo() -> Snapshot {
        let track =
            |id: u64, title: &str, duration_ms: u64, local: bool, group_id: Option<GroupId>| {
                Track {
                    id,
                    source: if local {
                        TrackSource::Local {
                            path: PathBuf::from(format!("D:/Music/{title}.mp3")),
                        }
                    } else {
                        TrackSource::Youtube {
                            url: format!("https://www.youtube.com/watch?v=demo{id}"),
                        }
                    },
                    title: title.into(),
                    channel: if local {
                        None
                    } else {
                        Some("Demo Channel".into())
                    },
                    duration_ms: Some(duration_ms),
                    group_id,
                }
            };
        let library = Library {
            tracks: vec![
                track(1, "Midnight Drive", 214_000, true, Some(1)),
                track(2, "Lofi Rain", 187_000, true, Some(1)),
                track(3, "Neon Skyline", 243_000, false, Some(1)),
                track(4, "Coffee Shop", 162_000, true, None),
                track(5, "Pixel Dreams", 201_000, false, None),
                track(6, "Chill Current", 228_000, true, Some(2)),
                track(7, "Slow Sunday", 196_000, true, Some(2)),
                track(8, "Warm Static", 175_000, false, None),
            ],
            groups: vec![
                Group {
                    id: 1,
                    name: "Lo-fi".into(),
                    collapsed: false,
                },
                Group {
                    id: 2,
                    name: "Chill".into(),
                    collapsed: false,
                },
            ],
        };
        let playlists = vec![
            Playlist {
                id: 1,
                name: "Just Chatting".into(),
                scene: Some("Scene 1".into()),
                mode: PlaybackMode::Shuffle,
                on_enter: OnEnter::Fresh,
                items: vec![1, 3, 5, 7],
                paused: false,
            },
            Playlist {
                id: 2,
                name: "Gaming".into(),
                scene: Some("Scene 2".into()),
                mode: PlaybackMode::Ordered,
                on_enter: OnEnter::Resume,
                items: vec![2, 4, 6],
                paused: false,
            },
            Playlist {
                id: 3,
                name: "BRB".into(),
                scene: Some("Scene 3".into()),
                mode: PlaybackMode::Shuffle,
                on_enter: OnEnter::Restart,
                items: vec![8],
                paused: true,
            },
        ];
        Snapshot {
            library,
            playlists,
            settings: Settings::default(),
            obs: ObsState {
                connected: true,
                version: "5.5.0".into(),
                scenes: vec![
                    "Scene 1".into(),
                    "Scene 2".into(),
                    "Scene 3".into(),
                    "Scene 4".into(),
                ],
                current_scene: Some("Scene 1".into()),
                error: None,
                setup_message: None,
            },
            playback: PlaybackView {
                state: PlayState::Playing,
                scene: Some("Scene 1".into()),
                playlist_id: Some(1),
                track_id: Some(3),
                title: "Neon Skyline".into(),
                position_ms: 83_000,
                duration_ms: Some(243_000),
                last_error: None,
            },
            audio: AudioView {
                device_name: "CABLE Input (VB-Audio Virtual Cable)".into(),
                device_ok: true,
                message: None,
            },
            jobs: Vec::new(),
            logs: vec![
                LogLine {
                    level: "info".into(),
                    text: "Connected to OBS 33.0.3".into(),
                },
                LogLine {
                    level: "info".into(),
                    text: "OBS scene: Scene 1 → playlist \"Just Chatting\"".into(),
                },
                LogLine {
                    level: "info".into(),
                    text: "Playing: Neon Skyline".into(),
                },
            ],
        }
    }
}

/// Commands sent from the UI to the core.
#[derive(Clone, Debug)]
pub enum Command {
    // Library
    ImportLocalFiles(Vec<PathBuf>),
    AddYoutubeUrl(String),
    RemoveTrack(TrackId),
    CreateGroup {
        name: String,
        track_ids: Vec<TrackId>,
    },
    RenameGroup {
        id: GroupId,
        name: String,
    },
    DeleteGroup(GroupId),
    SetTracksGroup {
        track_ids: Vec<TrackId>,
        group_id: Option<GroupId>,
    },
    SetGroupCollapsed {
        id: GroupId,
        collapsed: bool,
    },

    // Playlists
    CreatePlaylist {
        name: String,
        scene: Option<String>,
    },
    DeletePlaylist(PlaylistId),
    RenamePlaylist {
        id: PlaylistId,
        name: String,
    },
    SetPlaylistScene {
        id: PlaylistId,
        scene: Option<String>,
    },
    SetPlaylistMode {
        id: PlaylistId,
        mode: PlaybackMode,
    },
    SetPlaylistOnEnter {
        id: PlaylistId,
        on_enter: OnEnter,
    },
    SetPlaylistPaused {
        id: PlaylistId,
        paused: bool,
    },
    AddToPlaylist {
        playlist_id: PlaylistId,
        track_ids: Vec<TrackId>,
    },
    RemoveFromPlaylist {
        playlist_id: PlaylistId,
        index: usize,
    },
    MovePlaylistItem {
        playlist_id: PlaylistId,
        from: usize,
        to: usize,
    },

    // Playback
    Next,
    Prev,
    Stop,
    TogglePause,
    Seek {
        position_ms: u64,
    },

    // Settings & OBS
    SetVolume(f32),
    UpdateSettings(Box<Settings>),
    RefreshObsScenes,
    SetupObsSource,
    ReconnectObs,
}

/// What the core publishes to the UI. One instance per change; cheap to clone (Arc).
pub type SnapshotRef = Arc<Snapshot>;
