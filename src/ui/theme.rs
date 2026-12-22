//! Design tokens, built-in palettes and how they are applied to the Rune UI.
//!
//! # Design tokens
//!
//! [`Space`], [`Radius`] and [`Heights`] are the single source of truth for spacing, corner
//! radii and control heights. Every UI spacing/padding/gap/radius/control height should use
//! them instead of raw numbers.
//!
//! # Palettes and how they are applied
//!
//! The five built-in palettes (`graphite`, `macchiato`, `mocha`, `frappe`, `latte`) live in
//! `Pal` below with the exact hex tokens (`bg`, `panel`, `panel_deep`, `card`, `card_hover`,
//! `field`, `border`, `border_soft`, `text`, `muted`, `faint`, `accent`, `accent_soft`, `purple`,
//! `amber`, `red`). Custom themes (`Snapshot::custom_themes`, each a `CustomTheme` with the
//! same token set as hex strings) are resolved in memory by [`resolve_palette`] /
//! [`custom_palette`]; this module performs no disk I/O and does not know where the files live.
//!
//! Two layers consume the palette:
//! 1. **Rune-kit components** (`Button`, `TextInput`, `Switch`, `Slider`, `Select`, `Dialog`,
//!    ...) read a `rune_kit::Kit`. `make_kit` starts from `Kit::from_palette(PaletteSeed { bg,
//!    fg: text, accent })` so radii/typography/elevation stay sane, then overwrites the
//!    semantic palette tokens (`Kit::c`) with the palette colours (panel/card/border/text/
//!    accent/status colours, hover/press overlays) and uses small radii.
//! 2. **Custom chrome** (shell, panel bodies, rows, transport/status bars, settings cards) is
//!    painted directly with `Pal` colours via `El::fill` / `El::border` / `El::color`.
//!
//! `AppState` caches `pal`, `kit` and `theme_name`; `poll` rebuilds them whenever
//! `Snapshot::settings.theme` changes (or a theme click applies locally at once, see
//! `pending_theme`). Headless `--scene theme-*` snapshots override the same fields so every
//! screen can be rendered in all five themes without a live core.

use rune::{color::hex, Color};
use rune_kit::{Kit, PaletteSeed, Radius as KitRadius, StateColors};

use crate::api::CustomTheme;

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
    pub const COVER_GRID: f32 = 104.0;
    pub const MIN_PANE: f32 = 220.0;
}

/// Palette tokens for one built-in theme (see the module docs for how they are applied).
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

/// `(id, display name)` of the five themes, in picker order. `graphite` is the default.
pub const THEMES: [(&str, &str); 5] = [
    ("graphite", "Graphite"),
    ("macchiato", "Macchiato"),
    ("mocha", "Mocha"),
    ("frappe", "Frappe"),
    ("latte", "Latte"),
];

fn hexc(s: &str) -> Color {
    hex(s).unwrap_or(Color::WHITE)
}

macro_rules! pal {
    ($light:expr, $bg:expr, $panel:expr, $panel_deep:expr, $card:expr, $card_hover:expr, $field:expr,
     $border:expr, $border_soft:expr, $text:expr, $muted:expr, $faint:expr, $accent:expr,
     $accent_soft:expr, $purple:expr, $amber:expr, $red:expr) => {
        Pal {
            light: $light,
            bg: hexc($bg),
            panel: hexc($panel),
            panel_deep: hexc($panel_deep),
            card: hexc($card),
            card_hover: hexc($card_hover),
            field: hexc($field),
            border: hexc($border),
            border_soft: hexc($border_soft),
            text: hexc($text),
            muted: hexc($muted),
            faint: hexc($faint),
            accent: hexc($accent),
            accent_soft: hexc($accent_soft),
            purple: hexc($purple),
            amber: hexc($amber),
            red: hexc($red),
        }
    };
}

/// Palette for `name`; unknown names fall back to `graphite`.
pub fn palette(name: &str) -> Pal {
    match name.trim().to_ascii_lowercase().as_str() {
        "macchiato" => pal!(
            false, "#24273A", "#1E2030", "#181926", "#363A4F", "#494D64", "#181926", "#5B6078",
            "#494D64", "#CAD3F5", "#A5ADCB", "#8087A2", "#0097FF", "#1C3D61", "#C6A0F6", "#F5A97F",
            "#ED8796"
        ),
        "mocha" => pal!(
            false, "#1E1E2E", "#181825", "#11111B", "#313244", "#45475A", "#11111B", "#585B70",
            "#45475A", "#CDD6F4", "#A6ADC8", "#7F849C", "#0097FF", "#183657", "#CBA6F7", "#FAB387",
            "#F38BA8"
        ),
        "frappe" => pal!(
            false, "#303446", "#292C3C", "#232634", "#414559", "#51576D", "#232634", "#626880",
            "#51576D", "#C6D0F5", "#A5ADCE", "#838BA7", "#0097FF", "#26476B", "#CA9EE6", "#EF9F76",
            "#E78284"
        ),
        "latte" => pal!(
            true, "#EFF1F5", "#E6E9EF", "#DCE0E8", "#CCD0DA", "#BCC0CC", "#E6E9EF", "#ACB0BE",
            "#CCD0DA", "#4C4F69", "#6C6F85", "#8C8FA1", "#0097FF", "#C3E0F6", "#8839EF", "#DF8E1D",
            "#D20F39"
        ),
        _ => pal!(
            false, "#0E1013", "#15171B", "#111316", "#1B1E23", "#20242A", "#0C0E11", "#30343C",
            "#252930", "#E8ECEF", "#8A919A", "#5C636C", "#0097FF", "#0A314E", "#8B78E6", "#D6A656",
            "#DE6969"
        ),
    }
}

/// Whether `name` is one of the five built-in theme ids (trimmed, case-insensitive).
pub fn is_builtin(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    THEMES.iter().any(|(id, _)| *id == n)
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

    /// Accent ink that stays readable as text on `bg`/`panel` in both light and dark palettes.
    pub fn accent_text(&self) -> Color {
        if self.light {
            hexc("#0063AE")
        } else {
            self.accent
        }
    }

    /// Purple ink readable on the palette's surfaces.
    pub fn purple_text(&self) -> Color {
        if self.light {
            hexc("#6B21C8")
        } else {
            self.purple
        }
    }

    /// Amber ink readable on the palette's surfaces.
    pub fn amber_text(&self) -> Color {
        if self.light {
            hexc("#955600")
        } else {
            self.amber
        }
    }

    /// Danger ink readable on the palette's surfaces.
    pub fn red_text(&self) -> Color {
        if self.light {
            hexc("#B00E2E")
        } else {
            self.red
        }
    }
}

/// Builds the `rune_kit::Kit` for `p`: semantic palette tokens from `Pal` values, neutral
/// radii/typography/elevation from `Kit::from_palette`.
pub fn make_kit(p: &Pal) -> Kit {
    let mut k = Kit::from_palette(PaletteSeed {
        bg: p.bg,
        fg: p.text,
        accent: p.accent,
    });
    k.dark = !p.light;
    k.radius = KitRadius {
        xs: Radius::SM,
        sm: 5.0,
        md: 7.0,
        lg: Radius::XL,
        xl: 14.0,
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
    k
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ThemePalette;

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

    fn graphite_hexes() -> [&'static str; 16] {
        [
            "#0E1013", "#15171B", "#111316", "#1B1E23", "#20242A", "#0C0E11", "#30343C", "#252930",
            "#E8ECEF", "#8A919A", "#5C636C", "#0097FF", "#0A314E", "#8B78E6", "#D6A656", "#DE6969",
        ]
    }

    #[test]
    fn builtin_resolution_is_unchanged() {
        for (id, _) in THEMES {
            assert!(is_builtin(id));
            assert!(is_builtin(&format!(" {} ", id.to_ascii_uppercase())));
            assert!(pal_eq(&palette(id), &resolve_palette(id, &[])));
        }
        assert!(!is_builtin("custom"));
        assert!(!is_builtin(""));
        assert!(palette("latte").light);
        assert!(!palette("graphite").light);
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
        let t = custom("mine", false, graphite_hexes());
        let p = custom_palette(&t).expect("graphite hex template is valid");
        assert!(pal_eq(&p, &palette("graphite")));
    }

    #[test]
    fn unknown_name_falls_back_to_graphite() {
        let fallback = palette("graphite");
        assert!(pal_eq(&fallback, &resolve_palette("does-not-exist", &[])));
        let t = custom("ocean", false, graphite_hexes());
        assert!(pal_eq(&fallback, &resolve_palette("nope", &[t])));
    }

    #[test]
    fn invalid_custom_hex_is_ignored() {
        let mut hexes = graphite_hexes();
        hexes[11] = "not-a-colour";
        let broken = custom("broken", false, hexes);
        assert!(custom_palette(&broken).is_none());
        let fallback = palette("graphite");
        assert!(pal_eq(&fallback, &resolve_palette("broken", &[broken])));

        // A built-in id always resolves to the built-in palette, even if a custom theme reuses it.
        let mut hexes = graphite_hexes();
        hexes[0] = "#FF0000";
        let shadow = custom("mocha", false, hexes);
        assert!(pal_eq(
            &palette("mocha"),
            &resolve_palette("mocha", &[shadow])
        ));
    }
}
