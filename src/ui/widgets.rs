//! Small shared visual pieces and the SVG icon set (no external icon font needed).

use rune::{el, icon, row, text, Color, Cursor, El, Icon, Key, KeyEvent, TextEdit, TextStyle, Tx};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};

use super::theme::{Heights, Pal, Radius, Space};
use super::AppState;

macro_rules! ic {
    ($name:ident, $id:literal, $body:literal) => {
        pub static $name: Icon = Icon {
            name: $id,
            view: 16.0,
            body: $body,
        };
    };
}

ic!(
    GRIP,
    "omm-grip",
    r#"<circle cx="5.5" cy="4" r="1.15" fill="currentColor"/><circle cx="10.5" cy="4" r="1.15" fill="currentColor"/><circle cx="5.5" cy="8" r="1.15" fill="currentColor"/><circle cx="10.5" cy="8" r="1.15" fill="currentColor"/><circle cx="5.5" cy="12" r="1.15" fill="currentColor"/><circle cx="10.5" cy="12" r="1.15" fill="currentColor"/>"#
);
ic!(
    MAXIMIZE,
    "omm-maximize",
    r#"<rect x="3.2" y="3.2" width="9.6" height="9.6" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.4"/>"#
);
ic!(
    KEYBOARD,
    "omm-keyboard",
    r#"<rect x="1.8" y="4" width="12.4" height="8" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.25"/><path d="M4.4 6.4h.9M7.5 6.4h.9M10.6 6.4h.9M4.6 9.2h6.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#
);
ic!(
    MINIMIZE,
    "omm-minimize",
    r#"<path d="M3.5 8.5h9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><rect x="2.8" y="2.8" width="10.4" height="10.4" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.3"/>"#
);
ic!(
    CLOSE,
    "omm-close",
    r#"<path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
ic!(
    CHEVRON_DOWN,
    "omm-chevron-down",
    r#"<path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    CHEVRON_RIGHT,
    "omm-chevron-right",
    r#"<path d="M6 4l4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    PLAY,
    "omm-play",
    r#"<path d="M5 3.3v9.4l7.4-4.7z" fill="currentColor"/>"#
);
ic!(
    PAUSE,
    "omm-pause",
    r#"<rect x="4.2" y="3.4" width="2.6" height="9.2" rx="0.7" fill="currentColor"/><rect x="9.2" y="3.4" width="2.6" height="9.2" rx="0.7" fill="currentColor"/>"#
);
ic!(
    STOP,
    "omm-stop",
    r#"<rect x="4" y="4" width="8" height="8" rx="1.3" fill="currentColor"/>"#
);
ic!(
    PREV,
    "omm-prev",
    r#"<path d="M4 3.6v8.8" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><path d="M12.6 3.5v9L6.4 8z" fill="currentColor"/>"#
);
ic!(
    NEXT,
    "omm-next",
    r#"<path d="M12 3.6v8.8" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><path d="M3.4 3.5v9L9.6 8z" fill="currentColor"/>"#
);
ic!(
    VOLUME,
    "omm-volume",
    r#"<path d="M2.8 6h2.4L8.8 3.4v9.2L5.2 10H2.8z" fill="currentColor"/><path d="M11 5.4a3.3 3.3 0 010 5.2M12.6 3.8a5.6 5.6 0 010 8.4" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#
);
ic!(
    GEAR,
    "omm-gear",
    r#"<circle cx="8" cy="8" r="2.1" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 1.9v1.5M8 12.6v1.5M1.9 8h1.5M12.6 8h1.5M3.7 3.7l1.1 1.1M11.2 11.2l1.1 1.1M12.3 3.7l-1.1 1.1M4.8 11.2l-1.1 1.1" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#
);
ic!(
    DOTS,
    "omm-dots",
    r#"<circle cx="3.5" cy="8" r="1.25" fill="currentColor"/><circle cx="8" cy="8" r="1.25" fill="currentColor"/><circle cx="12.5" cy="8" r="1.25" fill="currentColor"/>"#
);
ic!(
    PLUS,
    "omm-plus",
    r#"<path d="M8 3.2v9.6M3.2 8h9.6" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#
);
ic!(
    TRASH,
    "omm-trash",
    r#"<path d="M3.2 4.6h9.6M6.2 4.4V3h3.6v1.4M4.5 4.8l.6 8h5.8l.6-8M6.8 7v3.6M9.2 7v3.6" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    UP,
    "omm-up",
    r#"<path d="M8 12.8V3.6M4.4 7.2L8 3.6l3.6 3.6" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    DOWN,
    "omm-down",
    r#"<path d="M8 3.2v9.2M4.4 8.8L8 12.4l3.6-3.6" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    SEARCH,
    "omm-search",
    r#"<circle cx="7" cy="7" r="3.8" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M10 10l3.2 3.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#
);
ic!(
    IMPORT,
    "omm-import",
    r#"<path d="M8 2.8v7.4M5 7.4l3 3 3-3M2.8 12.6h10.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    LINK,
    "omm-link",
    r#"<path d="M6.6 9.4l2.8-2.8M5.8 5.2l1-1a2.7 2.7 0 013.8 3.8l-1 1M10.2 6.8l-1 1a2.7 2.7 0 01-3.8-3.8" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><path d="M4 11.4l-1 1M12.4 4l-.9.9" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#
);
ic!(
    REFRESH,
    "omm-refresh",
    r#"<path d="M12.6 8a4.6 4.6 0 11-1.5-3.4M12.8 2.4v2.8h-2.8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    BACK,
    "omm-back",
    r#"<path d="M9.8 3.4L5.2 8l4.6 4.6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    FOLDER,
    "omm-folder",
    r#"<path d="M2.4 4.2h4l1.3 1.5h5.9v6.4a1 1 0 01-1 1H3.4a1 1 0 01-1-1z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#
);
ic!(
    MUSIC,
    "omm-music",
    r#"<path d="M6.2 11.6V4l6-1.2v7.4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><circle cx="4.6" cy="11.8" r="1.7" fill="currentColor"/><circle cx="10.6" cy="10.4" r="1.7" fill="currentColor"/>"#
);
ic!(
    EXPAND,
    "omm-expand",
    r#"<path d="M9.5 2.8h3.7v3.7M13 3l-4.4 4.4M6.5 13.2H2.8V9.5M3 13l4.4-4.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    EXTERNAL,
    "omm-external",
    r#"<path d="M6.5 3.4H3.6a1 1 0 00-1 1v8a1 1 0 001 1h8a1 1 0 001-1V9.5M9.2 2.8h4v4M13 3L7.6 8.4" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    CHECK,
    "omm-check",
    r#"<path d="M3.4 8.4l3 3 6.2-6.6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    WARNING,
    "omm-warning",
    r#"<path d="M8 2.6l6 10.6H2z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><path d="M8 6.4v2.8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="8" cy="11.2" r="0.8" fill="currentColor"/>"#
);
ic!(
    ERROR,
    "omm-error",
    r#"<circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M6.1 6.1l3.8 3.8M9.9 6.1l-3.8 3.8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
ic!(
    HEADPHONES,
    "omm-headphones",
    r#"<path d="M3 9.4V8a5 5 0 0110 0v1.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><rect x="2.2" y="8.8" width="2.8" height="4.4" rx="1.2" fill="currentColor"/><rect x="11" y="8.8" width="2.8" height="4.4" rx="1.2" fill="currentColor"/>"#
);
ic!(
    PLUG,
    "omm-plug",
    r#"<path d="M6 2.2v2.9M10 2.2v2.9M4.2 5.1h7.6v2.2a3.8 3.8 0 01-7.6 0zM8 11.1v2.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#
);
ic!(
    CABLE,
    "omm-cable",
    r#"<path d="M3.4 2.4v4.1a4.6 4.6 0 009.2 0V2.4" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><path d="M2.2 2.4h2.4M11.4 2.4h2.4" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#
);
ic!(
    MONITOR,
    "omm-monitor",
    r#"<rect x="1.9" y="2.7" width="12.2" height="7.9" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M5.6 13.3h4.8M8 10.6v2.7" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#
);
ic!(
    PACKAGE,
    "omm-package",
    r#"<path d="M8 1.9l5.3 2.8v6.6L8 14.1l-5.3-2.8V4.7z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><path d="M2.9 4.8L8 7.6l5.1-2.8M8 7.6v6.3" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#
);
ic!(
    LAYERS,
    "omm-layers",
    r#"<path d="M8 2.2l6 3.1-6 3.1-6-3.1z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><path d="M2.4 8.5L8 11.4l5.6-2.9M2.4 11.3L8 14.2l5.6-2.9" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#
);

/// Icon-only, ghost-muted, small glyph with a `Heights::BUTTON_SM` square hit target:
/// the standard secondary action button.
pub fn icon_btn(icon: &'static Icon, label: &str) -> IconButton {
    IconButton::new(icon)
        .label(label)
        .help(label)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .side(Heights::BUTTON_SM)
}

/// Icon-only, ghost, small glyph with a `Heights::BUTTON_SM` square hit target: used for
/// transport-adjacent and list actions.
pub fn icon_btn_ghost(icon: &'static Icon, label: &str) -> IconButton {
    IconButton::new(icon)
        .label(label)
        .help(label)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .side(Heights::BUTTON_SM)
}

/// Icon-only, ghost, transport-sized: square `Heights::TRANSPORT_BUTTON` hit area with the
/// extra-large glyph tier for the transport bar. Callers may override the variant (for example
/// `Contrast` for play/pause) and help text.
pub fn transport_icon_btn(icon: &'static Icon, label: &str) -> IconButton {
    IconButton::new(icon)
        .label(label)
        .help(label)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::ExtraLarge)
        .side(Heights::TRANSPORT_BUTTON)
}

/// True for the keyboard activation keys: Enter or Space (including the `Command(' ')` form a
/// scripted or native Cmd-Space sends).
pub fn is_activate_key(ev: &KeyEvent) -> bool {
    match &ev.key {
        Key::Enter => true,
        Key::Text(t) => t.as_str() == " ",
        Key::Command(c) => *c == ' ',
        _ => false,
    }
}

/// Attaches Enter/Space keyboard activation to a focusable custom control. The handler consumes
/// the key when it activates so the app-level shortcut handler never double-fires.
pub fn key_activate(el: El, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> El {
    el.on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
        if is_activate_key(ev) {
            f(s, tx);
            true
        } else {
            false
        }
    })
}

/// `"{n} {singular}"` with a trailing `s` unless `n == 1` (regular plurals only).
pub fn plural(n: usize, singular: &str) -> String {
    if n == 1 {
        format!("{n} {singular}")
    } else {
        format!("{n} {singular}s")
    }
}

/// A rounded coloured pill of a fixed height (kind tags, LIVE, counts).
pub fn pill_h(
    label: impl Into<String>,
    fill: Color,
    fg: Color,
    font: TextStyle,
    height: f32,
) -> El {
    let label: String = label.into();
    row()
        .h(height)
        .px(Space::SM)
        .center()
        .radius(Radius::SM)
        .fill(fill)
        .child(text(label).font(font).color(fg).nowrap())
}

/// A rounded coloured pill (kind tags, LIVE, counts).
pub fn pill(label: impl Into<String>, fill: Color, fg: Color, font: TextStyle) -> El {
    pill_h(label, fill, fg, font, Space::XL)
}

/// A small rounded keycap pill for shortcut labels (used by the Keyboard shortcuts screen).
pub fn keycap(label: &str, k: &Kit, p: &Pal) -> El {
    row()
        .h(Heights::BUTTON_SM)
        .px(Space::SM)
        .center()
        .radius(Radius::SM)
        .fill(p.card)
        .border(1.0, p.border_soft)
        .shrink()
        .child(
            text(label.to_string())
                .font(k.ty.mono)
                .color(p.text)
                .nowrap(),
        )
}

/// Cover art element: the decoded RGBA pixels clipped to a rounded square, or a neutral music
/// placeholder when no cover is available yet. Callers add keys.
pub fn cover_el(pixels: Option<&rune::Pixels>, size: f32, radius: f32, p: &Pal) -> El {
    match pixels {
        Some(px) => el().size(size, size).radius(radius).pixels(px),
        None => el()
            .size(size, size)
            .radius(radius)
            .fill(p.card_hover)
            .border(1.0, p.border_soft)
            .center()
            .child(icon(&MUSIC, size * 0.38).color(p.faint)),
    }
}

/// Small status dot.
pub fn dot(c: Color, d: f32) -> El {
    el().size(d, d).radius(d * 0.5).fill(c)
}

/// `mm:ss` (or `h:mm:ss` past an hour); `"--:--"` when unknown.
pub fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `LIVE` badge: accent pill on dark themes, accent-soft pill on light themes so it stays
/// readable on the Latte palette.
pub fn live_pill(k: &Kit, p: &Pal) -> El {
    if p.light {
        pill("LIVE", p.accent_soft, p.accent_text(), k.ty.small_medium)
    } else {
        pill("LIVE", p.accent, Color::WHITE, k.ty.small_medium)
    }
}

/// Returns a fresh `TextEdit` focused at the end (for inline renames).
pub fn focused_edit(value: impl Into<String>) -> TextEdit {
    let value = value.into();
    let mut e = TextEdit::new(value.clone());
    e.focus = value.len();
    e.anchor = value.len();
    e.focused = true;
    e
}

/// Shorten a label with an ellipsis when it exceeds `max` characters.
pub fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}

/// Helper for a pressable row with hover/press overlays (not a kit Button).
pub fn pressable_row(key: String, p: &Pal) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .hover(p.hover())
        .press(p.press())
        .cursor(Cursor::Pointer)
        .focusable(true)
        .radius(Radius::MD)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn key(k: Key) -> KeyEvent {
        KeyEvent {
            key: k,
            mods: Mods::NONE,
        }
    }

    #[test]
    fn plural_handles_singular_and_regular_plurals() {
        assert_eq!(plural(1, "track"), "1 track");
        assert_eq!(plural(0, "track"), "0 tracks");
        assert_eq!(plural(2, "file"), "2 files");
        assert_eq!(plural(1, "shortcut"), "1 shortcut");
    }

    #[test]
    fn activate_keys_are_enter_and_space() {
        assert!(is_activate_key(&key(Key::Enter)));
        assert!(is_activate_key(&key(Key::Text(" ".into()))));
        assert!(is_activate_key(&key(Key::Command(' '))));
        assert!(!is_activate_key(&key(Key::Text("a".into()))));
        assert!(!is_activate_key(&key(Key::Escape)));
    }
}
