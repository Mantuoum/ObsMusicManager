//! Design tokens, built-in palettes and how they are applied to the Rune UI.
//!
//! # Design tokens
//!
//! [`Space`], [`Radius`], [`Heights`] and [`Widths`] are the single source of truth for spacing,
//! corner radii, control heights and fixed layout widths. Every UI spacing/padding/gap/radius/
//! control height should use them instead of raw numbers, and layout widths should use
//! [`Widths`] where a token exists.
//!
//! # Box card geometry
//!
//! Box cards are `COVER_CARD_W` wide with `card_pad` padding on every side, so the content box
//! is `card_width - 2 * card_pad` wide. `COVER_GRID` equals that content width (at 100%:
//! 124 - 2 * 6 = 112), so the square cover, title block and meta row share the same left/right
//! edges and the padding is equal on all four sides at every item scale. Outer cards use
//! `Radius::XL`, inner covers and rows use `Radius::MD` (media-inside-card standard).
//!
//! [`ItemMetrics`] scales the Library and Scene Playlist item layouts (rows, cards, covers,
//! titles, tags and metadata) by the factor of the user's shared item-scale preset
//! (`ItemScale::Small` / `Mid` / `Large`, default `Mid`). Its only raw base value is the
//! 20 pt base line height of rune-kit's `ui_medium` text style.
//!
//! # Palettes and how they are applied
//!
//! The eleven built-in palettes (`graphite`, `macchiato`, `mocha`, `frappe`, `ember`,
//! `mosslight`, `foundry`, `latte`, `nordic-frost`, `oatgrass`, `lavender-haze`) live in
//! `crate::api::BUILTIN_PALETTES` (single source of truth shared with the custom-theme template
//! and the settings UI), each with the exact hex tokens (`bg`, `panel`, `panel_deep`, `card`,
//! `card_hover`, `field`, `border`, `border_soft`, `text`, `muted`, `faint`, `accent`,
//! `accent_soft`, `purple`, `amber`, `red`). [`palette`] resolves a built-in id through
//! `crate::api::builtin_palette` and converts it to [`Pal`] (unknown names fall back to
//! Graphite). [`THEMES`] lists the picker ids and labels from the same API table.
//!
//! Custom themes (`Snapshot::custom_themes`, each a `CustomTheme` with the same token set as
//! hex strings) are resolved in memory by [`resolve_palette`] / [`custom_palette`]; this module
//! performs no disk I/O and does not know where the files live.
//!
//! Two layers consume the palette:
//! 1. **Rune-kit components** (`Button`, `TextInput`, `Switch`, `Slider`, `Select`, `Dialog`,
//!    ...) read a `rune_kit::Kit`. `make_kit` starts from `Kit::from_palette(PaletteSeed { bg,
//!    fg: text, accent })` so radii/typography/elevation stay sane, then overwrites the
//!    semantic palette tokens (`Kit::c`) with the palette colours (panel/card/border/text/
//!    accent/status colours, hover/press overlays) and maps `KitRadius` onto our [`Radius`]
//!    tokens.
//! 2. **Custom chrome** (shell, panel bodies, rows, transport/status bars, settings cards) is
//!    painted directly with `Pal` colours via `El::fill` / `El::border` / `El::color`.
//!
//! `AppState` caches `pal`, `kit` and `theme_name`; `poll` rebuilds them whenever
//! `Snapshot::settings.theme` changes (or a theme click applies locally at once, see
//! `pending_theme`). Headless `--scene theme-*` snapshots override the same fields so every
//! screen can be rendered in every built-in theme without a live core.

use rune::{color::hex, Color, TextStyle};
use rune_kit::{
    ButtonMetrics, BySize, ControlSize, DialogMetrics, IconButtonMetrics, Kit, PaletteSeed,
    Radius as KitRadius, StateColors,
};

use crate::api::{builtin_palette, BuiltinPalette, CustomTheme, BUILTIN_PALETTES};

/// Spacing scale (padding, gaps, margins) in points. Single source of truth for all UI spacing.
pub struct Space;
impl Space {
    pub const XXS: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 6.0;
    pub const MD: f32 = 8.0;
    pub const LG: f32 = 12.0;
    pub const XL: f32 = 16.0;
    pub const XXL: f32 = 24.0;
}

/// Corner radius scale in points. `PILL` makes fully rounded capsules.
pub struct Radius;
impl Radius {
    pub const SM: f32 = 4.0;
    pub const MD: f32 = 6.0;
    pub const LG: f32 = 8.0;
    pub const XL: f32 = 10.0;
    pub const XXL: f32 = 14.0;
    pub const PILL: f32 = 999.0;
}

/// Fixed control and bar heights (also the dock pane minimum width) in points.
pub struct Heights;
impl Heights {
    pub const TOP_BAR: f32 = 40.0;
    pub const DIVIDER: f32 = 1.0;
    pub const PANEL_HEADER: f32 = 34.0;
    pub const ROW: f32 = 34.0;
    pub const BUTTON_SM: f32 = 26.0;
    pub const BUTTON_MD: f32 = 30.0;
    pub const TRANSPORT: f32 = 78.0;
    pub const TRANSPORT_BUTTON: f32 = 38.0;
    pub const STATUS: f32 = 28.0;
    pub const COVER_LIST: f32 = 28.0;
    /// Box-grid cover edge. Chosen so `COVER_CARD_W - 2 * Space::SM == COVER_GRID` (124 - 12 =
    /// 112): the cover fills the card's content box exactly, leaving equal `card_pad` padding
    /// on all four sides (no extra horizontal inset).
    pub const COVER_GRID: f32 = 112.0;
    pub const COVER_CARD_W: f32 = 124.0;
    pub const MIN_PANE: f32 = 220.0;
    pub const DIALOG_LOG_H: f32 = 480.0;
    /// Standard Settings push button (all Settings tabs, via [`settings_kit`]).
    pub const SETTINGS_BUTTON: f32 = 38.0;
    /// Compact Settings push button (quiet row actions such as the sidebar Help link).
    pub const SETTINGS_BUTTON_SM: f32 = 34.0;
    /// Large Settings button: wizard Back / Continue navigation and prominent secondary actions.
    pub const SETTINGS_BUTTON_LG: f32 = 40.0;
    /// Settings square icon button (delete controls, row actions).
    pub const SETTINGS_ICON_BUTTON: f32 = 38.0;
    /// Settings sidebar tab row height.
    pub const SETTINGS_NAV_ROW: f32 = 40.0;
    /// Wizard primary call-to-action button (the one big action on the current step).
    pub const WIZARD_CTA: f32 = 44.0;
    /// Round step badge in the wizard panel header (step number or completed check).
    pub const WIZARD_BADGE: f32 = 44.0;
    /// Completed "You're set up" check badge on the summary card.
    pub const WIZARD_DONE_BADGE: f32 = 48.0;
    /// Compact checklist row and quiet tile action hit height (36 px, one step below the
    /// standard Settings button).
    pub const SETUP_ROW: f32 = 36.0;
    /// Dialog action buttons (Cancel / confirm) and the dialog header close icon button in the
    /// app kit (28 px, up from rune-kit's 24 px regular size).
    pub const DIALOG_BUTTON: f32 = 28.0;
    /// Checklist number/check circle and selected-route check disc (22 px).
    pub const CHECK_BADGE: f32 = 22.0;
    /// Status pill height on setup card badges and Done action tiles (24 px).
    pub const STATUS_PILL: f32 = 24.0;
    /// Done action-tile header icon badge (32 px square).
    pub const TILE_BADGE: f32 = 32.0;
    /// Audio-route tile header icon badge (36 px square).
    pub const ROUTE_BADGE: f32 = 36.0;
    /// Setup card progress bar segment height (4 px).
    pub const PROGRESS_BAR: f32 = 4.0;
}

/// Fixed layout widths in points (navigation, pickers, sliders, labels, content columns and
/// toasts) that are not spacing, control heights or pane minimums.
pub struct Widths;
impl Widths {
    pub const SETTINGS_NAV: f32 = 176.0;
    pub const SETTINGS_CONTENT: f32 = 760.0;
    pub const FIELD_PORT: f32 = 120.0;
    pub const SELECT_DEVICE: f32 = 360.0;
    /// One built-in theme card in the 4-column Appearance grid (4 + 4 + 3 cards).
    pub const THEME_CARD: f32 = 160.0;
    /// Hex colour input in the Theme maker editor rows.
    pub const FIELD_HEX: f32 = 96.0;
    /// "Start from" palette picker in the Theme maker editor.
    pub const SELECT_THEME_BASE: f32 = 200.0;
    /// Mini sidebar width inside the Theme maker live preview.
    pub const THEME_PREVIEW_SIDE: f32 = 88.0;
    pub const SLIDER_TRANSITION: f32 = 260.0;
    pub const SLIDER_AUDIO: f32 = 260.0;
    pub const SLIDER_VOLUME: f32 = 88.0;
    pub const TIME_LABEL: f32 = 48.0;
    pub const DURATION: f32 = 42.0;
    pub const INDEX: f32 = 22.0;
    pub const VOLUME_LABEL: f32 = 34.0;
    pub const HELP_SIDE: f32 = 200.0;
    pub const HELP_CONTENT: f32 = 880.0;
    pub const STATUS_LOG: f32 = 46.0;
    pub const TOAST_MAX: f32 = 560.0;
    pub const CAPTION_BUTTON: f32 = 40.0;
    pub const DIALOG_SM: f32 = 440.0;
    pub const DIALOG_LOG_W: f32 = 760.0;
    pub const PLAYLIST_ON_ENTER: f32 = 210.0;
    /// Left indent of the ungrouped header matching the group toggle's disclosure chevron.
    pub const GROUP_INDENT: f32 = 11.0;
}

/// Base line height (points) of item text at 100% scale; matches rune-kit's `ui_medium`
/// base line height. Documented here because rune-kit styles are the source of the value.
const ITEM_BASE_LINE_HEIGHT: f32 = 20.0;
/// Box card titles reserve two lines so every card in a row has the same height.
const ITEM_TITLE_LINES: f32 = 2.0;
/// Documented lower bound for the item-scale factor (the `Small` preset sits above it).
const ITEM_SCALE_MIN: f32 = 0.8;
/// Documented upper bound for the item-scale factor (the `Large` preset sits below it).
const ITEM_SCALE_MAX: f32 = 1.5;
/// Default factor for non-finite input (100%, the `Mid` preset).
const ITEM_SCALE_DEFAULT: f32 = 1.0;

/// Scaled item-layout metrics for the Library and Scene Playlist panels.
///
/// Every geometry value is derived from [`Space`], [`Heights`] and [`Widths`] tokens multiplied
/// by [`ItemMetrics::scale`] (clamped to 0.8..=1.5, non-finite values become `1.0`). Use
/// [`ItemMetrics::text`] to scale a rune-kit text style and [`ItemMetrics::size`] for any
/// other base dimension (icons, dots, radii).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemMetrics {
    pub scale: f32,
    pub row_height: f32,
    pub cover_list: f32,
    pub cover_grid: f32,
    pub card_width: f32,
    pub card_pad: f32,
    pub gap: f32,
    pub inner_gap: f32,
    pub pill_height: f32,
    pub line_height: f32,
    pub title_height: f32,
    pub index_width: f32,
    pub duration_width: f32,
}

impl ItemMetrics {
    /// Metrics for `scale`, clamped to 0.8..=1.5; non-finite input falls back to `1.0`.
    pub fn new(scale: f32) -> Self {
        let scale = if scale.is_finite() {
            scale.clamp(ITEM_SCALE_MIN, ITEM_SCALE_MAX)
        } else {
            ITEM_SCALE_DEFAULT
        };
        let line_height = ITEM_BASE_LINE_HEIGHT * scale;
        ItemMetrics {
            scale,
            row_height: Heights::ROW * scale,
            cover_list: Heights::COVER_LIST * scale,
            cover_grid: Heights::COVER_GRID * scale,
            card_width: Heights::COVER_CARD_W * scale,
            card_pad: Space::SM * scale,
            gap: Space::SM * scale,
            inner_gap: Space::XS * scale,
            pill_height: Space::XL * scale,
            line_height,
            title_height: ITEM_TITLE_LINES * line_height,
            index_width: Widths::INDEX * scale,
            duration_width: Widths::DURATION * scale,
        }
    }

    /// Scales a text style's size, line height and tracking by the item scale.
    pub fn text(&self, style: TextStyle) -> TextStyle {
        TextStyle {
            size: style.size * self.scale,
            line_height: style.line_height * self.scale,
            tracking: style.tracking * self.scale,
            ..style
        }
    }

    /// Scales any base dimension (icon size, dot, radius, ...) by the item scale.
    pub fn size(&self, base: f32) -> f32 {
        base * self.scale
    }
}

/// Palette tokens for one theme (see the module docs for how they are applied).
#[derive(Clone, Copy, Debug)]
pub struct Pal {
    pub light: bool,
    pub bg: Color,
    pub panel: Color,
    pub panel_deep: Color,
    pub card: Color,
    pub card_hover: Color,
    pub field: Color,
    pub border: Color,
    pub border_soft: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub purple: Color,
    pub amber: Color,
    pub red: Color,
}

/// `(id, display name)` of the eleven built-in themes, in picker order, from the API palette
/// table. `graphite` is the default.
pub const THEMES: [(&str, &str); 11] = [
    (BUILTIN_PALETTES[0].id, BUILTIN_PALETTES[0].name),
    (BUILTIN_PALETTES[1].id, BUILTIN_PALETTES[1].name),
    (BUILTIN_PALETTES[2].id, BUILTIN_PALETTES[2].name),
    (BUILTIN_PALETTES[3].id, BUILTIN_PALETTES[3].name),
    (BUILTIN_PALETTES[4].id, BUILTIN_PALETTES[4].name),
    (BUILTIN_PALETTES[5].id, BUILTIN_PALETTES[5].name),
    (BUILTIN_PALETTES[6].id, BUILTIN_PALETTES[6].name),
    (BUILTIN_PALETTES[7].id, BUILTIN_PALETTES[7].name),
    (BUILTIN_PALETTES[8].id, BUILTIN_PALETTES[8].name),
    (BUILTIN_PALETTES[9].id, BUILTIN_PALETTES[9].name),
    (BUILTIN_PALETTES[10].id, BUILTIN_PALETTES[10].name),
];

fn hexc(s: &str) -> Color {
    hex(s).unwrap_or(Color::WHITE)
}

fn pal_from_builtin(bp: &BuiltinPalette) -> Pal {
    Pal {
        light: bp.light,
        bg: hexc(bp.bg),
        panel: hexc(bp.panel),
        panel_deep: hexc(bp.panel_deep),
        card: hexc(bp.card),
        card_hover: hexc(bp.card_hover),
        field: hexc(bp.field),
        border: hexc(bp.border),
        border_soft: hexc(bp.border_soft),
        text: hexc(bp.text),
        muted: hexc(bp.muted),
        faint: hexc(bp.faint),
        accent: hexc(bp.accent),
        accent_soft: hexc(bp.accent_soft),
        purple: hexc(bp.purple),
        amber: hexc(bp.amber),
        red: hexc(bp.red),
    }
}

/// Palette for `name` from the API built-in table; unknown names fall back to `graphite`.
pub fn palette(name: &str) -> Pal {
    let bp = builtin_palette(name)
        .or_else(|| builtin_palette("graphite"))
        .unwrap_or(&BUILTIN_PALETTES[0]);
    pal_from_builtin(bp)
}

/// Whether `name` is one of the eleven built-in theme ids (trimmed, case-insensitive).
pub fn is_builtin(name: &str) -> bool {
    builtin_palette(name).is_some()
}

/// Converts a custom theme's hex tokens into a [`Pal`]. Returns `None` if any of the 16
/// colour strings is not a valid `#RRGGBB` (or other `rune::color::hex`) value.
pub fn custom_palette(theme: &CustomTheme) -> Option<Pal> {
    let t = &theme.palette;
    Some(Pal {
        light: t.light,
        bg: hex(&t.bg)?,
        panel: hex(&t.panel)?,
        panel_deep: hex(&t.panel_deep)?,
        card: hex(&t.card)?,
        card_hover: hex(&t.card_hover)?,
        field: hex(&t.field)?,
        border: hex(&t.border)?,
        border_soft: hex(&t.border_soft)?,
        text: hex(&t.text)?,
        muted: hex(&t.muted)?,
        faint: hex(&t.faint)?,
        accent: hex(&t.accent)?,
        accent_soft: hex(&t.accent_soft)?,
        purple: hex(&t.purple)?,
        amber: hex(&t.amber)?,
        red: hex(&t.red)?,
    })
}

/// Resolves `name` to a palette: built-in ids use [`palette`], otherwise the matching custom
/// theme (case-insensitive id) if it has valid hex tokens, else the built-in fallback
/// (`graphite`). Never fails.
pub fn resolve_palette(name: &str, custom: &[CustomTheme]) -> Pal {
    let n = name.trim().to_ascii_lowercase();
    if is_builtin(&n) {
        return palette(&n);
    }
    custom
        .iter()
        .find(|t| t.id.eq_ignore_ascii_case(&n))
        .and_then(custom_palette)
        .unwrap_or_else(|| palette(&n))
}

/// Derived light-theme ink colours, darkened so each clears WCAG AA (>= 4.5:1) on every light
/// surface (`bg`, `panel`, `panel_deep`, `card`, `card_hover`) of the built-in light palette.
const LIGHT_ACCENT_TEXT: &str = "#004C86";
const LIGHT_PURPLE_TEXT: &str = "#5A1AB0";
const LIGHT_AMBER_TEXT: &str = "#6F3E00";
const LIGHT_RED_TEXT: &str = "#9A0A26";

impl Pal {
    /// Translucent hover overlay for rows and buttons.
    pub fn hover(&self) -> Color {
        self.text.alpha(if self.light { 0.055 } else { 0.07 })
    }

    /// Translucent press overlay.
    pub fn press(&self) -> Color {
        self.text.alpha(if self.light { 0.1 } else { 0.13 })
    }

    /// Selected-row fill (accent wash).
    pub fn selected_fill(&self) -> Color {
        self.accent.alpha(if self.light { 0.16 } else { 0.2 })
    }

    /// Accent ink that stays readable as text on every surface in both light and dark palettes.
    pub fn accent_text(&self) -> Color {
        if self.light {
            hexc(LIGHT_ACCENT_TEXT)
        } else {
            self.accent
        }
    }

    /// Purple ink readable on the palette's surfaces.
    pub fn purple_text(&self) -> Color {
        if self.light {
            hexc(LIGHT_PURPLE_TEXT)
        } else {
            self.purple
        }
    }

    /// Amber ink readable on the palette's surfaces.
    pub fn amber_text(&self) -> Color {
        if self.light {
            hexc(LIGHT_AMBER_TEXT)
        } else {
            self.amber
        }
    }

    /// Danger ink readable on the palette's surfaces.
    pub fn red_text(&self) -> Color {
        if self.light {
            hexc(LIGHT_RED_TEXT)
        } else {
            self.red
        }
    }

    /// Ink that sits on an accent-filled surface (selected check discs, completed-step
    /// badges): a near-black ink derived from the surface colour on dark palettes so even the
    /// lighter dark palettes clear WCAG AA on the accent, white on light palettes.
    pub fn on_accent(&self) -> Color {
        if self.light {
            Color::WHITE
        } else {
            self.bg.mix(Color::BLACK, 0.6)
        }
    }
}

/// Builds the `rune_kit::Kit` for `p`: semantic palette tokens from `Pal` values, neutral
/// typography/elevation from `Kit::from_palette`, and radii mapped onto [`Radius`] tokens
/// (xs = SM, sm = MD, md = LG, lg = XL, xl = XXL).
pub fn make_kit(p: &Pal) -> Kit {
    let mut k = Kit::from_palette(PaletteSeed {
        bg: p.bg,
        fg: p.text,
        accent: p.accent,
    });
    k.dark = !p.light;
    k.radius = KitRadius {
        xs: Radius::SM,
        sm: Radius::MD,
        md: Radius::LG,
        lg: Radius::XL,
        xl: Radius::XXL,
    };

    let hover = p.hover();
    let pressed = p.press();
    let c = &mut k.c;
    c.page = p.bg;
    c.bg_base = p.bg;
    c.bg_deep = p.panel_deep;
    c.layer_01 = p.panel;
    c.layer_02 = p.card;
    c.layer_03 = p.card_hover;
    c.layer_04 = p.border;
    c.text_base = p.text;
    c.text_muted = p.muted;
    c.text_faint = p.faint;
    c.text_accent = p.accent;
    c.text_inverse = p.bg;
    c.text_contrast = p.bg;
    c.text_strong = p.text;
    c.text_weak = p.muted;
    c.icon_base = p.text;
    c.icon_muted = p.muted;
    c.icon_faint = p.faint;
    c.icon_accent = p.accent;
    c.icon_inverse = p.bg;
    c.icon_contrast = p.bg;
    c.icon_weaker = p.faint;
    c.std_icon = p.muted;
    c.std_icon_invert = p.bg;
    c.std_icon_strong = p.text;
    c.std_text = p.text;
    c.bg_accent = p.accent;
    c.bg_inverse = p.text;
    c.bg_contrast = p.text;
    c.bg_button_neutral = p.card;
    c.submit_fg = p.bg;
    c.submit_icon = p.bg;
    c.submit_highlight = Color::WHITE.alpha(0.18);
    c.submit_hover = p.bg.alpha(0.12);
    c.border_base = p.border;
    c.border_weak = p.border_soft;
    c.border_strong = p.border;
    c.border_muted = p.border_soft;
    c.border_focus = p.accent;
    c.border_hover = p.border;
    c.border_active = p.accent;
    c.border_disabled = p.border_soft;
    c.std_border = p.border;
    c.hover = hover;
    c.pressed = pressed;
    c.surface_base = p.panel;
    c.surface_weak = p.panel_deep;
    c.surface_hover = hover;
    c.surface_raised = p.card;
    c.surface_raised_base = p.card;
    c.surface_raised_hover = p.card_hover;
    c.surface_float = p.panel;
    c.surface_disabled = p.panel;
    c.knob = p.text;
    c.knob_on = p.text;
    c.danger = StateColors {
        bg: p.red.alpha(0.16),
        fg: p.red_text(),
        border: p.red.alpha(0.55),
        icon: p.red,
    };
    c.warning = StateColors {
        bg: p.amber.alpha(0.16),
        fg: p.amber_text(),
        border: p.amber.alpha(0.55),
        icon: p.amber,
    };
    c.success = StateColors {
        bg: p.accent.alpha(0.16),
        fg: p.accent_text(),
        border: p.accent.alpha(0.55),
        icon: p.accent,
    };
    c.info = StateColors {
        bg: p.purple.alpha(0.16),
        fg: p.purple_text(),
        border: p.purple.alpha(0.55),
        icon: p.purple,
    };

    // Hit targets: every Small push button in the app is at least `Heights::BUTTON_SM`
    // (26 pts, >= the 24 pt minimum) instead of rune-kit's 20 pt default. Regular push buttons
    // (dialog action buttons, the log dialog Close and the shortcuts Play button) and the dialog
    // header close icon button use `Heights::DIALOG_BUTTON` (28 pts) instead of rune-kit's 24.
    let mut button = ButtonMetrics::kit(&k);
    button.small.height = Heights::BUTTON_SM;
    button.regular.height = Heights::DIALOG_BUTTON;
    k.metrics.button = Some(button);
    let mut icon_button = IconButtonMetrics::kit(&k);
    icon_button.regular.size = Heights::DIALOG_BUTTON;
    k.metrics.icon_button = Some(icon_button);
    k.metrics.dialog = Some(DialogMetrics {
        close_button_size: Some(ControlSize::Regular),
        ..DialogMetrics::kit(&k)
    });
    k
}

/// Settings-screen kit: the app kit with larger, more prominent push and icon buttons for
/// every Settings tab. Quiet Settings buttons are `Heights::SETTINGS_BUTTON_SM` (34 pts),
/// standard Settings buttons `Heights::SETTINGS_BUTTON` (38 pts), large navigation buttons
/// `Heights::SETTINGS_BUTTON_LG` (40 pts) and wizard primary call-to-actions
/// `Heights::WIZARD_CTA` (44 pts). Every other screen keeps [`make_kit`]'s compact sizes
/// (plus the 28 pt dialog buttons); geometry comes from the `Heights`/`Space`/`Radius` tokens
/// only.
pub fn settings_kit(k: &Kit) -> Kit {
    let mut sk = k.clone();
    let bm = |height: f32, padding_x: f32, radius: f32, icon: f32| ButtonMetrics {
        height,
        padding_x,
        radius,
        icon,
    };
    sk.metrics.button = Some(BySize {
        mini: bm(Heights::BUTTON_SM, Space::MD, Radius::MD, 14.0),
        small: bm(Heights::SETTINGS_BUTTON_SM, Space::LG, Radius::MD, 15.0),
        regular: bm(Heights::SETTINGS_BUTTON, Space::LG, Radius::LG, 16.0),
        large: bm(Heights::SETTINGS_BUTTON_LG, Space::XL, Radius::LG, 17.0),
        extra_large: bm(Heights::WIZARD_CTA, Space::XXL, Radius::XL, 18.0),
    });
    let ib = |size: f32, icon: f32| IconButtonMetrics {
        size,
        radius: Radius::LG,
        icon,
    };
    sk.metrics.icon_button = Some(BySize {
        mini: ib(Heights::BUTTON_SM, 14.0),
        small: ib(Heights::SETTINGS_BUTTON_SM, 16.0),
        regular: ib(Heights::SETTINGS_ICON_BUTTON, 16.0),
        large: ib(Heights::SETTINGS_BUTTON_LG, 18.0),
        extra_large: ib(Heights::WIZARD_CTA, 18.0),
    });
    sk
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ItemScale, ThemePalette};

    fn pal_eq(a: &Pal, b: &Pal) -> bool {
        a.light == b.light
            && a.bg == b.bg
            && a.panel == b.panel
            && a.panel_deep == b.panel_deep
            && a.card == b.card
            && a.card_hover == b.card_hover
            && a.field == b.field
            && a.border == b.border
            && a.border_soft == b.border_soft
            && a.text == b.text
            && a.muted == b.muted
            && a.faint == b.faint
            && a.accent == b.accent
            && a.accent_soft == b.accent_soft
            && a.purple == b.purple
            && a.amber == b.amber
            && a.red == b.red
    }

    fn custom(id: &str, light: bool, hexes: [&str; 16]) -> CustomTheme {
        let [bg, panel, panel_deep, card, card_hover, field, border, border_soft, text, muted, faint, accent, accent_soft, purple, amber, red] =
            hexes;
        CustomTheme {
            id: id.into(),
            palette: ThemePalette {
                name: id.into(),
                light,
                bg: bg.into(),
                panel: panel.into(),
                panel_deep: panel_deep.into(),
                card: card.into(),
                card_hover: card_hover.into(),
                field: field.into(),
                border: border.into(),
                border_soft: border_soft.into(),
                text: text.into(),
                muted: muted.into(),
                faint: faint.into(),
                accent: accent.into(),
                accent_soft: accent_soft.into(),
                purple: purple.into(),
                amber: amber.into(),
                red: red.into(),
            },
        }
    }

    /// Custom-theme JSON shape built from the API's Graphite palette (no duplicated table).
    fn graphite_template(id: &str) -> CustomTheme {
        let bp = builtin_palette("graphite").expect("API defines graphite");
        CustomTheme {
            id: id.into(),
            palette: ThemePalette {
                name: id.into(),
                light: bp.light,
                bg: bp.bg.into(),
                panel: bp.panel.into(),
                panel_deep: bp.panel_deep.into(),
                card: bp.card.into(),
                card_hover: bp.card_hover.into(),
                field: bp.field.into(),
                border: bp.border.into(),
                border_soft: bp.border_soft.into(),
                text: bp.text.into(),
                muted: bp.muted.into(),
                faint: bp.faint.into(),
                accent: bp.accent.into(),
                accent_soft: bp.accent_soft.into(),
                purple: bp.purple.into(),
                amber: bp.amber.into(),
                red: bp.red.into(),
            },
        }
    }

    #[test]
    fn builtin_resolution_comes_from_api_palettes() {
        for (id, label) in THEMES {
            let bp = builtin_palette(id).expect("THEMES ids exist in the API table");
            assert_eq!(bp.name, label);
            assert!(is_builtin(id));
            assert!(is_builtin(&format!(" {} ", id.to_ascii_uppercase())));
            let p = palette(id);
            assert_eq!(p.light, bp.light);
            assert_eq!(p.bg, hex(bp.bg).unwrap());
            assert_eq!(p.panel, hex(bp.panel).unwrap());
            assert_eq!(p.muted, hex(bp.muted).unwrap());
            assert_eq!(p.faint, hex(bp.faint).unwrap());
            assert_eq!(p.accent, hex(bp.accent).unwrap());
            assert!(pal_eq(&p, &resolve_palette(id, &[])));
        }
        assert_eq!(
            THEMES.map(|(id, _)| id),
            [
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
                "lavender-haze"
            ]
        );
        assert_eq!(
            THEMES.map(|(_, label)| label),
            [
                "Graphite",
                "Macchiato",
                "Mocha",
                "Frappe",
                "Ember",
                "Mosslight",
                "Foundry",
                "Latte",
                "Nordic Frost",
                "Oatgrass",
                "Lavender Haze"
            ]
        );
        assert!(!is_builtin("custom"));
        assert!(!is_builtin(""));
        assert!(palette("latte").light);
        assert!(palette("nordic-frost").light);
        assert!(palette("oatgrass").light);
        assert!(palette("lavender-haze").light);
        assert!(!palette("graphite").light);
        assert!(!palette("ember").light);
        assert!(!palette("mosslight").light);
        assert!(!palette("foundry").light);
        // Every built-in id resolves case-insensitively in the API lookup.
        assert!(pal_eq(&palette("LATTE"), &palette("latte")));
        assert!(pal_eq(&palette("NORDIC-FROST"), &palette("nordic-frost")));
        assert!(pal_eq(&palette(" Ember "), &palette("ember")));
    }

    #[test]
    fn custom_palette_maps_every_token() {
        let hexes = [
            "#010203", "#111213", "#212223", "#313233", "#414243", "#515253", "#616263", "#717273",
            "#818283", "#919293", "#A1A2A3", "#B1B2B3", "#C1C2C3", "#D1D2D3", "#E1E2E3", "#F1F2F3",
        ];
        let t = custom("ocean", true, hexes);
        let p = custom_palette(&t).expect("valid custom palette");
        assert!(p.light);
        assert_eq!(p.bg, hex(hexes[0]).unwrap());
        assert_eq!(p.panel, hex(hexes[1]).unwrap());
        assert_eq!(p.panel_deep, hex(hexes[2]).unwrap());
        assert_eq!(p.card, hex(hexes[3]).unwrap());
        assert_eq!(p.card_hover, hex(hexes[4]).unwrap());
        assert_eq!(p.field, hex(hexes[5]).unwrap());
        assert_eq!(p.border, hex(hexes[6]).unwrap());
        assert_eq!(p.border_soft, hex(hexes[7]).unwrap());
        assert_eq!(p.text, hex(hexes[8]).unwrap());
        assert_eq!(p.muted, hex(hexes[9]).unwrap());
        assert_eq!(p.faint, hex(hexes[10]).unwrap());
        assert_eq!(p.accent, hex(hexes[11]).unwrap());
        assert_eq!(p.accent_soft, hex(hexes[12]).unwrap());
        assert_eq!(p.purple, hex(hexes[13]).unwrap());
        assert_eq!(p.amber, hex(hexes[14]).unwrap());
        assert_eq!(p.red, hex(hexes[15]).unwrap());

        let list = [t];
        assert!(pal_eq(&p, &resolve_palette("ocean", &list)));
        assert!(pal_eq(&p, &resolve_palette("  OCEAN ", &list)));
    }

    #[test]
    fn graphite_template_resolves_to_builtin_palette() {
        let t = graphite_template("mine");
        let p = custom_palette(&t).expect("graphite hex template is valid");
        assert!(pal_eq(&p, &palette("graphite")));
    }

    #[test]
    fn unknown_name_falls_back_to_graphite() {
        let fallback = palette("graphite");
        assert!(pal_eq(&fallback, &palette("does-not-exist")));
        assert!(pal_eq(&fallback, &resolve_palette("does-not-exist", &[])));
        let t = graphite_template("ocean");
        assert!(pal_eq(&fallback, &resolve_palette("nope", &[t])));
    }

    #[test]
    fn invalid_custom_hex_is_ignored() {
        let mut broken = graphite_template("broken");
        broken.palette.accent = "not-a-colour".into();
        assert!(custom_palette(&broken).is_none());
        let fallback = palette("graphite");
        assert!(pal_eq(&fallback, &resolve_palette("broken", &[broken])));

        // A built-in id always resolves to the built-in palette, even if a custom theme reuses it.
        let mut shadow = graphite_template("mocha");
        shadow.palette.bg = "#FF0000".into();
        assert!(pal_eq(
            &palette("mocha"),
            &resolve_palette("mocha", &[shadow])
        ));
    }

    #[test]
    fn kit_radii_use_radius_tokens() {
        let k = make_kit(&palette("graphite"));
        assert_eq!(k.radius.xs, Radius::SM);
        assert_eq!(k.radius.sm, Radius::MD);
        assert_eq!(k.radius.md, Radius::LG);
        assert_eq!(k.radius.lg, Radius::XL);
        assert_eq!(k.radius.xl, Radius::XXL);
        assert!(k.radius.xs < k.radius.sm);
        assert!(k.radius.sm < k.radius.md);
        assert!(k.radius.md < k.radius.lg);
        assert!(k.radius.lg < k.radius.xl);
    }

    fn channel(v: u8) -> f64 {
        let c = v as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(hex: &str) -> f64 {
        let h = hex.trim_start_matches('#');
        let r = u8::from_str_radix(&h[0..2], 16).unwrap();
        let g = u8::from_str_radix(&h[2..4], 16).unwrap();
        let b = u8::from_str_radix(&h[4..6], 16).unwrap();
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }

    fn contrast(a: &str, b: &str) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    fn builtin_surfaces(bp: &BuiltinPalette) -> [(&'static str, &'static str); 5] {
        [
            ("bg", bp.bg),
            ("panel", bp.panel),
            ("panel_deep", bp.panel_deep),
            ("card", bp.card),
            ("card_hover", bp.card_hover),
        ]
    }

    #[test]
    fn all_builtin_palettes_pass_wcag_aa_and_text_hierarchy() {
        assert_eq!(BUILTIN_PALETTES.len(), 11);
        for bp in &BUILTIN_PALETTES {
            for (ink_name, ink) in [("muted", bp.muted), ("faint", bp.faint)] {
                for (surface_name, surface) in builtin_surfaces(bp) {
                    let ratio = contrast(ink, surface);
                    assert!(
                        ratio >= 4.5,
                        "{} {ink_name} on {surface_name} is {ratio:.2}:1 (need >= 4.5:1)",
                        bp.id
                    );
                }
            }
            for (surface_name, surface) in [
                ("panel", bp.panel),
                ("card", bp.card),
                ("card_hover", bp.card_hover),
            ] {
                let text = contrast(bp.text, surface);
                let muted = contrast(bp.muted, surface);
                let faint = contrast(bp.faint, surface);
                assert!(
                    text > muted && muted > faint,
                    "{} hierarchy broken on {surface_name}: text {text:.2} muted {muted:.2} faint {faint:.2}",
                    bp.id
                );
            }
        }
    }

    #[test]
    fn light_derived_inks_meet_wcag_aa_on_every_light_surface() {
        let mut light_ids = Vec::new();
        for bp in &BUILTIN_PALETTES {
            if !bp.light {
                continue;
            }
            light_ids.push(bp.id);
            let p = palette(bp.id);
            assert_eq!(p.accent_text(), hex(LIGHT_ACCENT_TEXT).unwrap());
            assert_eq!(p.purple_text(), hex(LIGHT_PURPLE_TEXT).unwrap());
            assert_eq!(p.amber_text(), hex(LIGHT_AMBER_TEXT).unwrap());
            assert_eq!(p.red_text(), hex(LIGHT_RED_TEXT).unwrap());
            let inks = [
                ("accent_text", LIGHT_ACCENT_TEXT),
                ("purple_text", LIGHT_PURPLE_TEXT),
                ("amber_text", LIGHT_AMBER_TEXT),
                ("red_text", LIGHT_RED_TEXT),
            ];
            for (ink_name, ink) in inks {
                for (surface_name, surface) in builtin_surfaces(bp) {
                    let ratio = contrast(ink, surface);
                    assert!(
                        ratio >= 4.5,
                        "{} {ink_name} {ink} on {surface_name} {surface} is {ratio:.2}:1 (need >= 4.5:1)",
                        bp.id
                    );
                }
            }
        }
        assert_eq!(
            light_ids,
            vec!["latte", "nordic-frost", "oatgrass", "lavender-haze"]
        );
        // Dark palettes keep using their own accent/status tokens unchanged.
        for bp in &BUILTIN_PALETTES {
            if bp.light {
                continue;
            }
            let dark = palette(bp.id);
            assert_eq!(dark.accent_text(), dark.accent);
            assert_eq!(dark.purple_text(), dark.purple);
            assert_eq!(dark.amber_text(), dark.amber);
            assert_eq!(dark.red_text(), dark.red);
        }
    }

    #[test]
    fn item_metrics_clamp_and_reject_non_finite_scales() {
        assert_eq!(ItemMetrics::new(0.0).scale, ITEM_SCALE_MIN);
        assert_eq!(ItemMetrics::new(-2.0).scale, ITEM_SCALE_MIN);
        assert_eq!(ItemMetrics::new(9.0).scale, ITEM_SCALE_MAX);
        assert_eq!(ItemMetrics::new(f32::NAN).scale, ITEM_SCALE_DEFAULT);
        assert_eq!(ItemMetrics::new(f32::INFINITY).scale, ITEM_SCALE_DEFAULT);
        assert_eq!(
            ItemMetrics::new(f32::NEG_INFINITY).scale,
            ITEM_SCALE_DEFAULT
        );
        let base = ItemMetrics::new(1.0);
        assert_eq!(base.scale, ITEM_SCALE_DEFAULT);
    }

    #[test]
    fn item_metrics_scale_token_bases() {
        let large = ItemScale::Large.factor();
        let m = ItemMetrics::new(large);
        assert_eq!(m.scale, 1.25);
        assert_eq!(m.row_height, Heights::ROW * large);
        assert_eq!(m.cover_list, Heights::COVER_LIST * large);
        assert_eq!(m.cover_grid, Heights::COVER_GRID * large);
        assert_eq!(m.card_width, Heights::COVER_CARD_W * large);
        assert_eq!(m.card_pad, Space::SM * large);
        assert_eq!(m.gap, Space::SM * large);
        assert_eq!(m.inner_gap, Space::XS * large);
        assert_eq!(m.pill_height, Space::XL * large);
        assert_eq!(m.line_height, 20.0 * large);
        assert_eq!(m.title_height, 2.0 * m.line_height);
        assert_eq!(m.index_width, Widths::INDEX * large);
        assert_eq!(m.duration_width, Widths::DURATION * large);

        let mid = ItemMetrics::new(ItemScale::Mid.factor());
        assert_eq!(mid.scale, 1.0);
        assert_eq!(mid.row_height, Heights::ROW);

        let small = ItemMetrics::new(ItemScale::Small.factor());
        assert_eq!(small.scale, 0.85);
        assert_eq!(small.card_width, Heights::COVER_CARD_W * 0.85);
        assert_eq!(small.row_height, Heights::ROW * 0.85);
        assert_eq!(small.size(14.0), 14.0 * 0.85);
    }

    #[test]
    fn layout_tokens_keep_caption_dialogs_and_theme_cards_on_spec() {
        assert_eq!(Widths::CAPTION_BUTTON, 40.0);
        assert_eq!(Widths::DIALOG_SM, 440.0);
        assert_eq!(Widths::DIALOG_LOG_W, 760.0);
        assert_eq!(Heights::DIALOG_LOG_H, 480.0);
        assert_eq!(Widths::PLAYLIST_ON_ENTER, 210.0);
        // Eleven built-in theme cards in a 4-column grid (4 + 4 + 3 rows, no 4+1 orphan):
        // four 160 px cards plus three MD gaps fit inside the padded settings card at both
        // 960 and 1280.
        assert_eq!(Widths::THEME_CARD, 160.0);
        assert_eq!(Widths::FIELD_HEX, 96.0);
        assert_eq!(Widths::SELECT_THEME_BASE, 200.0);
        assert_eq!(Widths::THEME_PREVIEW_SIDE, 88.0);
        assert_eq!(THEMES.len(), 11);
        let row_width = 4.0 * Widths::THEME_CARD + 3.0 * Space::MD;
        let inner_width = Widths::SETTINGS_CONTENT - 2.0 * Space::XL - 2.0 * Space::LG;
        assert!(
            row_width <= inner_width,
            "theme card row width {row_width} > card inner width {inner_width}"
        );
        // Last row (3 cards) is narrower than the content width, so no card wraps alone.
        let last_row_width = 3.0 * Widths::THEME_CARD + 2.0 * Space::MD;
        assert!(last_row_width <= inner_width);
        assert_eq!(THEMES.len() % 4, 3);
    }

    #[test]
    fn settings_kit_scales_buttons_above_the_app_kit() {
        let base = make_kit(&palette("graphite"));
        let sk = settings_kit(&base);
        let base_b = base.metrics.button.expect("app kit has button metrics");
        let set_b = sk.metrics.button.expect("settings kit has button metrics");
        // Baseline app buttons stay compact (dialog buttons 28 pt); Settings standard/large/CTA
        // buttons are bigger.
        assert_eq!(base_b.small.height, Heights::BUTTON_SM);
        assert_eq!(base_b.regular.height, Heights::DIALOG_BUTTON);
        assert_eq!(set_b.small.height, Heights::SETTINGS_BUTTON_SM);
        assert_eq!(set_b.regular.height, Heights::SETTINGS_BUTTON);
        assert_eq!(set_b.large.height, Heights::SETTINGS_BUTTON_LG);
        assert_eq!(set_b.extra_large.height, Heights::WIZARD_CTA);
        assert!(set_b.small.height >= 34.0);
        assert!(set_b.regular.height >= 36.0 && set_b.regular.height <= 38.0);
        assert!(set_b.extra_large.height >= 40.0 && set_b.extra_large.height <= 46.0);
        assert!(set_b.regular.height > set_b.small.height);
        assert!(set_b.large.height > set_b.regular.height);
        assert!(set_b.extra_large.height > set_b.large.height);
        // The panel step badge and the Done summary badge stay inside the button/CTA scale.
        const {
            assert!(Heights::WIZARD_BADGE >= Heights::WIZARD_CTA);
            assert!(Heights::WIZARD_DONE_BADGE >= Heights::WIZARD_BADGE);
        }
        // Matching square icon buttons for Settings row actions.
        let set_i = sk.metrics.icon_button.expect("settings icon metrics");
        assert_eq!(set_i.regular.size, Heights::SETTINGS_ICON_BUTTON);
        assert!(set_i.regular.size >= 36.0);
        // Other screens keep their compact small buttons; the app kit is not mutated for
        // Settings, and dialog buttons use the 28 pt regular size.
        assert_eq!(base_b.small.height, Heights::BUTTON_SM);
        let base_i = base.metrics.icon_button.expect("app icon metrics");
        assert_eq!(base_i.regular.size, Heights::DIALOG_BUTTON);
        assert!(sk.metrics.dialog.is_some());
    }

    #[test]
    fn setup_checklist_and_tile_tokens_keep_hit_targets_and_scale() {
        // Compact checklist rows and quiet tile actions clear the 36 px target.
        assert_eq!(Heights::SETUP_ROW, 36.0);
        // Check circles sit inside the row; pills and badges step up from there.
        assert_eq!(Heights::CHECK_BADGE, 22.0);
        assert_eq!(Heights::STATUS_PILL, 24.0);
        assert_eq!(Heights::TILE_BADGE, 32.0);
        // The Settings ladder steps up: quiet 34, standard 38, tile/nav 40, CTA 44; dialog
        // buttons sit at 28 in the app kit.
        assert_eq!(Heights::SETTINGS_BUTTON_SM, 34.0);
        assert_eq!(Heights::SETTINGS_BUTTON, 38.0);
        assert_eq!(Heights::SETTINGS_BUTTON_LG, 40.0);
        assert_eq!(Heights::WIZARD_CTA, 44.0);
        assert_eq!(Heights::DIALOG_BUTTON, 28.0);
        const {
            assert!(Heights::SETUP_ROW >= 36.0);
            assert!(Heights::CHECK_BADGE < Heights::SETUP_ROW);
            assert!(Heights::STATUS_PILL <= Heights::SETUP_ROW);
            assert!(Heights::TILE_BADGE > Heights::CHECK_BADGE);
            assert!(Heights::ROUTE_BADGE > Heights::TILE_BADGE);
            assert!(Heights::SETTINGS_BUTTON_SM > Heights::DIALOG_BUTTON);
            assert!(Heights::SETTINGS_BUTTON > Heights::SETTINGS_BUTTON_SM);
            assert!(Heights::SETTINGS_BUTTON_LG > Heights::SETTINGS_BUTTON);
            assert!(Heights::SETTINGS_BUTTON_LG >= 38.0);
            assert!(Heights::SETTINGS_BUTTON_LG <= 44.0);
            assert!(Heights::PROGRESS_BAR < Space::SM);
        }
    }

    #[test]
    fn on_accent_ink_contrasts_with_the_accent_fill() {
        fn lum(c: Color) -> f64 {
            // Color channels are linear-light, so WCAG relative luminance is the direct
            // weighted sum (no sRGB decode).
            let l = |v: f32| v.clamp(0.0, 1.0) as f64;
            0.2126 * l(c.r) + 0.7152 * l(c.g) + 0.0722 * l(c.b)
        }
        fn contrast(a: Color, b: Color) -> f64 {
            let (la, lb) = (lum(a), lum(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        }
        for (id, _) in THEMES {
            let p = palette(id);
            let ratio = contrast(p.accent, p.on_accent());
            assert!(
                ratio >= 3.0,
                "{id} accent/on_accent contrast {ratio:.2}:1 (need >= 3:1 for a glyph)"
            );
        }
        assert_eq!(palette("latte").on_accent(), Color::WHITE);
        // Dark palettes derive a dark ink from the surface colour, not the light accent.
        assert_ne!(palette("graphite").on_accent(), Color::WHITE);
    }

    #[test]
    fn grid_cover_fills_card_content_box_with_equal_padding_at_every_scale() {
        // Token relationship: the card's content box equals the cover edge (6 pt padding on all
        // sides at 100% scale, no extra horizontal inset from `cover_block` centering).
        assert_eq!(Heights::COVER_CARD_W, 124.0);
        assert_eq!(Space::SM, 6.0);
        assert_eq!(Heights::COVER_GRID, 112.0);
        assert_eq!(Heights::COVER_CARD_W - 2.0 * Space::SM, Heights::COVER_GRID);
        for scale in [
            ItemScale::Small.factor(),
            ItemScale::Mid.factor(),
            ItemScale::Large.factor(),
        ] {
            let m = ItemMetrics::new(scale);
            let content_w = m.card_width - 2.0 * m.card_pad;
            assert!(
                (content_w - m.cover_grid).abs() < 1e-4,
                "scale {scale}: card content width {content_w} != cover grid {}",
                m.cover_grid
            );
        }
    }

    #[test]
    fn item_metrics_text_scales_size_line_height_and_tracking() {
        let base = TextStyle::new(12.0, 500.0).lh(16.0).tracking(0.5);
        let m = ItemMetrics::new(1.5);
        let scaled = m.text(base);
        assert_eq!(scaled.size, 18.0);
        assert_eq!(scaled.line_height, 24.0);
        assert_eq!(scaled.tracking, 0.75);
        assert_eq!(scaled.weight, base.weight);
        assert_eq!(scaled.family, base.family);
        assert_eq!(scaled.variations, base.variations);
        assert_eq!(scaled.features, base.features);
        assert_eq!(scaled.italic, base.italic);
    }
}
