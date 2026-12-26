//! Shared layout helpers for the Settings tabs (compact cards, section titles, rows, fields).
//!
//! Settings is a preferences list, not a manual: every control is a row with a clear label
//! and a short one-line hint only when it is needed. Long explanations live in Help (`F1`).

use rune::{col, el, row, text, El, TextStyle};
use rune_kit::Kit;

use super::super::theme::{Heights, Pal, Radius, Space};
use super::super::widgets::*;

pub(super) fn heading_style(k: &Kit) -> TextStyle {
    TextStyle {
        size: 22.0,
        weight: 600.0,
        line_height: 28.0,
        ..k.ty.ui_medium
    }
}

/// Short section heading inside a card, with an optional one-line subtitle.
pub(super) fn section_title(k: &Kit, p: &Pal, title: &str, sub: Option<&str>) -> El {
    let mut c = col()
        .w_full()
        .min_w(0.0)
        .gap(Space::XXS)
        .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text));
    if let Some(s) = sub {
        c = c.child(text(s.to_string()).font(k.ty.small).color(p.faint).wrap());
    }
    c
}

/// Compact settings card: a titled group of rows, dividers separate related rows.
pub(super) fn card(p: &Pal) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .padding(Space::LG)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
}

/// Labelled input field: short label row (with optional inline hint) above the input.
pub(super) fn field_block(k: &Kit, p: &Pal, label: &str, hint: Option<&str>, input: El) -> El {
    let mut head = row().w_full().min_w(0.0).gap(Space::SM).center_y().child(
        text(label.to_string())
            .font(k.ty.small_medium)
            .color(p.muted),
    );
    if let Some(h) = hint {
        head = head.child(
            text(h.to_string())
                .font(k.ty.small)
                .color(p.faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    }
    col()
        .gap(Space::XXS)
        .grow(1.0)
        .min_w(0.0)
        .child(head)
        .child(input)
}

/// Result callout for a setup/removal message: accent when the action succeeded (`ok`), red
/// when it failed.
pub(super) fn message_card(k: &Kit, p: &Pal, body: &str, ok: bool) -> El {
    let (fill, border, ink) = if ok {
        (p.accent.alpha(0.12), p.accent.alpha(0.45), p.text)
    } else {
        (p.red.alpha(0.12), p.red.alpha(0.55), p.red_text())
    };
    col()
        .w_full()
        .min_w(0.0)
        .padding(Space::MD)
        .radius(Radius::MD)
        .fill(fill)
        .border(1.0, border)
        .child(text(body.to_string()).font(k.ty.small).color(ink).wrap())
}

pub(super) fn divider(p: &Pal) -> El {
    el().w_full().h(Heights::DIVIDER).fill(p.border_soft)
}

/// Label column of a setting row: title plus an optional one-line hint.
pub(super) fn row_label(k: &Kit, p: &Pal, title: &str, hint: Option<&str>) -> El {
    let mut c = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::XXS)
        .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text));
    if let Some(h) = hint {
        c = c.child(text(h.to_string()).font(k.ty.small).color(p.muted).wrap());
    }
    c
}

/// A labelled setting row: title (and optional hint) on the left, a control on the right.
pub(super) fn setting_row(k: &Kit, p: &Pal, title: &str, hint: Option<&str>, control: El) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(row_label(k, p, title, hint))
        .child(control)
}

/// One credits group: short group title and a compact row per component (name + license pill).
pub(super) fn credit_group(k: &Kit, p: &Pal, title: &str, items: &[(&str, &str)]) -> El {
    let mut c = col().w_full().min_w(0.0).gap(Space::XS).child(
        text(title.to_string())
            .font(k.ty.small_medium)
            .color(p.muted),
    );
    for (name, license) in items {
        c = c.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(
                    text((*name).to_string())
                        .font(k.ty.small)
                        .color(p.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(pill(*license, p.card, p.muted, k.ty.small)),
        );
    }
    c
}
