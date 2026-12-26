//! In-app theme maker state and pure helpers (Settings → Appearance).
//!
//! Everything in the editor is local UI draft state: opening, picking a "Start from" base,
//! resetting and cancelling never send a command or touch the disk. Only "Save theme"
//! validates the draft and sends one `Command::SaveCustomTheme` to the core.

use std::time::{Duration, Instant};

use rune::{color::hex, Color, TextEdit, Tx};

use super::theme::Pal;
use super::{toast_info, AppState};
use crate::api::{builtin_palette, is_builtin_theme_id, Command, CustomTheme, ThemePalette};

/// How long the editor waits for the engine snapshot to confirm a submitted save before
/// re-enabling Save with an inline error (the draft is never discarded by a timeout).
pub const SAVE_CONFIRM_TIMEOUT: Duration = Duration::from_secs(8);

/// Token keys in palette order (`ThemePalette` field order). The same order is used by
/// `ThemeEditorState::colors`.
pub const TOKEN_KEYS: [&str; 16] = [
    "bg",
    "panel",
    "panel_deep",
    "card",
    "card_hover",
    "field",
    "border",
    "border_soft",
    "text",
    "muted",
    "faint",
    "accent",
    "accent_soft",
    "purple",
    "amber",
    "red",
];

/// Human-friendly labels for the 16 colour tokens, in the same order as [`TOKEN_KEYS`].
pub const TOKEN_LABELS: [&str; 16] = [
    "Background",
    "Panel",
    "Deep panel",
    "Card",
    "Card hover",
    "Field",
    "Border",
    "Soft border",
    "Text",
    "Muted text",
    "Faint text",
    "Accent",
    "Accent soft",
    "Purple",
    "Amber",
    "Red",
];

/// Colour groups for the editor's two-column grid: `(heading, token indices)`.
/// Left column: Surfaces + Lines; right column: Text + Accent & status.
pub const TOKEN_GROUPS: [(&str, &[usize]); 4] = [
    ("Surfaces", &[0, 1, 2, 3, 4, 5]),
    ("Lines", &[6, 7]),
    ("Text", &[8, 9, 10]),
    ("Accent & status", &[11, 12, 13, 14, 15]),
];

/// A `SaveCustomTheme` command sent to the engine and awaiting confirmation in the
/// snapshot. The editor stays open with this pending save set until the snapshot shows
/// the saved theme selected (close the editor), the engine reports an error (keep the
/// draft with an inline error), or [`SAVE_CONFIRM_TIMEOUT`] elapses.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingThemeSave {
    pub id: String,
    pub palette: ThemePalette,
    pub started_at: Instant,
}

/// Draft state of the in-app theme maker/editor. Bounded: one name plus 16 hex strings,
/// the selected base id and (when editing) the existing custom theme id.
pub struct ThemeEditorState {
    /// Existing custom theme id when editing; `None` when creating a new theme.
    pub editing_id: Option<String>,
    /// Display name draft (required non-empty on save).
    pub name: TextEdit,
    /// Draft Dark/Light mode.
    pub light: bool,
    /// Currently loaded "Start from" theme id (built-in or custom).
    pub base: String,
    /// Draft hex strings in [`TOKEN_KEYS`] order.
    pub colors: [TextEdit; 16],
    /// Inline validation error from the last Save attempt.
    pub error: Option<String>,
    /// A save sent to the engine that is not yet confirmed by the snapshot.
    pub pending_save: Option<PendingThemeSave>,
}

impl ThemeEditorState {
    fn from_colors(
        editing_id: Option<String>,
        name: impl Into<String>,
        base: String,
        light: bool,
        colors: [String; 16],
    ) -> Self {
        Self {
            editing_id,
            name: TextEdit::new(name),
            light,
            base,
            colors: std::array::from_fn(|i| TextEdit::new(colors[i].clone())),
            error: None,
            pending_save: None,
        }
    }

    /// True while any editor text field has keyboard focus.
    pub fn any_focused(&self) -> bool {
        self.name.focused || self.colors.iter().any(|c| c.focused)
    }

    /// True while a Save is awaiting engine confirmation (Save/Reset/Cancel are disabled).
    pub fn saving(&self) -> bool {
        self.pending_save.is_some()
    }
}

/// Clear keyboard focus from the editor's text fields (called when the open draft leaves
/// the Appearance screen so shortcuts are not blocked by an unmounted focused field).
/// Returns true when any field was focused.
pub fn blur_editor(ed: &mut ThemeEditorState) -> bool {
    let mut changed = std::mem::replace(&mut ed.name.focused, false);
    for field in &mut ed.colors {
        changed |= std::mem::replace(&mut field.focused, false);
    }
    changed
}

/// True for `#RRGGBB` (ASCII hex digits, case-insensitive, surrounding whitespace ignored).
pub fn is_valid_hex(raw: &str) -> bool {
    let raw = raw.trim();
    raw.len() == 7 && raw.starts_with('#') && raw[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Trimmed `#RRGGBB` with uppercase digits when valid; raw trimmed text otherwise.
pub fn normalize_hex(raw: &str) -> String {
    let raw = raw.trim();
    if is_valid_hex(raw) {
        format!("#{}", raw[1..].to_ascii_uppercase())
    } else {
        raw.to_string()
    }
}

fn palette_colors(p: &ThemePalette) -> [String; 16] {
    [
        normalize_hex(&p.bg),
        normalize_hex(&p.panel),
        normalize_hex(&p.panel_deep),
        normalize_hex(&p.card),
        normalize_hex(&p.card_hover),
        normalize_hex(&p.field),
        normalize_hex(&p.border),
        normalize_hex(&p.border_soft),
        normalize_hex(&p.text),
        normalize_hex(&p.muted),
        normalize_hex(&p.faint),
        normalize_hex(&p.accent),
        normalize_hex(&p.accent_soft),
        normalize_hex(&p.purple),
        normalize_hex(&p.amber),
        normalize_hex(&p.red),
    ]
}

fn builtin_colors(bp: &crate::api::BuiltinPalette) -> [String; 16] {
    [
        normalize_hex(bp.bg),
        normalize_hex(bp.panel),
        normalize_hex(bp.panel_deep),
        normalize_hex(bp.card),
        normalize_hex(bp.card_hover),
        normalize_hex(bp.field),
        normalize_hex(bp.border),
        normalize_hex(bp.border_soft),
        normalize_hex(bp.text),
        normalize_hex(bp.muted),
        normalize_hex(bp.faint),
        normalize_hex(bp.accent),
        normalize_hex(bp.accent_soft),
        normalize_hex(bp.purple),
        normalize_hex(bp.amber),
        normalize_hex(bp.red),
    ]
}

/// Resolve a built-in or custom theme id to `(canonical id, light, 16 colours)`.
fn resolve_source(id: &str, custom: &[CustomTheme]) -> Option<(String, bool, [String; 16])> {
    let id = id.trim();
    if let Some(bp) = builtin_palette(id) {
        return Some((bp.id.to_string(), bp.light, builtin_colors(bp)));
    }
    custom
        .iter()
        .find(|t| t.id.eq_ignore_ascii_case(id))
        .map(|t| (t.id.clone(), t.palette.light, palette_colors(&t.palette)))
}

/// Currently active theme id in the UI, falling back to `graphite` when unknown.
fn active_theme_id(s: &AppState) -> String {
    let candidate = if s.theme_name.trim().is_empty() {
        s.last_snapshot.settings.theme.trim().to_string()
    } else {
        s.theme_name.trim().to_string()
    };
    resolve_source(&candidate, &s.last_snapshot.custom_themes)
        .map(|(id, _, _)| id)
        .unwrap_or_else(|| "graphite".to_string())
}

/// Open the theme maker for a new theme, prefilled from the currently active theme's
/// palette with a blank name. Local-only: sends no command and writes nothing.
pub fn open_new_theme(s: &mut AppState) {
    let active = active_theme_id(s);
    let Some((base, light, colors)) = resolve_source(&active, &s.last_snapshot.custom_themes)
    else {
        return;
    };
    s.theme_editor = Some(ThemeEditorState::from_colors(
        None,
        String::new(),
        base,
        light,
        colors,
    ));
    s.open_select = None;
}

/// Open the theme maker to edit an existing custom theme. Returns false when no custom
/// theme with that id is loaded. Local-only.
pub fn open_edit_theme(s: &mut AppState, id: &str) -> bool {
    let Some(theme) = s
        .last_snapshot
        .custom_themes
        .iter()
        .find(|t| t.id.eq_ignore_ascii_case(id.trim()))
    else {
        return false;
    };
    let name = {
        let name = theme.palette.name.trim();
        if name.is_empty() {
            theme.id.clone()
        } else {
            name.to_string()
        }
    };
    let colors = palette_colors(&theme.palette);
    let light = theme.palette.light;
    let canonical = theme.id.clone();
    s.theme_editor = Some(ThemeEditorState::from_colors(
        Some(canonical.clone()),
        name,
        canonical,
        light,
        colors,
    ));
    s.open_select = None;
    true
}

/// Load a built-in or custom theme's colours + light/dark mode into the open editor,
/// keeping the typed name. Local-only: sends no command and writes nothing.
pub fn apply_base_to_editor(s: &mut AppState, base_id: &str) -> bool {
    let Some((canonical, light, colors)) = resolve_source(base_id, &s.last_snapshot.custom_themes)
    else {
        return false;
    };
    if let Some(ed) = s.theme_editor.as_mut() {
        ed.colors = std::array::from_fn(|i| TextEdit::new(colors[i].clone()));
        ed.light = light;
        ed.base = canonical;
        ed.error = None;
        true
    } else {
        false
    }
}

/// Restore the open editor's colours and light/dark mode from the last loaded base.
/// Local-only: sends no command and writes nothing.
pub fn reset_theme_editor(s: &mut AppState) {
    let base = s
        .theme_editor
        .as_ref()
        .map(|ed| ed.base.clone())
        .unwrap_or_else(|| "graphite".to_string());
    if !apply_base_to_editor(s, &base) {
        let _ = apply_base_to_editor(s, "graphite");
    }
}

/// Slug for a new theme id: ASCII lowercase, runs of non-alphanumerics become `-`,
/// leading/trailing `-` trimmed, empty becomes `custom-theme`, capped to the storage
/// id length limit.
pub fn slugify_theme_name(name: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    if out.is_empty() {
        out.push_str("custom-theme");
    }
    if out.len() > 64 {
        out.truncate(64);
        while out.ends_with('-') {
            out.pop();
        }
        if out.is_empty() {
            out.push_str("custom-theme");
        }
    }
    out
}

/// Unique id for a new theme based on its name: the slug, with `-2`, `-3`, ... appended
/// when it is a built-in id or already a loaded custom theme id.
pub fn unique_theme_id(name: &str, custom_ids: &[String]) -> String {
    let base = slugify_theme_name(name);
    let taken = |candidate: &str| {
        is_builtin_theme_id(candidate)
            || custom_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(candidate))
    };
    if !taken(&base) {
        return base;
    }
    let mut n = 2u32;
    loop {
        let suffix = format!("-{n}");
        let max_stem = 64usize.saturating_sub(suffix.len());
        let mut stem = base.clone();
        if stem.len() > max_stem {
            stem.truncate(max_stem);
            while stem.ends_with('-') {
                stem.pop();
            }
            if stem.is_empty() {
                stem.push_str("theme");
            }
        }
        let candidate = format!("{stem}{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Validate the editor draft and build a normalized `ThemePalette` (name trimmed, hex
/// tokens uppercased `#RRGGBB`). Errors list the missing name and/or invalid fields.
pub fn build_palette(ed: &ThemeEditorState) -> Result<ThemePalette, String> {
    let name = ed.name.text.trim();
    let mut parts: Vec<String> = Vec::new();
    if name.is_empty() {
        parts.push("Theme name is required.".to_string());
    }
    let mut hexes: Vec<String> = Vec::with_capacity(16);
    let mut invalid: Vec<String> = Vec::new();
    for i in 0..16 {
        let raw = ed.colors[i].text.trim();
        if is_valid_hex(raw) {
            hexes.push(normalize_hex(raw));
        } else {
            invalid.push(format!("{} ({})", TOKEN_LABELS[i], TOKEN_KEYS[i]));
        }
    }
    if !invalid.is_empty() {
        parts.push(format!(
            "Invalid colours: {}. Use #RRGGBB hex values.",
            invalid.join(", ")
        ));
    }
    if !parts.is_empty() {
        return Err(parts.join(" "));
    }
    let [bg, panel, panel_deep, card, card_hover, field, border, border_soft, text, muted, faint, accent, accent_soft, purple, amber, red]: [String; 16] =
        hexes.try_into().expect("exactly 16 colour tokens");
    Ok(ThemePalette {
        name: name.to_string(),
        light: ed.light,
        bg,
        panel,
        panel_deep,
        card,
        card_hover,
        field,
        border,
        border_soft,
        text,
        muted,
        faint,
        accent,
        accent_soft,
        purple,
        amber,
        red,
    })
}

/// Validate the draft and, when valid, send one `SaveCustomTheme` command. The editor stays
/// open with a pending save until the engine confirms it in the snapshot (see
/// [`confirm_pending_save`]); invalid drafts stay open with an inline error and send
/// nothing. Nothing is sent or written while the user is editing.
pub fn save_theme_editor(s: &mut AppState, tx: &mut Tx) {
    let outcome: Result<(String, ThemePalette), String> = (|| {
        let Some(ed) = s.theme_editor.as_ref() else {
            return Err(String::new());
        };
        if ed.pending_save.is_some() {
            // A save is already in flight; ignore repeated presses.
            return Err(String::new());
        }
        let palette = build_palette(ed)?;
        let id = match &ed.editing_id {
            Some(id) => id.clone(),
            None => {
                let ids: Vec<String> = s
                    .last_snapshot
                    .custom_themes
                    .iter()
                    .map(|t| t.id.clone())
                    .collect();
                unique_theme_id(&ed.name.text, &ids)
            }
        };
        Ok((id, palette))
    })();
    match outcome {
        Ok((id, palette)) => {
            if let Some(ed) = s.theme_editor.as_mut() {
                ed.error = None;
                // Keep the id so a retry after a failed/timed-out save overwrites this
                // theme instead of creating a duplicate with a `-2` suffix.
                ed.editing_id = Some(id.clone());
                ed.pending_save = Some(PendingThemeSave {
                    id: id.clone(),
                    palette: palette.clone(),
                    started_at: Instant::now(),
                });
            }
            s.open_select = None;
            s.send(Command::SaveCustomTheme { id, palette });
            toast_info(s, tx, "Saving theme\u{2026}");
        }
        Err(msg) => {
            if let Some(ed) = s.theme_editor.as_mut() {
                if !msg.is_empty() {
                    ed.error = Some(msg);
                }
            }
        }
    }
}

/// True when the snapshot confirms `pending` was written and selected: a custom theme with
/// the same id and exact palette exists and `settings.theme` selects it.
fn save_confirmed(pending: &PendingThemeSave, custom_themes: &[CustomTheme], theme: &str) -> bool {
    theme.trim().eq_ignore_ascii_case(&pending.id)
        && custom_themes
            .iter()
            .any(|t| t.id.eq_ignore_ascii_case(&pending.id) && t.palette == pending.palette)
}

/// Reconcile a pending save with the latest engine snapshot (called from the UI poll, no
/// timer of its own). Closes the editor once the snapshot confirms the theme was saved and
/// selected; if the engine has not confirmed within [`SAVE_CONFIRM_TIMEOUT`], clears the
/// pending state and keeps the draft open with an inline error. Returns true when state
/// changed.
pub fn confirm_pending_save(s: &mut AppState, now: Instant) -> bool {
    let Some(ed) = s.theme_editor.as_ref() else {
        return false;
    };
    let Some(pending) = ed.pending_save.as_ref() else {
        return false;
    };
    let id = pending.id.clone();
    let palette = pending.palette.clone();
    let started_at = pending.started_at;
    if save_confirmed(
        &PendingThemeSave {
            id,
            palette,
            started_at,
        },
        &s.last_snapshot.custom_themes,
        &s.last_snapshot.settings.theme,
    ) {
        s.theme_editor = None;
        s.open_select = None;
        return true;
    }
    if now.saturating_duration_since(started_at) >= SAVE_CONFIRM_TIMEOUT {
        if let Some(ed) = s.theme_editor.as_mut() {
            ed.pending_save = None;
            ed.error = Some("Saving the theme took too long \u{2014} try again.".to_string());
        }
        return true;
    }
    false
}

/// A failed save reported by the engine (Error notice): keep the draft open, clear the
/// pending state and show the message inline. Returns true when a pending save was waiting.
pub fn fail_pending_save(s: &mut AppState, message: &str) -> bool {
    let Some(ed) = s.theme_editor.as_mut() else {
        return false;
    };
    if ed.pending_save.is_none() {
        return false;
    }
    ed.pending_save = None;
    ed.error = Some(message.trim().to_string());
    true
}

/// Preview palette built from the draft. Invalid tokens fall back to `fallback` colours
/// so the preview always renders.
pub fn draft_palette(ed: &ThemeEditorState, fallback: &Pal) -> Pal {
    let c = |i: usize, fb: Color| hex(ed.colors[i].text.trim()).unwrap_or(fb);
    Pal {
        light: ed.light,
        bg: c(0, fallback.bg),
        panel: c(1, fallback.panel),
        panel_deep: c(2, fallback.panel_deep),
        card: c(3, fallback.card),
        card_hover: c(4, fallback.card_hover),
        field: c(5, fallback.field),
        border: c(6, fallback.border),
        border_soft: c(7, fallback.border_soft),
        text: c(8, fallback.text),
        muted: c(9, fallback.muted),
        faint: c(10, fallback.faint),
        accent: c(11, fallback.accent),
        accent_soft: c(12, fallback.accent_soft),
        purple: c(13, fallback.purple),
        amber: c(14, fallback.amber),
        red: c(15, fallback.red),
    }
}

const CONTRAST_INKS: [(usize, &str); 3] = [(8, "text"), (9, "muted"), (10, "faint")];
const CONTRAST_SURFACES: [(usize, &str); 5] = [
    (0, "bg"),
    (1, "panel"),
    (2, "panel_deep"),
    (3, "card"),
    (4, "card_hover"),
];

/// One text-on-surface contrast pair below WCAG AA.
#[derive(Clone, Debug, PartialEq)]
pub struct ContrastIssue {
    pub ink: &'static str,
    pub surface: &'static str,
    pub ratio: f64,
}

/// Non-blocking contrast result for the draft (`text`/`muted`/`faint` on the five main
/// surfaces). `available` is false while any of those tokens is not valid `#RRGGBB`.
#[derive(Clone, Debug, PartialEq)]
pub struct ContrastCheck {
    pub available: bool,
    pub worst: Option<ContrastIssue>,
    pub issue_count: usize,
}

fn parse_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let raw = raw.trim();
    if !is_valid_hex(raw) {
        return None;
    }
    let r = u8::from_str_radix(&raw[1..3], 16).ok()?;
    let g = u8::from_str_radix(&raw[3..5], 16).ok()?;
    let b = u8::from_str_radix(&raw[5..7], 16).ok()?;
    Some((r, g, b))
}

fn luminance(rgb: (u8, u8, u8)) -> f64 {
    let channel = |v: u8| {
        let c = v as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgb.0) + 0.7152 * channel(rgb.1) + 0.0722 * channel(rgb.2)
}

/// Compute the draft's contrast issues (pure; called only while rendering the open editor).
pub fn contrast_check(ed: &ThemeEditorState) -> ContrastCheck {
    let mut rgb = [(0u8, 0u8, 0u8); 11];
    for (i, slot) in rgb.iter_mut().enumerate() {
        let Some(parsed) = parse_rgb(&ed.colors[i].text) else {
            return ContrastCheck {
                available: false,
                worst: None,
                issue_count: 0,
            };
        };
        *slot = parsed;
    }
    let mut issues: Vec<(f64, &'static str, &'static str)> = Vec::new();
    for (ink_idx, ink_name) in CONTRAST_INKS {
        let ink = luminance(rgb[ink_idx]);
        for (surface_idx, surface_name) in CONTRAST_SURFACES {
            let surface = luminance(rgb[surface_idx]);
            let (hi, lo) = if ink >= surface {
                (ink, surface)
            } else {
                (surface, ink)
            };
            let ratio = (hi + 0.05) / (lo + 0.05);
            if ratio < 4.5 {
                issues.push((ratio, ink_name, surface_name));
            }
        }
    }
    issues.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let worst = issues.first().map(|(ratio, ink, surface)| ContrastIssue {
        ink,
        surface,
        ratio: *ratio,
    });
    ContrastCheck {
        available: true,
        issue_count: issues.len(),
        worst,
    }
}

/// One-line contrast message: `(ok, text)`. `None` while required tokens are invalid.
pub fn contrast_message(check: &ContrastCheck) -> Option<(bool, String)> {
    if !check.available {
        return None;
    }
    match &check.worst {
        None => Some((
            true,
            "Text contrast looks good \u{2014} text colours are at least 4.5:1 on the main surfaces."
                .to_string(),
        )),
        Some(issue) => {
            let more = match check.issue_count {
                0 | 1 => String::new(),
                2 => " 1 more pair is below 4.5:1.".to_string(),
                n => format!(" {} more pairs are below 4.5:1.", n - 1),
            };
            Some((
                false,
                format!(
                    "Text contrast: {} on {} is {:.1}:1 (aim for 4.5:1).{}",
                    issue.ink, issue.surface, issue.ratio, more
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::palette;

    fn graphite_colors() -> [String; 16] {
        builtin_colors(builtin_palette("graphite").unwrap())
    }

    fn editor(name: &str, colors: [String; 16]) -> ThemeEditorState {
        ThemeEditorState::from_colors(None, name, "graphite".into(), false, colors)
    }

    #[test]
    fn token_metadata_matches_order_and_groups() {
        assert_eq!(TOKEN_KEYS.len(), 16);
        assert_eq!(TOKEN_LABELS.len(), 16);
        let mut seen = 0usize;
        for (_, indices) in TOKEN_GROUPS {
            for &i in indices {
                assert!(i < 16);
                seen += 1;
            }
        }
        assert_eq!(seen, 16);
        for (i, key) in TOKEN_KEYS.iter().enumerate() {
            assert!(!key.is_empty());
            assert!(!TOKEN_LABELS[i].is_empty());
        }
        assert_eq!(TOKEN_KEYS[0], "bg");
        assert_eq!(TOKEN_KEYS[15], "red");
    }

    #[test]
    fn hex_validation_and_normalization_are_case_insensitive() {
        for ok in ["#aabbcc", " #AABBCC ", "#00ff11"] {
            assert!(is_valid_hex(ok), "{ok:?}");
            let n = normalize_hex(ok);
            assert_eq!(n.len(), 7);
            assert!(n.starts_with('#'));
            assert_eq!(n, n.to_ascii_uppercase());
        }
        for bad in [
            "", "#fff", "aabbcc", "#gggggg", "#1234567", "#12345", "#12 345",
        ] {
            assert!(!is_valid_hex(bad), "{bad:?}");
        }
    }

    #[test]
    fn slugify_and_unique_ids_handle_edges_and_builtins() {
        assert_eq!(slugify_theme_name("My  Theme!!"), "my-theme");
        assert_eq!(slugify_theme_name("  --A--B-- "), "a-b");
        assert_eq!(slugify_theme_name("Lavender Haze"), "lavender-haze");
        assert_eq!(slugify_theme_name("!!!"), "custom-theme");
        assert_eq!(slugify_theme_name("   "), "custom-theme");
        assert_eq!(slugify_theme_name("Caf\u{e9} Theme"), "caf-theme");
        assert_eq!(slugify_theme_name("Already-slugged_1"), "already-slugged-1");

        assert_eq!(unique_theme_id("Ocean", &[]), "ocean");
        assert_eq!(unique_theme_id("Ocean", &["ocean".into()]), "ocean-2");
        assert_eq!(
            unique_theme_id("Ocean", &["ocean".into(), "ocean-2".into()]),
            "ocean-3"
        );
        assert_eq!(unique_theme_id("Ocean", &["OCEAN".into()]), "ocean-2");
        // Built-in ids are reserved: new themes get a suffix instead.
        assert_eq!(unique_theme_id("Ember", &[]), "ember-2");
        assert_eq!(unique_theme_id("Lavender Haze", &[]), "lavender-haze-2");
        assert_eq!(unique_theme_id("Graphite", &[]), "graphite-2");
        // Over-long names stay within the 64-character id limit and remain unique.
        let long = "Very ".repeat(30);
        let id = unique_theme_id(&long, &[]);
        assert!(id.len() <= 64, "len {}", id.len());
        let id2 = unique_theme_id(&long, std::slice::from_ref(&id));
        assert!(id2.len() <= 64, "len {}", id2.len());
        assert_ne!(id, id2);
        assert!(id2.ends_with("-2"));
    }

    #[test]
    fn build_palette_trims_name_and_normalizes_hex_to_uppercase() {
        let colors: [String; 16] = [
            " #aabbcc ",
            "#112233",
            "#111111",
            "#222222",
            "#333333",
            "#010101",
            "#444444",
            "#555555",
            "#ffffff",
            "#dddddd",
            "#cccccc",
            "#ff8800",
            "#220000",
            "#aa00aa",
            "#cc9900",
            "#dd3333",
        ]
        .map(str::to_string);
        let mut ed = editor("  My Theme  ", colors);
        ed.light = true;
        let p = build_palette(&ed).expect("valid draft");
        assert_eq!(p.name, "My Theme");
        assert!(p.light);
        assert_eq!(p.bg, "#AABBCC");
        assert_eq!(p.accent, "#FF8800");
        assert_eq!(p.red, "#DD3333");
        p.validate().expect("normalized palette is valid");
        assert!(p.light);
    }

    #[test]
    fn build_palette_reports_missing_name_and_lists_invalid_fields() {
        let mut ed = editor("   ", graphite_colors());
        let err = build_palette(&ed).unwrap_err();
        assert!(err.contains("Theme name is required."), "{err}");
        assert!(!err.contains("Invalid colours"), "{err}");

        ed.name = TextEdit::new("Bad colours");
        ed.colors[0] = TextEdit::new("#12345");
        ed.colors[11] = TextEdit::new("orange");
        ed.colors[15] = TextEdit::new("#GGGGGG");
        let err = build_palette(&ed).unwrap_err();
        assert!(err.contains("Invalid colours:"), "{err}");
        assert!(err.contains("Background (bg)"), "{err}");
        assert!(err.contains("Accent (accent)"), "{err}");
        assert!(err.contains("Red (red)"), "{err}");
        assert!(!err.contains("Panel (panel)"), "{err}");
        assert!(!err.contains("Theme name is required"), "{err}");

        // Both problems are listed together.
        ed.name = TextEdit::new(" ");
        let err = build_palette(&ed).unwrap_err();
        assert!(err.contains("Theme name is required."), "{err}");
        assert!(err.contains("Invalid colours:"), "{err}");
    }

    #[test]
    fn draft_palette_parses_valid_tokens_and_falls_back_on_invalid() {
        let fallback = palette("graphite");
        let mut colors = graphite_colors();
        colors[0] = "#010203".into();
        colors[11] = "not-a-colour".into();
        let mut ed = editor("Draft", colors);
        ed.light = true;
        let p = draft_palette(&ed, &fallback);
        assert!(p.light);
        assert_eq!(p.bg, hex("#010203").unwrap());
        assert_eq!(p.accent, fallback.accent);
        assert_eq!(p.purple, fallback.purple);
    }

    #[test]
    fn contrast_check_good_theme_matches_builtin_baseline() {
        // Graphite passes WCAG AA with its 4.5:1 muted/faint tokens.
        let ed = editor("Graphite", graphite_colors());
        let check = contrast_check(&ed);
        assert!(check.available);
        assert_eq!(check.issue_count, 0);
        assert!(check.worst.is_none());
        let (ok, msg) = contrast_message(&check).expect("message");
        assert!(ok);
        assert!(msg.contains("Text contrast looks good"), "{msg}");

        // Every built-in palette passes the same check (checked via a draft of its tokens).
        for bp in &crate::api::BUILTIN_PALETTES {
            let ed = editor(bp.name, builtin_colors(bp));
            let check = contrast_check(&ed);
            assert!(check.available);
            assert_eq!(
                check.issue_count, 0,
                "{} should have no contrast issues",
                bp.id
            );
        }
    }

    #[test]
    fn contrast_check_warns_on_low_ratios_without_blocking_save() {
        let fallback = palette("graphite");
        let mut colors = graphite_colors();
        colors[0] = "#000000".into();
        colors[1] = "#000000".into();
        colors[2] = "#000000".into();
        colors[3] = "#444444".into();
        colors[4] = "#000000".into();
        colors[8] = "#FFFFFF".into();
        colors[9] = "#555555".into();
        colors[10] = "#FFFFFF".into();
        let ed = editor("Dim", colors);
        let check = contrast_check(&ed);
        assert!(check.available);
        assert!(check.issue_count > 0);
        let (ok, msg) = contrast_message(&check).expect("message");
        assert!(!ok);
        assert!(msg.starts_with("Text contrast: muted on card is "), "{msg}");
        assert!(msg.contains("(aim for 4.5:1)."), "{msg}");
        assert!(msg.contains("more pairs are below 4.5:1."), "{msg}");
        // Warnings never block saving: the palette itself is still valid.
        let p = build_palette(&ed).expect("contrast warnings do not block save");
        assert_eq!(p.bg, "#000000");
        let _ = draft_palette(&ed, &fallback);
    }

    #[test]
    fn contrast_check_unavailable_while_tokens_are_invalid() {
        let mut ed = editor("Invalid", graphite_colors());
        ed.colors[9] = TextEdit::new("bad");
        let check = contrast_check(&ed);
        assert!(!check.available);
        assert!(contrast_message(&check).is_none());
    }

    #[test]
    fn resolving_sources_handles_builtins_customs_and_unknowns() {
        let bp = builtin_palette("ember").unwrap();
        let (id, light, colors) = resolve_source(" EMBER ", &[]).expect("ember builtin");
        assert_eq!(id, "ember");
        assert!(!light);
        assert_eq!(colors[0], bp.bg);
        assert_eq!(colors[11], bp.accent);
        assert!(resolve_source("does-not-exist", &[]).is_none());

        let custom = CustomTheme {
            id: "ocean".into(),
            palette: ThemePalette {
                name: "Ocean".into(),
                light: true,
                ..build_palette(&editor("x", graphite_colors())).unwrap()
            },
        };
        let (id, light, colors) = resolve_source("OCEAN", &[custom]).unwrap();
        assert_eq!(id, "ocean");
        assert!(light);
        assert_eq!(colors[0], "#0E1013");
    }

    #[test]
    fn blur_editor_clears_field_focus() {
        let mut ed = editor("Focus", graphite_colors());
        assert!(!blur_editor(&mut ed));
        ed.name.focused = true;
        ed.colors[3].focused = true;
        assert!(blur_editor(&mut ed));
        assert!(!ed.any_focused());
        assert!(!blur_editor(&mut ed));
    }

    #[test]
    fn pending_save_confirms_only_for_matching_id_palette_and_selection() {
        let palette = build_palette(&editor("Ocean", graphite_colors())).unwrap();
        let pending = PendingThemeSave {
            id: "ocean".into(),
            palette: palette.clone(),
            started_at: Instant::now(),
        };
        let custom = CustomTheme {
            id: "ocean".into(),
            palette: palette.clone(),
        };
        let only = std::slice::from_ref(&custom);
        assert!(save_confirmed(&pending, only, "ocean"));
        assert!(save_confirmed(&pending, only, " OCEAN "));
        // Wrong selection, different palette or missing theme never confirms.
        assert!(!save_confirmed(&pending, only, "graphite"));
        assert!(!save_confirmed(&pending, only, "ember"));
        let mut other = palette.clone();
        other.accent = "#000000".into();
        let other_custom = CustomTheme {
            id: "ocean".into(),
            palette: other,
        };
        assert!(!save_confirmed(&pending, &[other_custom], "ocean"));
        assert!(!save_confirmed(&pending, &[], "ocean"));
    }
}
