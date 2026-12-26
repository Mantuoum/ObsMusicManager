//! Shared data types and the boundary between the UI and the core.

use std::path::{Path, PathBuf};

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

/// How library and playlist items are laid out in the UI.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ItemView {
    #[default]
    List,
    Box,
}

impl ItemView {
    pub fn label(self) -> &'static str {
        match self {
            ItemView::List => "List",
            ItemView::Box => "Box",
        }
    }
}

/// Universal item-size preset shared by the Library and Scene Playlist panels.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ItemScale {
    Small,
    #[default]
    Mid,
    Large,
}

impl ItemScale {
    pub const ALL: [ItemScale; 3] = [ItemScale::Small, ItemScale::Mid, ItemScale::Large];

    /// Scale factor applied to the item metrics for this preset.
    pub fn factor(self) -> f32 {
        match self {
            ItemScale::Small => 0.85,
            ItemScale::Mid => 1.0,
            ItemScale::Large => 1.25,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ItemScale::Small => "Small",
            ItemScale::Mid => "Mid",
            ItemScale::Large => "Large",
        }
    }
}

/// Transition applied to the OBS source when playback switches (e.g. scene change).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SceneTransition {
    Cut,
    #[default]
    Crossfade,
}

impl SceneTransition {
    pub fn label(self) -> &'static str {
        match self {
            SceneTransition::Cut => "Cut",
            SceneTransition::Crossfade => "Crossfade",
        }
    }
}

/// Upper bound (ms) for crossfade transition settings.
pub const SCENE_TRANSITION_MAX_MS: u32 = 2000;

/// Maps a shortcut key token (with the aliases accepted in settings JSON) to its
/// canonical lowercase key name.
fn canonical_shortcut_key(token: &str) -> Option<String> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if lower.len() == 1 {
        let c = lower.as_bytes()[0];
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            return Some(lower);
        }
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if !rest.is_empty()
            && rest.len() <= 2
            && rest.bytes().all(|b| b.is_ascii_digit())
            && !rest.starts_with('0')
        {
            if let Ok(n) = rest.parse::<u8>() {
                if (1..=24).contains(&n) {
                    return Some(format!("f{n}"));
                }
            }
        }
    }
    let key = match lower.as_str() {
        "space" | "spacebar" => "space",
        "backquote" | "`" | "grave" | "tilde" | "~" => "backquote",
        "comma" | "," | "<" => "comma",
        "period" | "." | "dot" | ">" => "period",
        "slash" | "/" | "?" => "slash",
        "minus" | "-" | "_" => "minus",
        "equal" | "=" | "plus" | "+" => "equal",
        "semicolon" | ";" | ":" => "semicolon",
        "quote" | "'" | "\"" => "quote",
        "bracketleft" | "[" | "{" => "bracketleft",
        "bracketright" | "]" | "}" => "bracketright",
        "backslash" | "\\" | "|" => "backslash",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "home" => "home",
        "end" => "end",
        "pageup" | "pgup" => "pageup",
        "pagedown" | "pgdn" => "pagedown",
        "insert" | "ins" => "insert",
        "delete" | "del" => "delete",
        "backspace" | "back" => "backspace",
        "enter" | "return" => "enter",
        "tab" => "tab",
        "escape" | "esc" => "escape",
        "printscreen" | "print" | "prtsc" => "printscreen",
        _ => return None,
    };
    Some(key.to_string())
}

/// Canonical storage/registration form of a shortcut binding: modifier and key aliases
/// are resolved, modifiers are ordered `ctrl+alt+shift+super+key` and everything is
/// lowercase. Returns `None` for empty, invalid or duplicate-modifier bindings.
pub fn canonical_shortcut_binding(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut sup = false;
    let mut key: Option<String> = None;
    for part in raw.split('+') {
        let p = part.trim().to_ascii_lowercase();
        if p.is_empty() {
            return None;
        }
        match p.as_str() {
            "ctrl" | "control" => {
                if ctrl {
                    return None;
                }
                ctrl = true;
            }
            "alt" | "option" | "opt" => {
                if alt {
                    return None;
                }
                alt = true;
            }
            "shift" => {
                if shift {
                    return None;
                }
                shift = true;
            }
            "super" | "win" | "windows" | "meta" | "logo" | "cmd" | "command" => {
                if sup {
                    return None;
                }
                sup = true;
            }
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(canonical_shortcut_key(&p)?);
            }
        }
    }
    let key = key?;
    let mut out = String::new();
    for (on, name) in [
        (ctrl, "ctrl"),
        (alt, "alt"),
        (shift, "shift"),
        (sup, "super"),
    ] {
        if on {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(&key);
    Some(out)
}

/// Comparison key for conflict checks: canonical when valid; invalid non-empty text falls
/// back to trimmed lowercase so identical raw values still compare, empty is `None`.
fn shortcut_comparison_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(canonical_shortcut_binding(trimmed).unwrap_or_else(|| trimmed.to_ascii_lowercase()))
}

/// Configurable keyboard shortcut bindings (canonical keys, e.g. `"ctrl+alt+p"`).
/// An empty string means the action is unbound.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ShortcutSettings {
    pub play_pause: String,
    pub global_play_pause: String,
    pub global_play_pause_enabled: bool,
    pub next: String,
    pub prev: String,
    pub stop: String,
    pub fullscreen: String,
    pub settings: String,
    pub help: String,
    pub shortcuts: String,
    pub quit: String,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        ShortcutSettings {
            play_pause: "space".into(),
            global_play_pause: "ctrl+alt+p".into(),
            global_play_pause_enabled: true,
            next: "ctrl+right".into(),
            prev: "ctrl+left".into(),
            stop: "ctrl+period".into(),
            fullscreen: "backquote".into(),
            settings: "ctrl+comma".into(),
            help: "f1".into(),
            shortcuts: "f2".into(),
            quit: "ctrl+q".into(),
        }
    }
}

impl ShortcutSettings {
    /// Canonicalize every binding through [`canonical_shortcut_binding`]; invalid text
    /// stays as trimmed lowercase and empty bindings stay unbound.
    pub fn normalize(&mut self) {
        for binding in [
            &mut self.play_pause,
            &mut self.global_play_pause,
            &mut self.next,
            &mut self.prev,
            &mut self.stop,
            &mut self.fullscreen,
            &mut self.settings,
            &mut self.help,
            &mut self.shortcuts,
            &mut self.quit,
        ] {
            let normalized = if let Some(canonical) = canonical_shortcut_binding(binding) {
                canonical
            } else {
                binding.trim().to_ascii_lowercase()
            };
            *binding = normalized;
        }
    }

    pub fn binding(&self, action: ShortcutAction) -> &str {
        match action {
            ShortcutAction::PlayPause => &self.play_pause,
            ShortcutAction::GlobalPlayPause => &self.global_play_pause,
            ShortcutAction::Next => &self.next,
            ShortcutAction::Prev => &self.prev,
            ShortcutAction::Stop => &self.stop,
            ShortcutAction::Fullscreen => &self.fullscreen,
            ShortcutAction::Settings => &self.settings,
            ShortcutAction::Help => &self.help,
            ShortcutAction::Shortcuts => &self.shortcuts,
            ShortcutAction::Quit => &self.quit,
        }
    }

    pub fn binding_mut(&mut self, action: ShortcutAction) -> &mut String {
        match action {
            ShortcutAction::PlayPause => &mut self.play_pause,
            ShortcutAction::GlobalPlayPause => &mut self.global_play_pause,
            ShortcutAction::Next => &mut self.next,
            ShortcutAction::Prev => &mut self.prev,
            ShortcutAction::Stop => &mut self.stop,
            ShortcutAction::Fullscreen => &mut self.fullscreen,
            ShortcutAction::Settings => &mut self.settings,
            ShortcutAction::Help => &mut self.help,
            ShortcutAction::Shortcuts => &mut self.shortcuts,
            ShortcutAction::Quit => &mut self.quit,
        }
    }

    /// Whether the action is active; only the global shortcut has its own toggle.
    pub fn is_enabled(&self, action: ShortcutAction) -> bool {
        match action {
            ShortcutAction::GlobalPlayPause => self.global_play_pause_enabled,
            _ => true,
        }
    }

    /// First other enabled action whose binding is the same chord as `binding` (aliases
    /// and modifier order are canonicalized; empty bindings never conflict).
    pub fn enabled_conflict(
        &self,
        action: ShortcutAction,
        binding: &str,
    ) -> Option<ShortcutAction> {
        let wanted = shortcut_comparison_key(binding)?;
        ShortcutAction::ALL.into_iter().find(|&other| {
            other != action
                && self.is_enabled(other)
                && shortcut_comparison_key(self.binding(other)).as_deref() == Some(wanted.as_str())
        })
    }

    pub fn reset_defaults(&mut self) {
        *self = ShortcutSettings::default();
    }
}

/// Actions that can be bound to a keyboard shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutAction {
    PlayPause,
    GlobalPlayPause,
    Prev,
    Next,
    Stop,
    Fullscreen,
    Settings,
    Help,
    Shortcuts,
    Quit,
}

impl ShortcutAction {
    /// All actions in the order shown on the keyboard shortcuts screen.
    pub const ALL: [ShortcutAction; 10] = [
        ShortcutAction::PlayPause,
        ShortcutAction::GlobalPlayPause,
        ShortcutAction::Prev,
        ShortcutAction::Next,
        ShortcutAction::Stop,
        ShortcutAction::Fullscreen,
        ShortcutAction::Settings,
        ShortcutAction::Help,
        ShortcutAction::Shortcuts,
        ShortcutAction::Quit,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShortcutAction::PlayPause => "Play / Pause",
            ShortcutAction::GlobalPlayPause => "Global Play / Pause",
            ShortcutAction::Prev => "Previous track",
            ShortcutAction::Next => "Next track",
            ShortcutAction::Stop => "Stop",
            ShortcutAction::Fullscreen => "Fullscreen selected pane",
            ShortcutAction::Settings => "Open Settings",
            ShortcutAction::Help => "Help & Guide",
            ShortcutAction::Shortcuts => "Keyboard shortcuts",
            ShortcutAction::Quit => "Quit",
        }
    }

    /// Global shortcuts work while the window is hidden to the tray.
    pub fn is_global(self) -> bool {
        matches!(self, ShortcutAction::GlobalPlayPause)
    }
}

/// Ids of the eleven built-in palettes, in picker order (`graphite` is the default).
/// The dark themes come first (Graphite, Macchiato, Mocha, Frappe, Ember, Mosslight,
/// Foundry), followed by the light themes (Latte, Nordic Frost, Oatgrass, Lavender Haze).
pub const BUILTIN_THEME_IDS: [&str; 11] = [
    "graphite",
    "macchiato",
    "mocha",
    "frappe",
    "ember",
    "mosslight",
    "foundry",
    "latte",
    "nordic-frost",
    "oatgrass",
    "lavender-haze",
];

/// True when `id` matches a built-in palette id (case-insensitive, trimmed).
pub fn is_builtin_theme_id(id: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    BUILTIN_THEME_IDS.contains(&id.as_str())
}

/// Colour tokens of one built-in palette (single source of truth for the UI and
/// the custom-theme template; all colours are `#RRGGBB`).
#[derive(Clone, Copy, Debug)]
pub struct BuiltinPalette {
    pub id: &'static str,
    pub name: &'static str,
    pub light: bool,
    pub bg: &'static str,
    pub panel: &'static str,
    pub panel_deep: &'static str,
    pub card: &'static str,
    pub card_hover: &'static str,
    pub field: &'static str,
    pub border: &'static str,
    pub border_soft: &'static str,
    pub text: &'static str,
    pub muted: &'static str,
    pub faint: &'static str,
    pub accent: &'static str,
    pub accent_soft: &'static str,
    pub purple: &'static str,
    pub amber: &'static str,
    pub red: &'static str,
}

/// The eleven built-in palettes in picker order (`graphite` is the default): the dark
/// themes first, then the light themes (Latte, Nordic Frost, Oatgrass, Lavender Haze).
/// `muted`/`faint` meet >= 4.5:1 WCAG AA contrast on every text surface
/// (`bg`, `panel`, `panel_deep`, `card`, `card_hover`), keeping the
/// `text > muted > faint` hierarchy on `panel`, `card` and `card_hover`.
pub const BUILTIN_PALETTES: [BuiltinPalette; 11] = [
    BuiltinPalette {
        id: "graphite",
        name: "Graphite",
        light: false,
        bg: "#0E1013",
        panel: "#15171B",
        panel_deep: "#111316",
        card: "#1B1E23",
        card_hover: "#20242A",
        field: "#0C0E11",
        border: "#30343C",
        border_soft: "#252930",
        text: "#E8ECEF",
        muted: "#8A919A",
        faint: "#838C95",
        accent: "#0097FF",
        accent_soft: "#0A314E",
        purple: "#8B78E6",
        amber: "#D6A656",
        red: "#DE6969",
    },
    BuiltinPalette {
        id: "macchiato",
        name: "Macchiato",
        light: false,
        bg: "#24273A",
        panel: "#1E2030",
        panel_deep: "#181926",
        card: "#363A4F",
        card_hover: "#494D64",
        field: "#181926",
        border: "#5B6078",
        border_soft: "#494D64",
        text: "#CAD3F5",
        muted: "#C2C8DC",
        faint: "#BBC0CD",
        accent: "#0097FF",
        accent_soft: "#1C3D61",
        purple: "#C6A0F6",
        amber: "#F5A97F",
        red: "#ED8796",
    },
    BuiltinPalette {
        id: "mocha",
        name: "Mocha",
        light: false,
        bg: "#1E1E2E",
        panel: "#181825",
        panel_deep: "#11111B",
        card: "#313244",
        card_hover: "#45475A",
        field: "#11111B",
        border: "#585B70",
        border_soft: "#45475A",
        text: "#CDD6F4",
        muted: "#B8BDD3",
        faint: "#B4B7C5",
        accent: "#0097FF",
        accent_soft: "#183657",
        purple: "#CBA6F7",
        amber: "#FAB387",
        red: "#F38BA8",
    },
    BuiltinPalette {
        id: "frappe",
        name: "Frappe",
        light: false,
        bg: "#303446",
        panel: "#292C3C",
        panel_deep: "#232634",
        card: "#414559",
        card_hover: "#51576D",
        field: "#232634",
        border: "#626880",
        border_soft: "#51576D",
        text: "#C6D0F5",
        muted: "#CACFE2",
        faint: "#CBCEDA",
        accent: "#0097FF",
        accent_soft: "#26476B",
        purple: "#CA9EE6",
        amber: "#EF9F76",
        red: "#E78284",
    },
    BuiltinPalette {
        id: "ember",
        name: "Ember",
        light: false,
        bg: "#19120D",
        panel: "#221913",
        panel_deep: "#140D09",
        card: "#2C2018",
        card_hover: "#34261C",
        field: "#0F0907",
        border: "#483A31",
        border_soft: "#352A23",
        text: "#F2EADE",
        muted: "#B3A799",
        faint: "#A4998E",
        accent: "#CE8235",
        accent_soft: "#331901",
        purple: "#B780BA",
        amber: "#D8A24E",
        red: "#E1716A",
    },
    BuiltinPalette {
        id: "mosslight",
        name: "Mosslight",
        light: false,
        bg: "#0D160E",
        panel: "#141E15",
        panel_deep: "#0A110B",
        card: "#19271B",
        card_hover: "#1D2E20",
        field: "#070C08",
        border: "#324234",
        border_soft: "#243026",
        text: "#EBEDDF",
        muted: "#A4AD9D",
        faint: "#989E90",
        accent: "#66A351",
        accent_soft: "#0F270D",
        purple: "#A684CD",
        amber: "#D5A14A",
        red: "#DE736C",
    },
    BuiltinPalette {
        id: "foundry",
        name: "Foundry",
        light: false,
        bg: "#0F1416",
        panel: "#151C1E",
        panel_deep: "#0B1011",
        card: "#1B2526",
        card_hover: "#202B2D",
        field: "#080C0C",
        border: "#353F41",
        border_soft: "#262E30",
        text: "#E3EDF1",
        muted: "#9FACB0",
        faint: "#929EA0",
        accent: "#DB7A43",
        accent_soft: "#361807",
        purple: "#9689D0",
        amber: "#D7A253",
        red: "#E17173",
    },
    BuiltinPalette {
        id: "latte",
        name: "Latte",
        light: true,
        bg: "#EFF1F5",
        panel: "#E6E9EF",
        panel_deep: "#DCE0E8",
        card: "#CCD0DA",
        card_hover: "#BCC0CC",
        field: "#E6E9EF",
        border: "#ACB0BE",
        border_soft: "#CCD0DA",
        text: "#3A3D52",
        muted: "#414459",
        faint: "#484B62",
        accent: "#0097FF",
        accent_soft: "#C3E0F6",
        purple: "#8839EF",
        amber: "#DF8E1D",
        red: "#D20F39",
    },
    BuiltinPalette {
        id: "nordic-frost",
        name: "Nordic Frost",
        light: true,
        bg: "#E7F3FE",
        panel: "#DCE9F5",
        panel_deep: "#D2E1EE",
        card: "#CBDCEB",
        card_hover: "#C1D4E5",
        field: "#DCE9F5",
        border: "#9DABB8",
        border_soft: "#B5C1CC",
        text: "#1F2731",
        muted: "#3D4853",
        faint: "#48515C",
        accent: "#0C5794",
        accent_soft: "#CDE3F8",
        purple: "#565098",
        amber: "#855601",
        red: "#9E3D42",
    },
    BuiltinPalette {
        id: "oatgrass",
        name: "Oatgrass",
        light: true,
        bg: "#F0F3E6",
        panel: "#E6E9DB",
        panel_deep: "#DDE1D1",
        card: "#D8DCCA",
        card_hover: "#D0D5C0",
        field: "#E6E9DB",
        border: "#A8AB9B",
        border_soft: "#BEC1B4",
        text: "#24281D",
        muted: "#44493C",
        faint: "#4E5246",
        accent: "#1E602E",
        accent_soft: "#D3E6D3",
        purple: "#6B4A8E",
        amber: "#825700",
        red: "#9C403A",
    },
    BuiltinPalette {
        id: "lavender-haze",
        name: "Lavender Haze",
        light: true,
        bg: "#F4EEFC",
        panel: "#EAE4F3",
        panel_deep: "#E2DBEC",
        card: "#DDD5E9",
        card_hover: "#D6CDE3",
        field: "#EAE4F3",
        border: "#ADA6B6",
        border_soft: "#C2BCCA",
        text: "#282532",
        muted: "#484553",
        faint: "#524F5B",
        accent: "#5F449B",
        accent_soft: "#E3DAF6",
        purple: "#7D4480",
        amber: "#89530D",
        red: "#973D6A",
    },
];

/// Built-in palette by id (trimmed, ASCII case-insensitive).
pub fn builtin_palette(name: &str) -> Option<&'static BuiltinPalette> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    BUILTIN_PALETTES
        .iter()
        .find(|palette| palette.id.eq_ignore_ascii_case(name))
}

/// One theme's colour tokens, in the SoundDeck theme JSON shape.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThemePalette {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub light: bool,
    pub bg: String,
    pub panel: String,
    pub panel_deep: String,
    pub card: String,
    pub card_hover: String,
    pub field: String,
    pub border: String,
    pub border_soft: String,
    pub text: String,
    pub muted: String,
    pub faint: String,
    pub accent: String,
    pub accent_soft: String,
    pub purple: String,
    pub amber: String,
    pub red: String,
}

impl ThemePalette {
    /// Every colour token must be `#RRGGBB`; the display name may be empty.
    pub fn validate(&self) -> Result<(), String> {
        let tokens = [
            ("bg", &self.bg),
            ("panel", &self.panel),
            ("panel_deep", &self.panel_deep),
            ("card", &self.card),
            ("card_hover", &self.card_hover),
            ("field", &self.field),
            ("border", &self.border),
            ("border_soft", &self.border_soft),
            ("text", &self.text),
            ("muted", &self.muted),
            ("faint", &self.faint),
            ("accent", &self.accent),
            ("accent_soft", &self.accent_soft),
            ("purple", &self.purple),
            ("amber", &self.amber),
            ("red", &self.red),
        ];
        for (key, value) in tokens {
            if !is_hex_color(value) {
                return Err(format!(
                    "'{key}' must be a #RRGGBB hex colour, got '{value}'"
                ));
            }
        }
        Ok(())
    }

    /// Trimmed display name, falling back to the theme id.
    pub fn display_name(&self, id: &str) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            id.to_string()
        } else {
            name.to_string()
        }
    }
}

fn is_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// A user theme loaded from `config/themes/{id}.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomTheme {
    pub id: String,
    #[serde(flatten)]
    pub palette: ThemePalette,
}

/// Severity of a transient [`Notice`] shown once as a toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Success,
    Info,
    Warning,
    Error,
}

/// A transient result/error notice surfaced once to the user (theme actions, imports, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub seq: u64,
    pub level: NoticeLevel,
    pub message: String,
}

/// Where the main playback audio is sent: directly into the OBS source plugin
/// over its named pipe (the default) or through the VB-Audio cable.
///
/// Deserialization is lenient for older files: `"cable"` maps to [`Self::Cable`],
/// `"obs_plugin"` to [`Self::ObsPlugin`], and missing/null/unknown values (including
/// non-string JSON such as numbers, booleans, arrays or objects) fall back to the
/// default [`Self::ObsPlugin`] instead of failing the whole settings file. Pre-v7
/// settings files that predate the field are migrated to [`Self::Cable`] by the
/// storage loader (they never used the plugin).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioRoute {
    Cable,
    #[default]
    ObsPlugin,
}

/// Derive the exact OBS input name for `route` from the configured base name.
///
/// Trims `base`; a blank base becomes `"Scene Music"`. `AudioRoute::Cable` keeps
/// the base name as-is; `AudioRoute::ObsPlugin` appends `" (Direct)"` (for
/// example `"Scene Music (Direct)"`), matching the name the plugin setup creates.
/// Setup, removal and confirmation copy all use this single derivation so they
/// always target the same exact name.
pub fn obs_source_name(base: &str, route: AudioRoute) -> String {
    let base = base.trim();
    let base = if base.is_empty() { "Scene Music" } else { base };
    match route {
        AudioRoute::Cable => base.to_owned(),
        AudioRoute::ObsPlugin => format!("{base} (Direct)"),
    }
}

impl<'de> Deserialize<'de> for AudioRoute {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct AudioRouteVisitor;

        impl<'de> serde::de::Visitor<'de> for AudioRouteVisitor {
            type Value = AudioRoute;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an audio route string (\"cable\" or \"obs_plugin\")")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<AudioRoute, E> {
                Ok(match value {
                    "cable" => AudioRoute::Cable,
                    _ => AudioRoute::ObsPlugin,
                })
            }

            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<AudioRoute, E> {
                self.visit_str(&value)
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<AudioRoute, E> {
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<AudioRoute, E> {
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_some<D2: serde::Deserializer<'de>>(
                self,
                deserializer: D2,
            ) -> Result<AudioRoute, D2::Error> {
                AudioRoute::deserialize(deserializer)
            }

            // Non-string values (numbers, booleans, arrays, objects, bytes) fall
            // back to the default route instead of failing the whole settings file.
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<AudioRoute, E> {
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<AudioRoute, E> {
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<AudioRoute, E> {
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<AudioRoute, E> {
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<AudioRoute, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<AudioRoute, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(AudioRoute::ObsPlugin)
            }

            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<AudioRoute, E> {
                Ok(AudioRoute::ObsPlugin)
            }
        }

        deserializer.deserialize_any(AudioRouteVisitor)
    }
}

/// Number of audio tracks OBS offers for a source (tracks 1..=6).
pub const OBS_AUDIO_TRACK_COUNT: u8 = 6;

/// Normalize an OBS audio track selection: keep only tracks `1..=6`, sorted ascending
/// with duplicates removed. An empty selection is valid (the source is mixed into no
/// tracks); the default is Track 1.
pub fn normalize_audio_tracks(tracks: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = tracks
        .iter()
        .copied()
        .filter(|track| (1..=OBS_AUDIO_TRACK_COUNT).contains(track))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Toggle `track` (`1..=6`) in a selection and return the normalized result (out of
/// range input leaves the normalized selection unchanged).
pub fn toggle_audio_track(tracks: &[u8], track: u8) -> Vec<u8> {
    let mut next = tracks.to_vec();
    if (1..=OBS_AUDIO_TRACK_COUNT).contains(&track) {
        if let Some(pos) = next.iter().position(|t| *t == track) {
            next.remove(pos);
        } else {
            next.push(track);
        }
    }
    normalize_audio_tracks(&next)
}

/// Human-readable track selection for logs and accessible labels: `Track 1, Track 3`
/// or `No tracks` for an empty selection.
pub fn audio_tracks_label(tracks: &[u8]) -> String {
    let normalized = normalize_audio_tracks(tracks);
    if normalized.is_empty() {
        "No tracks".to_owned()
    } else {
        normalized
            .iter()
            .map(|track| format!("Track {track}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Normalize a scene exclusion list: trim each name, drop blanks and remove duplicates
/// while preserving first-seen order (exact, case-sensitive scene names).
pub fn normalize_excluded_scenes(scenes: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for scene in scenes {
        let name = scene.trim();
        if name.is_empty() || out.iter().any(|seen| seen == name) {
            continue;
        }
        out.push(name.to_owned());
    }
    out
}

/// Add (`excluded = true`) or remove (`excluded = false`) `scene` from an exclusion
/// list, keeping the normalized order (existing entries stay first, a new exclusion is
/// appended). Returns true when the list changed.
pub fn set_scene_excluded(scenes: &mut Vec<String>, scene: &str, excluded: bool) -> bool {
    let name = scene.trim();
    if name.is_empty() {
        return false;
    }
    let before = scenes.clone();
    scenes.retain(|existing| existing.trim() != name);
    if excluded {
        scenes.push(name.to_owned());
    }
    *scenes = normalize_excluded_scenes(scenes);
    *scenes != before
}

/// Runtime view of the active audio route's OBS source inside OBS scenes (never
/// persisted). Updated from the OBS worker's periodic `SourceObserved` events and
/// used by the UI to show live per-scene source status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObsSourcePresence {
    /// True when an OBS input with the active route's exact derived name exists and
    /// has that route's kind (VB-Cable: `wasapi_input_capture`; plugin: the direct
    /// source plugin kind). A foreign input with the same name counts as absent.
    pub source_found: bool,
    /// Scenes (OBS order) with at least one top-level scene item of the source,
    /// enabled or disabled.
    pub present_scenes: Vec<String>,
    /// Scenes where the source is present but every matching top-level scene item
    /// is disabled in OBS (the source produces no audio there).
    pub disabled_scenes: Vec<String>,
}

impl ObsSourcePresence {
    /// True when at least one top-level scene item of the source exists in `scene`
    /// (enabled or disabled).
    pub fn present_in(&self, scene: &str) -> bool {
        self.present_scenes.iter().any(|s| s == scene)
    }

    /// True when the source is present in `scene` but every matching item is disabled.
    pub fn disabled_in(&self, scene: &str) -> bool {
        self.disabled_scenes.iter().any(|s| s == scene)
    }

    /// True when the source is present and enabled in `scene`.
    pub fn enabled_in(&self, scene: &str) -> bool {
        self.present_in(scene) && !self.disabled_in(scene)
    }
}

/// Connection state of the direct OBS source plugin link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PluginLinkState {
    #[default]
    Listening,
    Connected,
    Incompatible,
    Error,
}

/// Latest stats reported by the connected OBS source plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginStats {
    pub buffered_packets: u16,
    pub capacity: u16,
    pub underruns: u32,
    pub overflows: u32,
    pub plugin_flags: u32,
    pub packets_sent: u64,
    pub packets_dropped: u64,
    pub streaming: bool,
    pub route: AudioRoute,
}

/// Snapshot view of the pipe link to the OBS source plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginLinkView {
    pub state: PluginLinkState,
    /// Version spoken in the plugin's HELLO frame.
    pub plugin_version: Option<String>,
    pub protocol: Option<u16>,
    pub obs_version: Option<String>,
    pub detail: Option<String>,
    /// Present while connected.
    pub stats: Option<PluginStats>,
}

/// Whether a discovered OBS installation is a regular install or portable copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ObsKind {
    #[default]
    Regular,
    Portable,
}

/// One discovered OBS installation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObsInstallView {
    /// OBS root folder (install root or portable folder).
    pub path: PathBuf,
    /// Exact `obs64.exe` path.
    pub exe_path: PathBuf,
    /// Version string, for example `33.0.3`.
    pub version: String,
    pub kind: ObsKind,
    /// Discovery source: `"running"`, `"registry"`, `"default"` or `"user"`.
    pub source: String,
    pub running: bool,
}

/// One OBS plugin folder checked for the source plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginTargetView {
    pub path: PathBuf,
    pub present: bool,
    pub spoken_version: Option<String>,
}

/// Install/upgrade/uninstall state of the OBS source plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PluginInstallState {
    #[default]
    Idle,
    Working,
    Missing,
    NoHandshake,
    Current,
    Outdated,
    NewerCompatible,
    Incompatible,
    RestartRequired,
    UpdateDeferred,
    NeedsElevation,
    UnsupportedObs,
    Error,
}

/// Action staged to run when the user explicitly restarts OBS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingPluginAction {
    Install,
    Upgrade,
    Uninstall,
}

/// Snapshot view of OBS plugin install/upgrade discovery and status.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginInstallView {
    pub obs: Vec<ObsInstallView>,
    pub selected_obs_path: Option<String>,
    /// Version of the plugin bundled with this app.
    pub bundled_plugin_version: String,
    pub state: PluginInstallState,
    pub detail: Option<String>,
    pub targets: Vec<PluginTargetView>,
    pub pending: Option<PendingPluginAction>,
}

impl Default for PluginInstallView {
    fn default() -> Self {
        PluginInstallView {
            obs: Vec::new(),
            selected_obs_path: None,
            bundled_plugin_version: "0.1.0".into(),
            state: PluginInstallState::Idle,
            detail: None,
            targets: Vec::new(),
            pending: None,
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
    /// True once the user explicitly chose `output_device` (including `None` =
    /// Windows default). False while the engine may auto-select the CABLE endpoint
    /// on startup.
    #[serde(default)]
    pub output_device_selected: bool,
    pub volume: f32,
    pub default_on_enter: OnEnter,
    pub theme: String,
    pub minimize_to_tray: bool,
    pub start_minimized: bool,
    pub ytdlp_path: String,
    /// Item layout in the Library panel.
    pub library_view: ItemView,
    /// Item layout in the Scene Playlist panel.
    pub playlist_view: ItemView,
    /// Transition used when playback switches between tracks/scenes.
    pub scene_transition: SceneTransition,
    /// Crossfade length in milliseconds (0..=SCENE_TRANSITION_MAX_MS).
    pub scene_transition_ms: u32,
    /// Crossfade when the user pauses playback.
    pub pause_crossfade: bool,
    /// Crossfade between tracks when one naturally ends.
    pub track_crossfade: bool,
    /// Keyboard shortcut bindings.
    pub shortcuts: ShortcutSettings,
    /// Universal item-size preset for both the Library and Scene Playlist panels.
    pub item_scale: ItemScale,
    /// WASAPI render endpoint id for Library preview playback. `None` means the
    /// Windows system default output (not the cable used for OBS playback).
    pub preview_device: Option<String>,
    /// Friendly display name for [`Self::preview_device`] (empty for the default).
    pub preview_device_name: String,
    /// Library preview volume (0.0..=1.0).
    pub preview_volume: f32,
    /// Where main playback audio goes: directly to the OBS source plugin by
    /// default, or through the VB-Audio cable. Saved pre-v7 files migrate to
    /// `Cable` in `storage::load_settings`.
    pub audio_route: AudioRoute,
    /// User-chosen OBS installation folder (trimmed; `None` = auto-discover).
    #[serde(default)]
    pub obs_install_path: Option<String>,
    /// Automatic OBS source management: keep the active route's source in scenes
    /// whose playlist has songs, switch sources when the audio route changes, and
    /// start playing when the source is auto-created in the active scene.
    pub auto_manage_obs_source: bool,
    /// OBS scene names excluded from automatic source management (exact names,
    /// normalized: trimmed, no blanks, no duplicates).
    #[serde(default)]
    pub source_excluded_scenes: Vec<String>,
    /// OBS audio tracks (`1..=6`) the app's source is mixed into for recording and
    /// streaming; normalized ascending without duplicates. Default Track 1.
    /// Lenient deserialization: out-of-range entries are dropped, wrong types fall
    /// back to `[1]` and a bad value never fails the whole settings file.
    #[serde(
        default = "default_obs_source_audio_tracks",
        deserialize_with = "deserialize_obs_source_audio_tracks"
    )]
    pub obs_source_audio_tracks: Vec<u8>,
}

fn default_obs_source_audio_tracks() -> Vec<u8> {
    vec![1]
}

/// Lenient `obs_source_audio_tracks` deserializer: a JSON array keeps only numeric
/// entries in `1..=6` (sorted, deduplicated by `normalize_audio_tracks`); an array
/// with entries but no valid track falls back to `[1]` (an explicit `[]` stays
/// empty); any non-array value (string/number/bool/null/object) falls back to `[1]`.
fn deserialize_obs_source_audio_tracks<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct TracksVisitor;

    impl<'de> serde::de::Visitor<'de> for TracksVisitor {
        type Value = Vec<u8>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a list of OBS audio tracks (1..=6)")
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Vec<u8>, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut raw: Vec<u8> = Vec::new();
            let mut any = false;
            while let Some(value) = seq.next_element::<serde_json::Value>()? {
                any = true;
                if let Some(track) = value.as_u64().and_then(|v| u8::try_from(v).ok()) {
                    raw.push(track);
                }
            }
            let normalized = normalize_audio_tracks(&raw);
            if normalized.is_empty() && any {
                Ok(default_obs_source_audio_tracks())
            } else {
                Ok(normalized)
            }
        }

        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Vec<u8>, E> {
            Ok(default_obs_source_audio_tracks())
        }
        fn visit_some<D2: serde::Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Vec<u8>, D2::Error> {
            deserialize_obs_source_audio_tracks(deserializer)
        }
        fn visit_map<A>(self, mut map: A) -> Result<Vec<u8>, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(default_obs_source_audio_tracks())
        }
    }

    deserializer.deserialize_any(TracksVisitor)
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
            output_device_selected: false,
            volume: 0.8,
            default_on_enter: OnEnter::Fresh,
            theme: "graphite".into(),
            minimize_to_tray: true,
            start_minimized: false,
            ytdlp_path: String::new(),
            library_view: ItemView::List,
            playlist_view: ItemView::List,
            scene_transition: SceneTransition::Crossfade,
            scene_transition_ms: 500,
            pause_crossfade: true,
            track_crossfade: true,
            shortcuts: ShortcutSettings::default(),
            item_scale: ItemScale::Mid,
            preview_device: None,
            preview_device_name: String::new(),
            preview_volume: 0.5,
            audio_route: AudioRoute::ObsPlugin,
            obs_install_path: None,
            auto_manage_obs_source: true,
            source_excluded_scenes: Vec::new(),
            obs_source_audio_tracks: vec![1],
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
        self.scene_transition_ms = self.scene_transition_ms.min(SCENE_TRANSITION_MAX_MS);
        self.shortcuts.normalize();
        self.preview_device_name = self.preview_device_name.trim().to_string();
        self.preview_device = self
            .preview_device
            .take()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
        if !self.preview_volume.is_finite() {
            self.preview_volume = 0.5;
        }
        self.preview_volume = self.preview_volume.clamp(0.0, 1.0);
        self.obs_install_path = self
            .obs_install_path
            .take()
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty());
        self.source_excluded_scenes = normalize_excluded_scenes(&self.source_excluded_scenes);
        self.obs_source_audio_tracks = normalize_audio_tracks(&self.obs_source_audio_tracks);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObsState {
    pub connected: bool,
    /// obs-websocket server version reported in the hello message (for example
    /// `5.5.0`) — not the OBS Studio version.
    pub version: String,
    pub scenes: Vec<String>,
    pub current_scene: Option<String>,
    pub error: Option<String>,
    pub setup_message: Option<String>,
    /// Whether the last `setup_message` reported success. Resets to `true` when
    /// `setup_message` is cleared (route change, disconnect, fresh connect).
    pub setup_ok: bool,
    /// OBS is currently streaming.
    pub streaming: bool,
    /// OBS is currently recording.
    pub recording: bool,
    /// Runtime presence/track view of the active route's OBS source (never persisted).
    pub source_presence: ObsSourcePresence,
    /// Runtime error from the last automatic source sync attempt (never persisted).
    /// Cleared on a successful sync, auto management off, route change, disconnect
    /// or reconnect.
    pub auto_source_error: Option<String>,
    /// True while automatic source management is suppressed after a successful
    /// manual source removal (never persisted). Cleared by an explicit manual setup,
    /// a route change, the auto-management toggle, or a disconnect.
    pub auto_source_suppressed: bool,
}

impl Default for ObsState {
    fn default() -> Self {
        ObsState {
            connected: false,
            version: String::new(),
            scenes: Vec::new(),
            current_scene: None,
            error: None,
            setup_message: None,
            setup_ok: true,
            streaming: false,
            recording: false,
            source_presence: ObsSourcePresence::default(),
            auto_source_error: None,
            auto_source_suppressed: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlayState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// Library preview playback state (auditioning a track through the preview output
/// device). Independent of the OBS/main playback in [`PlaybackView`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewView {
    pub track_id: Option<TrackId>,
    pub title: String,
    pub state: PlayState,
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

/// A decoded RGBA cover image (width * height * 4 bytes in `rgba`).
#[derive(Clone)]
pub struct CoverImage {
    pub width: u32,
    pub height: u32,
    pub rgba: std::sync::Arc<[u8]>,
}

impl std::fmt::Debug for CoverImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "CoverImage {{ width: {}, height: {}, bytes: {} }}",
            self.width,
            self.height,
            self.rgba.len()
        )
    }
}

/// State of a yt-dlp auto-install job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YtdlpInstallState {
    Downloading,
    Done,
    Failed,
}

/// Progress/result of a yt-dlp auto-install, surfaced in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtdlpInstallView {
    pub state: YtdlpInstallState,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub library: Library,
    pub playlists: Vec<Playlist>,
    pub settings: Settings,
    pub obs: ObsState,
    pub playback: PlaybackView,
    pub audio: AudioView,
    /// Library preview playback (independent of OBS/main playback).
    pub preview: PreviewView,
    pub jobs: Vec<JobView>,
    pub logs: Vec<LogLine>,
    pub covers: std::collections::BTreeMap<TrackId, std::sync::Arc<CoverImage>>,
    pub ytdlp_install: Option<YtdlpInstallView>,
    /// User themes loaded from `config/themes/`.
    pub custom_themes: Vec<CustomTheme>,
    /// Latest transient notice/result (theme actions, imports, failures).
    /// Kept as the newest entry for compatibility; prefer [`Self::recent_notices`].
    pub notice: Option<Notice>,
    /// Recent transient notices ordered oldest→newest (bounded to the last 8,
    /// includes the latest). Consumers can track `seq` to show each notice once.
    pub recent_notices: Vec<Notice>,
    /// Pipe link state to the direct OBS source plugin.
    pub plugin_link: PluginLinkView,
    /// OBS plugin discovery / install state.
    pub plugin_install: PluginInstallView,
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
                name: "Scene 1".into(),
                scene: Some("Scene 1".into()),
                mode: PlaybackMode::Shuffle,
                on_enter: OnEnter::Fresh,
                items: vec![1, 3, 5, 7],
                paused: false,
            },
            Playlist {
                id: 2,
                name: "Scene 2".into(),
                scene: Some("Scene 2".into()),
                mode: PlaybackMode::Ordered,
                on_enter: OnEnter::Resume,
                items: vec![2, 4, 6],
                paused: false,
            },
            Playlist {
                id: 3,
                name: "Scene 3".into(),
                scene: Some("Scene 3".into()),
                mode: PlaybackMode::Shuffle,
                on_enter: OnEnter::Restart,
                items: vec![8],
                paused: true,
            },
            Playlist {
                id: 4,
                name: "Scene 4".into(),
                scene: Some("Scene 4".into()),
                mode: PlaybackMode::Shuffle,
                on_enter: OnEnter::Fresh,
                items: vec![],
                paused: false,
            },
        ];
        // The demo showcase is a VB-Cable happy-path fixture (AudioView below names
        // the CABLE endpoint), so pin the route to Cable explicitly even though fresh
        // installs now default to the direct OBS plugin route.
        let settings = Settings {
            audio_route: AudioRoute::Cable,
            ..Settings::default()
        };
        Snapshot {
            library,
            playlists,
            settings,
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
                setup_ok: true,
                streaming: false,
                recording: false,
                source_presence: ObsSourcePresence::default(),
                auto_source_error: None,
                auto_source_suppressed: false,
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
            preview: PreviewView::default(),
            jobs: Vec::new(),
            logs: vec![
                LogLine {
                    level: "info".into(),
                    text: "Connected to OBS (WebSocket 5.5.0)".into(),
                },
                LogLine {
                    level: "info".into(),
                    text: "OBS scene: Scene 1 → playlist \"Scene 1\"".into(),
                },
                LogLine {
                    level: "info".into(),
                    text: "Playing: Neon Skyline".into(),
                },
            ],
            covers: Default::default(),
            ytdlp_install: None,
            custom_themes: Vec::new(),
            notice: None,
            recent_notices: Vec::new(),
            plugin_link: PluginLinkView::default(),
            plugin_install: PluginInstallView::default(),
        }
    }
}

/// Commands sent from the UI to the core.
// `SaveCustomTheme` carries its `ThemePalette` by value so the UI↔core command shape
// stays direct (commands are short-lived and not hot-path cloned).
#[allow(clippy::large_enum_variant)]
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

    // Library preview (auditioning through the preview output device)
    /// Start or restart previewing `track` at `settings.preview_volume`.
    PreviewTrack(TrackId),
    /// Stop and clear the Library preview.
    StopPreview,
    /// Live-update the preview volume and persist the setting.
    SetPreviewVolume(f32),

    // Playlists (one per OBS scene; created automatically from the scene list)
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
    /// Ask the engine to flush pending saves, stop playback/workers and exit;
    /// acknowledged on `ack` just before the engine loop leaves.
    Shutdown {
        ack: crossbeam_channel::Sender<()>,
    },
    RefreshObsScenes,
    SetupObsSource,
    /// Remove the app's OBS source for `route` (VB-Cable input or direct plugin
    /// source) from every scene. `route` is explicit so the result cannot race a
    /// concurrent audio-route change. The target input must match the exact name
    /// derived by [`obs_source_name`] for `route`; only top-level scene items of
    /// that exact source are removed (items inside OBS groups are left in place)
    /// and OBS inputs or the other route's source are never deleted or touched.
    RemoveObsSource {
        route: AudioRoute,
    },
    ReconnectObs,
    /// Switch where main playback audio goes (persisted in `settings.audio_route`).
    SetAudioRoute(AudioRoute),
    /// Validate and persist a user-chosen OBS installation folder (`None` = clear).
    SetObsInstallPath(Option<String>),
    /// Manual "Install / Upgrade plugin for OBS" action.
    InstallOrUpdatePlugin,
    /// Explicit confirmed plugin uninstall.
    UninstallPlugin,
    /// Explicit "Restart OBS now" action applying a pending plugin change.
    RestartObsForPlugin,

    // Extras
    /// Download and install the official Windows yt-dlp release beside the app.
    InstallYtdlp,
    /// Ask the core to load (and cache) the cover for one track.
    RequestCover(TrackId),

    // Themes
    /// Validate a theme JSON file and copy it into `config/themes/{id}.json`.
    ImportCustomTheme {
        path: PathBuf,
    },
    /// Re-scan `config/themes/`.
    ReloadCustomThemes,
    /// Create `config/themes/custom-theme.json` from the built-in Graphite palette.
    CreateCustomThemeTemplate,
    /// Delete one user theme by id.
    DeleteCustomTheme {
        id: String,
    },
    /// Validate a theme palette, save/update it as `config/themes/{id}.json`,
    /// reload custom themes and select it. Validation errors surface as an
    /// Error notice and leave the loaded themes and selection unchanged.
    SaveCustomTheme {
        id: String,
        palette: ThemePalette,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_actions_cover_every_binding() {
        assert_eq!(ShortcutAction::ALL.len(), 10);
        let mut s = ShortcutSettings::default();
        for action in ShortcutAction::ALL {
            assert!(!action.label().is_empty());
            assert!(!s.binding(action).is_empty(), "{action:?} has a default");
            assert!(s.is_enabled(action));
        }
        assert_eq!(ShortcutAction::ALL[0], ShortcutAction::PlayPause);
        assert_eq!(
            ShortcutAction::ALL[ShortcutAction::ALL.len() - 1],
            ShortcutAction::Quit
        );
        assert_eq!(ShortcutAction::Shortcuts.label(), "Keyboard shortcuts");
        assert_eq!(s.shortcuts, "f2");
        assert!(ShortcutAction::GlobalPlayPause.is_global());
        assert!(!ShortcutAction::PlayPause.is_global());
        assert!(!ShortcutAction::Shortcuts.is_global());
        assert!(!ShortcutAction::Quit.is_global());

        *s.binding_mut(ShortcutAction::Help) = "  F5 ".into();
        s.normalize();
        assert_eq!(s.binding(ShortcutAction::Help), "f5");
        s.global_play_pause_enabled = false;
        assert!(!s.is_enabled(ShortcutAction::GlobalPlayPause));
        s.reset_defaults();
        assert_eq!(s, ShortcutSettings::default());
    }

    #[test]
    fn canonical_shortcut_binding_resolves_aliases_and_rejects_invalid() {
        let cases: &[(&str, Option<&str>)] = &[
            ("control+alt+p", Some("ctrl+alt+p")),
            ("alt+ctrl+p", Some("ctrl+alt+p")),
            ("ctrl + alt + p", Some("ctrl+alt+p")),
            ("  CONTROL + Option + P  ", Some("ctrl+alt+p")),
            ("option+control+shift+a", Some("ctrl+alt+shift+a")),
            ("Shift+Control+A", Some("ctrl+shift+a")),
            ("Win+Spacebar", Some("super+space")),
            ("meta + x", Some("super+x")),
            ("command+win+x", None),
            ("Ctrl+, ", Some("ctrl+comma")),
            ("ctrl+.", Some("ctrl+period")),
            ("backquOTE", Some("backquote")),
            ("~", Some("backquote")),
            ("f12", Some("f12")),
            ("", None),
            ("   ", None),
            ("ctrl+ctrl+a", None),
            ("control+alt+alt+p", None),
            ("ctrl+a+b", None),
            ("f25", None),
            ("f01", None),
            ("ctrl+unknown", None),
            ("ctrl++", None),
            ("+", None),
            ("ctrl + ", None),
            ("windows+opt+cmd?+x", None),
        ];
        for &(raw, expected) in cases {
            assert_eq!(
                canonical_shortcut_binding(raw).as_deref(),
                expected,
                "canonical_shortcut_binding({raw:?})"
            );
        }
    }

    #[test]
    fn shortcut_normalize_canonicalizes_valid_aliases_and_keeps_invalid_trimmed() {
        let mut s = ShortcutSettings {
            play_pause: " Control + Option + P ".into(),
            global_play_pause: "alt + ctrl + shift + q".into(),
            next: " Win + Spacebar ".into(),
            prev: "ctrl + ctrl + a".into(),
            stop: "  ".into(),
            ..ShortcutSettings::default()
        };
        s.normalize();
        assert_eq!(s.play_pause, "ctrl+alt+p");
        assert_eq!(s.global_play_pause, "ctrl+alt+shift+q");
        assert_eq!(s.next, "super+space");
        assert_eq!(s.prev, "ctrl + ctrl + a");
        assert_eq!(s.stop, "");
    }

    #[test]
    fn builtin_theme_ids_are_reserved() {
        assert_eq!(BUILTIN_THEME_IDS.len(), 11);
        for id in BUILTIN_THEME_IDS {
            assert!(is_builtin_theme_id(id));
            assert!(is_builtin_theme_id(&format!("  {} ", id.to_uppercase())));
        }
        // The six promoted themes are reserved built-in ids now.
        for id in [
            "ember",
            "mosslight",
            "foundry",
            "nordic-frost",
            "oatgrass",
            "lavender-haze",
        ] {
            assert!(
                is_builtin_theme_id(id),
                "{id} must be a reserved built-in id"
            );
            assert!(is_builtin_theme_id(&format!(" {}", id.to_uppercase())));
        }
        assert!(!is_builtin_theme_id("custom-theme"));
        assert!(!is_builtin_theme_id(""));
    }

    fn luminance(hex: &str) -> f64 {
        let channel = |offset: usize| {
            let value = u8::from_str_radix(&hex[offset..offset + 2], 16)
                .expect("built-in palette hex must be #RRGGBB") as f64
                / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
    }

    fn contrast(a: &str, b: &str) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn builtin_palettes_are_complete_and_lookup_is_case_insensitive() {
        assert_eq!(BUILTIN_PALETTES.len(), 11);
        assert_eq!(BUILTIN_PALETTES.len(), BUILTIN_THEME_IDS.len());
        assert_eq!(BUILTIN_PALETTES[0].id, "graphite");
        for (palette, id) in BUILTIN_PALETTES.iter().zip(BUILTIN_THEME_IDS) {
            assert_eq!(palette.id, id);
            assert!(is_builtin_theme_id(palette.id));
            assert!(!palette.name.is_empty());
            let found = builtin_palette(&format!("  {} ", palette.id.to_ascii_uppercase()))
                .expect("built-in id resolves");
            assert_eq!(found.id, palette.id);
            assert_eq!(found.name, palette.name);
        }
        assert_eq!(builtin_palette(" graphite ").unwrap().id, "graphite");
        assert!(builtin_palette("").is_none());
        assert!(builtin_palette("custom-theme").is_none());
        // Promoted themes resolve to their exact ids/names and light/dark flag.
        assert_eq!(builtin_palette(" Ember ").unwrap().name, "Ember");
        assert!(!builtin_palette("ember").unwrap().light);
        assert_eq!(builtin_palette("mosslight").unwrap().name, "Mosslight");
        assert!(!builtin_palette("mosslight").unwrap().light);
        assert_eq!(builtin_palette("foundry").unwrap().name, "Foundry");
        assert!(!builtin_palette("foundry").unwrap().light);
        assert_eq!(
            builtin_palette("nordic-frost").unwrap().name,
            "Nordic Frost"
        );
        assert!(builtin_palette("nordic-frost").unwrap().light);
        assert_eq!(builtin_palette("oatgrass").unwrap().name, "Oatgrass");
        assert!(builtin_palette("oatgrass").unwrap().light);
        assert_eq!(
            builtin_palette("lavender-haze").unwrap().name,
            "Lavender Haze"
        );
        assert!(builtin_palette("lavender-haze").unwrap().light);
    }

    #[test]
    fn builtin_muted_and_faint_pass_wcag_aa_and_keep_text_hierarchy() {
        for palette in &BUILTIN_PALETTES {
            for (token, color) in [("muted", palette.muted), ("faint", palette.faint)] {
                for (surface, bg) in [
                    ("bg", palette.bg),
                    ("panel", palette.panel),
                    ("panel_deep", palette.panel_deep),
                    ("card", palette.card),
                    ("card_hover", palette.card_hover),
                ] {
                    let ratio = contrast(color, bg);
                    assert!(
                        ratio >= 4.5,
                        "{} {token} on {surface} is {ratio:.2}:1 (needs >= 4.5)",
                        palette.id
                    );
                }
            }
            for surface in [palette.panel, palette.card, palette.card_hover] {
                let text = contrast(palette.text, surface);
                let muted = contrast(palette.muted, surface);
                let faint = contrast(palette.faint, surface);
                assert!(
                    text > muted && muted > faint,
                    "{} hierarchy broken: text {text:.2} muted {muted:.2} faint {faint:.2}",
                    palette.id
                );
            }
        }
    }

    #[test]
    fn enabled_conflict_flags_only_other_enabled_actions() {
        let mut s = ShortcutSettings {
            global_play_pause_enabled: false,
            play_pause: "ctrl+alt+p".into(),
            ..ShortcutSettings::default()
        };
        // Re-enabling the global shortcut now collides with the local Play/Pause.
        assert_eq!(
            s.enabled_conflict(ShortcutAction::GlobalPlayPause, "ctrl+alt+p"),
            Some(ShortcutAction::PlayPause)
        );
        assert_eq!(
            s.enabled_conflict(ShortcutAction::GlobalPlayPause, " Ctrl+Alt+P "),
            Some(ShortcutAction::PlayPause)
        );
        // While global is disabled, binding it locally collides with nothing.
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "ctrl+alt+p"),
            None
        );
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "ctrl+shift+x"),
            None
        );
        // Once enabled, the collision is reported from either side.
        s.global_play_pause_enabled = true;
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "ctrl+alt+p"),
            Some(ShortcutAction::GlobalPlayPause)
        );
        // Empty bindings and an action's own binding never conflict.
        s.help = String::new();
        assert_eq!(
            s.enabled_conflict(ShortcutAction::GlobalPlayPause, ""),
            None
        );
        assert_eq!(s.enabled_conflict(ShortcutAction::Shortcuts, "   "), None);
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "ctrl+alt+p"),
            Some(ShortcutAction::GlobalPlayPause)
        );
        let defaults = ShortcutSettings::default();
        for action in ShortcutAction::ALL {
            assert_eq!(
                defaults.enabled_conflict(action, defaults.binding(action)),
                None,
                "{action:?}"
            );
        }
    }

    #[test]
    fn enabled_conflict_canonicalizes_aliases_on_both_sides() {
        let mut s = ShortcutSettings {
            global_play_pause_enabled: false,
            play_pause: " Control + Option + P ".into(),
            ..ShortcutSettings::default()
        };
        // Self excluded while global is disabled; stored alias matches canonical candidate.
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "alt+ctrl+p"),
            None
        );
        assert_eq!(
            s.enabled_conflict(ShortcutAction::GlobalPlayPause, "ctrl+alt+p"),
            Some(ShortcutAction::PlayPause)
        );
        assert_eq!(
            s.enabled_conflict(ShortcutAction::GlobalPlayPause, "alt + control + p"),
            Some(ShortcutAction::PlayPause)
        );
        // Same chord once global is enabled conflicts from either side through aliases.
        s.global_play_pause_enabled = true;
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "alt+ctrl+p"),
            Some(ShortcutAction::GlobalPlayPause)
        );
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, " CTRL + ALT + P "),
            Some(ShortcutAction::GlobalPlayPause)
        );
        // Different chords, duplicates/invalid or empty candidates never conflict.
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "ctrl+shift+p"),
            None
        );
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "ctrl+ctrl+p"),
            None
        );
        assert_eq!(
            s.enabled_conflict(ShortcutAction::GlobalPlayPause, "alt+alt+ctrl+p"),
            None
        );
        assert_eq!(s.enabled_conflict(ShortcutAction::PlayPause, ""), None);
        assert_eq!(s.enabled_conflict(ShortcutAction::PlayPause, "   "), None);
        // Stored canonical binding matches an aliased candidate too.
        s.global_play_pause = "alt + control + shift + q".into();
        s.play_pause = "ctrl+alt+shift+q".into();
        assert_eq!(
            s.enabled_conflict(ShortcutAction::PlayPause, "alt+ctrl+shift+q"),
            Some(ShortcutAction::GlobalPlayPause)
        );
    }

    #[test]
    fn item_scale_default_serde_and_presets() {
        let defaults = Settings::default();
        assert_eq!(defaults.item_scale, ItemScale::Mid);
        assert_eq!(ItemScale::default(), ItemScale::Mid);

        assert_eq!(
            ItemScale::ALL,
            [ItemScale::Small, ItemScale::Mid, ItemScale::Large]
        );
        assert_eq!(ItemScale::Small.label(), "Small");
        assert_eq!(ItemScale::Mid.label(), "Mid");
        assert_eq!(ItemScale::Large.label(), "Large");
        assert_eq!(ItemScale::Small.factor(), 0.85);
        assert_eq!(ItemScale::Mid.factor(), 1.0);
        assert_eq!(ItemScale::Large.factor(), 1.25);

        for (scale, json) in [
            (ItemScale::Small, "\"small\""),
            (ItemScale::Mid, "\"mid\""),
            (ItemScale::Large, "\"large\""),
        ] {
            assert_eq!(serde_json::to_string(&scale).unwrap(), json);
            assert_eq!(serde_json::from_str::<ItemScale>(json).unwrap(), scale);
        }

        let mut s = Settings {
            item_scale: ItemScale::Large,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.item_scale, ItemScale::Large);
    }

    #[test]
    fn preview_settings_defaults_and_serde_missing_fields() {
        let defaults = Settings::default();
        assert_eq!(defaults.preview_device, None);
        assert_eq!(defaults.preview_device_name, "");
        assert_eq!(defaults.preview_volume, 0.5);
        assert!(!defaults.output_device_selected);

        // Old settings JSON without the preview fields uses the defaults above.
        let old: Settings = serde_json::from_str(r#"{ "volume": 0.8 }"#).unwrap();
        assert_eq!(old.preview_device, None);
        assert_eq!(old.preview_device_name, "");
        assert_eq!(old.preview_volume, 0.5);
        assert!(!old.output_device_selected);

        let preview = PreviewView::default();
        assert_eq!(preview.track_id, None);
        assert_eq!(preview.title, "");
        assert_eq!(preview.state, PlayState::Stopped);
    }

    #[test]
    fn preview_settings_normalize_clamps_and_trims() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut s = Settings {
                preview_volume: bad,
                ..Settings::default()
            };
            s.normalize();
            assert_eq!(s.preview_volume, 0.5, "{bad:?}");
        }
        for (input, expected) in [(-0.5, 0.0), (1.5, 1.0), (0.0, 0.0), (1.0, 1.0)] {
            let mut s = Settings {
                preview_volume: input,
                ..Settings::default()
            };
            s.normalize();
            assert_eq!(s.preview_volume, expected, "{input}");
        }
        // Normal values are preserved and the device fields are trimmed.
        let mut s = Settings {
            preview_device: Some("  {device-id}  ".into()),
            preview_device_name: "  Speakers  ".into(),
            preview_volume: 0.25,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.preview_device.as_deref(), Some("{device-id}"));
        assert_eq!(s.preview_device_name, "Speakers");
        assert_eq!(s.preview_volume, 0.25);

        // Blank device ids collapse to None (system default).
        for blank in ["", "   "] {
            let mut s = Settings {
                preview_device: Some(blank.into()),
                ..Settings::default()
            };
            s.normalize();
            assert_eq!(s.preview_device, None, "{blank:?}");
        }
    }

    #[test]
    fn audio_track_helpers_normalize_toggle_and_label() {
        assert_eq!(OBS_AUDIO_TRACK_COUNT, 6);
        assert_eq!(normalize_audio_tracks(&[]), Vec::<u8>::new());
        assert_eq!(
            normalize_audio_tracks(&[6, 0, 2, 2, 7, 4, 1]),
            vec![1, 2, 4, 6]
        );
        assert_eq!(normalize_audio_tracks(&[9, 10]), Vec::<u8>::new());

        assert_eq!(toggle_audio_track(&[1], 1), Vec::<u8>::new());
        assert_eq!(toggle_audio_track(&[], 4), vec![4]);
        assert_eq!(toggle_audio_track(&[1, 2], 5), vec![1, 2, 5]);
        assert_eq!(toggle_audio_track(&[1, 2, 5], 2), vec![1, 5]);
        assert_eq!(toggle_audio_track(&[1], 0), vec![1]);
        assert_eq!(toggle_audio_track(&[1], 7), vec![1]);

        assert_eq!(audio_tracks_label(&[]), "No tracks");
        assert_eq!(audio_tracks_label(&[3]), "Track 3");
        assert_eq!(audio_tracks_label(&[4, 1, 4]), "Track 1, Track 4");
    }

    #[test]
    fn obs_source_audio_tracks_deserialization_is_tolerant() {
        for (raw, want) in [
            (r#"{"obs_source_audio_tracks":[2,4,2]}"#, vec![2u8, 4]),
            (r#"{"obs_source_audio_tracks":[6,1]}"#, vec![1, 6]),
            (r#"{"obs_source_audio_tracks":[-1]}"#, vec![1]),
            (r#"{"obs_source_audio_tracks":[300]}"#, vec![1]),
            (r#"{"obs_source_audio_tracks":[0,7]}"#, vec![1]),
            (r#"{"obs_source_audio_tracks":["2",null,3]}"#, vec![3]),
            (r#"{"obs_source_audio_tracks":[]}"#, Vec::new()),
            (r#"{"obs_source_audio_tracks":"2"}"#, vec![1]),
            (r#"{"obs_source_audio_tracks":5}"#, vec![1]),
            (r#"{"obs_source_audio_tracks":null}"#, vec![1]),
            (r#"{"obs_source_audio_tracks":true}"#, vec![1]),
            (r#"{"obs_source_audio_tracks":{"1":true}}"#, vec![1]),
            (r#"{}"#, vec![1]),
        ] {
            let settings: Settings = serde_json::from_str(raw).unwrap();
            assert_eq!(
                settings.obs_source_audio_tracks, want,
                "deserializing {raw}"
            );
        }

        // A bad track value keeps every other field of the settings object.
        let settings: Settings = serde_json::from_str(
            r#"{"obs_source_audio_tracks":[-1],"volume":0.3,"theme":"mocha","obs_source_name":"My Tunes"}"#,
        )
        .unwrap();
        assert_eq!(settings.obs_source_audio_tracks, vec![1]);
        assert_eq!(settings.volume, 0.3);
        assert_eq!(settings.theme, "mocha");
        assert_eq!(settings.obs_source_name, "My Tunes");

        // Valid selections still round-trip as a plain array.
        let mut settings = Settings {
            obs_source_audio_tracks: vec![2, 4],
            ..Settings::default()
        };
        settings.normalize();
        let json = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.obs_source_audio_tracks, vec![2, 4]);
    }

    #[test]
    fn excluded_scene_helpers_trim_dedupe_and_toggle() {
        assert_eq!(
            normalize_excluded_scenes(&[
                " Scene 1 ".into(),
                "".into(),
                "Scene 1".into(),
                "Scene 2".into()
            ]),
            vec!["Scene 1", "Scene 2"]
        );
        let mut list = vec!["Scene 2".to_string()];
        assert!(set_scene_excluded(&mut list, " Scene 1 ", true));
        assert_eq!(list, vec!["Scene 2", "Scene 1"]);
        assert!(
            !set_scene_excluded(&mut list, "Scene 1", true),
            "already excluded"
        );
        assert!(set_scene_excluded(&mut list, "Scene 2", false));
        assert_eq!(list, vec!["Scene 1"]);
        assert!(!set_scene_excluded(&mut list, "   ", true));
    }

    #[test]
    fn source_presence_helpers_report_present_and_disabled_scenes() {
        let presence = ObsSourcePresence {
            source_found: true,
            present_scenes: vec!["Scene 1".into(), "Scene 2".into()],
            disabled_scenes: vec!["Scene 2".into()],
        };
        assert!(presence.present_in("Scene 1"));
        assert!(
            presence.present_in("Scene 2"),
            "disabled scenes are still present"
        );
        assert!(presence.enabled_in("Scene 1"));
        assert!(!presence.enabled_in("Scene 2"));
        assert!(!presence.disabled_in("Scene 1"));
        assert!(presence.disabled_in("Scene 2"));
        assert!(!presence.present_in("Scene 3"));
        assert!(!presence.enabled_in("Scene 3"));
        let missing = ObsSourcePresence::default();
        assert!(!missing.source_found);
        assert!(!missing.present_in("Scene 1"));
    }

    #[test]
    fn audio_route_round_trips_and_unknown_values_fall_back_to_obs_plugin() {
        assert_eq!(AudioRoute::default(), AudioRoute::ObsPlugin);

        for (route, json) in [
            (AudioRoute::Cable, "\"cable\""),
            (AudioRoute::ObsPlugin, "\"obs_plugin\""),
        ] {
            assert_eq!(serde_json::to_string(&route).unwrap(), json);
            assert_eq!(serde_json::from_str::<AudioRoute>(json).unwrap(), route);
        }

        // Unknown strings fall back to the default ObsPlugin instead of failing.
        for raw in [
            "\"unknown\"",
            "\"\"",
            "\"  \"",
            "\"OBS_PLUGIN\"",
            "\"obs-plugin\"",
            "null",
        ] {
            assert_eq!(
                serde_json::from_str::<AudioRoute>(raw).unwrap(),
                AudioRoute::ObsPlugin,
                "{raw}"
            );
        }

        // Non-string JSON values never fail the parse (they must not quarantine
        // the whole settings file): they fall back to ObsPlugin.
        for raw in [
            "5",
            "-3",
            "1.5",
            "true",
            "false",
            "[]",
            "[1, 2]",
            "[null]",
            "{}",
            r#"{"cable": true}"#,
        ] {
            assert_eq!(
                serde_json::from_str::<AudioRoute>(raw).unwrap(),
                AudioRoute::ObsPlugin,
                "{raw}"
            );
        }

        // A non-string route in a Settings object still keeps the other fields.
        let settings: Settings = serde_json::from_str(
            r#"{ "audio_route": 5, "volume": 0.6, "theme": "mocha", "obs_source_name": "My Tunes" }"#,
        )
        .unwrap();
        assert_eq!(settings.audio_route, AudioRoute::ObsPlugin);
        assert_eq!(settings.volume, 0.6);
        assert_eq!(settings.theme, "mocha");
        assert_eq!(settings.obs_source_name, "My Tunes");
    }

    #[test]
    fn obs_source_name_trims_and_suffixes_per_route() {
        assert_eq!(
            crate::api::obs_source_name("Scene Music", AudioRoute::Cable),
            "Scene Music"
        );
        assert_eq!(
            crate::api::obs_source_name("Scene Music", AudioRoute::ObsPlugin),
            "Scene Music (Direct)"
        );

        // Surrounding whitespace is trimmed for both routes.
        assert_eq!(
            crate::api::obs_source_name("  Chiptune  ", AudioRoute::Cable),
            "Chiptune"
        );
        assert_eq!(
            crate::api::obs_source_name("  Chiptune  ", AudioRoute::ObsPlugin),
            "Chiptune (Direct)"
        );

        // Blank/whitespace-only bases fall back to "Scene Music".
        for blank in ["", "   ", "\t"] {
            assert_eq!(
                crate::api::obs_source_name(blank, AudioRoute::Cable),
                "Scene Music",
                "{blank:?}"
            );
            assert_eq!(
                crate::api::obs_source_name(blank, AudioRoute::ObsPlugin),
                "Scene Music (Direct)",
                "{blank:?}"
            );
        }
    }

    #[test]
    fn obs_state_defaults_setup_ok_true() {
        let obs = ObsState::default();
        assert!(obs.setup_ok);
        assert_eq!(obs.setup_message, None);
        assert_eq!(obs.auto_source_error, None);
        assert!(!obs.auto_source_suppressed);
        let demo = Snapshot::demo();
        assert!(demo.obs.setup_ok);
        assert_eq!(demo.obs.auto_source_error, None);
        assert!(!demo.obs.auto_source_suppressed);
    }

    #[test]
    fn f01_settings_defaults_serde_and_normalize() {
        let defaults = Settings::default();
        assert_eq!(defaults.audio_route, AudioRoute::ObsPlugin);
        assert_eq!(defaults.obs_install_path, None);
        // The demo showcase fixture is a coherent VB-Cable happy path.
        let demo = Snapshot::demo();
        assert_eq!(demo.settings.audio_route, AudioRoute::Cable);
        assert!(demo.audio.device_name.contains("CABLE"));

        // A settings object without `audio_route` (fresh/v7 shape) uses the default.
        let old: Settings = serde_json::from_str(r#"{ "volume": 0.8 }"#).unwrap();
        assert_eq!(old.audio_route, AudioRoute::ObsPlugin);
        assert_eq!(old.obs_install_path, None);

        let cable: Settings = serde_json::from_str(r#"{ "audio_route": "cable" }"#).unwrap();
        assert_eq!(cable.audio_route, AudioRoute::Cable);

        let plugin: Settings = serde_json::from_str(
            r#"{ "audio_route": "obs_plugin", "obs_install_path": "  C:/Program Files/obs-studio  " }"#,
        )
        .unwrap();
        assert_eq!(plugin.audio_route, AudioRoute::ObsPlugin);
        assert_eq!(
            plugin.obs_install_path.as_deref(),
            Some("  C:/Program Files/obs-studio  ")
        );
        let mut plugin = plugin;
        plugin.normalize();
        assert_eq!(
            plugin.obs_install_path.as_deref(),
            Some("C:/Program Files/obs-studio")
        );
        assert_eq!(plugin.audio_route, AudioRoute::ObsPlugin);

        let unknown: Settings =
            serde_json::from_str(r#"{ "audio_route": "bogus_route" }"#).unwrap();
        assert_eq!(unknown.audio_route, AudioRoute::ObsPlugin);

        for blank in ["", "   "] {
            let mut s = Settings {
                obs_install_path: Some(blank.into()),
                ..Settings::default()
            };
            s.normalize();
            assert_eq!(s.obs_install_path, None, "{blank:?}");
        }
    }

    #[test]
    fn f01_plugin_view_defaults() {
        let link = PluginLinkView::default();
        assert_eq!(link.state, PluginLinkState::Listening);
        assert_eq!(link.plugin_version, None);
        assert_eq!(link.protocol, None);
        assert_eq!(link.obs_version, None);
        assert_eq!(link.detail, None);
        assert_eq!(link.stats, None);

        let install = PluginInstallView::default();
        assert_eq!(install.bundled_plugin_version, "0.1.0");
        assert!(install.obs.is_empty());
        assert_eq!(install.selected_obs_path, None);
        assert_eq!(install.state, PluginInstallState::Idle);
        assert_eq!(install.detail, None);
        assert!(install.targets.is_empty());
        assert_eq!(install.pending, None);

        let snap = Snapshot::default();
        assert_eq!(snap.plugin_link, PluginLinkView::default());
        assert_eq!(snap.plugin_install, PluginInstallView::default());
        assert!(!snap.obs.streaming);
        assert!(!snap.obs.recording);

        let demo = Snapshot::demo();
        assert_eq!(demo.plugin_link, PluginLinkView::default());
        assert_eq!(demo.plugin_install.bundled_plugin_version, "0.1.0");
    }
}
