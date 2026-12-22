//! Shared track item primitives for the Library and Scene Playlist panels: format/missing
//! kind tags, centered cover blocks, consistent selection/playing surfaces and card metadata
//! rows. Dimensions come from `theme::ItemMetrics` so both panels scale identically.

use rune::{el, row, text, Color, El, Pixels, TextStyle};
use rune_kit::Kit;

use super::theme::{ItemMetrics, Pal};
use super::widgets::{cover_el, pill_h};

/// Borrowed style context shared by item rows/cards: kit typography, palette and scaled metrics.
#[derive(Clone, Copy)]
pub struct ItemCtx<'a> {
    pub k: &'a Kit,
    pub p: &'a Pal,
    pub m: &'a ItemMetrics,
}

/// Format pill for a track: `?` (missing, red), `YT` (YouTube, red) or `FILE` (local, purple).
pub fn kind_tag(
    is_youtube: bool,
    missing: bool,
    _k: &Kit,
    p: &Pal,
    style: TextStyle,
    pill_height: f32,
) -> El {
    if missing {
        pill_h("?", p.red.alpha(0.16), p.red_text(), style, pill_height)
    } else if is_youtube {
        pill_h("YT", p.red.alpha(0.16), p.red_text(), style, pill_height)
    } else {
        pill_h(
            "FILE",
            p.purple.alpha(0.16),
            p.purple_text(),
            style,
            pill_height,
        )
    }
}

/// Full-width, horizontally centered cover art wrapper so grid cards always center the art.
/// Callers add keys (e.g. `lib-card-cover-*` / `pl-card-cover-*`) on the returned row.
pub fn cover_block(pixels: Option<&Pixels>, size: f32, radius: f32, k: &Kit, p: &Pal) -> El {
    row()
        .w_full()
        .justify_center()
        .child(cover_el(pixels, size, radius, k, p))
}

/// Surface styling shared by Library and Playlist rows/cards: `(fill, border_width, border)`.
/// Selection wins and gets the readable accent border; a playing (but unselected) item gets the
/// accent wash with a softer accent border; otherwise cards use `p.card` and rows stay clear.
pub fn track_surface(selected: bool, playing: bool, card: bool, p: &Pal) -> (Color, f32, Color) {
    if selected {
        (
            p.selected_fill(),
            if card { 1.5 } else { 1.0 },
            p.accent_text(),
        )
    } else if playing {
        (p.selected_fill(), 1.0, p.accent.alpha(0.55))
    } else {
        (
            if card { p.card } else { Color::TRANSPARENT },
            1.0,
            Color::TRANSPARENT,
        )
    }
}

/// One-line card metadata row: format tag on the left, duration on the right (no indicators).
pub fn meta_row(key: String, tag: El, duration: &str, style: TextStyle, p: &Pal, gap: f32) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(gap)
        .center_y()
        .child(tag)
        .child(el().grow(1.0))
        .child(
            text(duration.to_string())
                .key("duration")
                .font(style)
                .color(p.muted)
                .nowrap(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;

    #[test]
    fn track_surface_prefers_selection_then_playing() {
        let p = theme::palette("graphite");

        let (fill, width, border) = track_surface(true, true, false, &p);
        assert_eq!(fill, p.selected_fill());
        assert_eq!(width, 1.0);
        assert_eq!(border, p.accent_text());

        let (fill, width, _) = track_surface(true, false, true, &p);
        assert_eq!(fill, p.selected_fill());
        assert_eq!(width, 1.5);

        let (fill, width, border) = track_surface(false, true, false, &p);
        assert_eq!(fill, p.selected_fill());
        assert_eq!(width, 1.0);
        assert_eq!(border, p.accent.alpha(0.55));

        let (fill, _, border) = track_surface(false, false, true, &p);
        assert_eq!(fill, p.card);
        assert_eq!(border, Color::TRANSPARENT);

        let (fill, _, border) = track_surface(false, false, false, &p);
        assert_eq!(fill, Color::TRANSPARENT);
        assert_eq!(border, Color::TRANSPARENT);
    }
}
