//! Shared layout helpers for the Settings tabs (cards, section titles, fields, rows).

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

pub(super) fn section_title(k: &Kit, p: &Pal, title: &str, desc: &str) -> El {
    col()
        .w_full()
        .gap(Space::XXS)
        .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text))
        .child(
            text(desc.to_string())
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        )
}

pub(super) fn card(p: &Pal) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(Space::LG)
        .padding(Space::XL)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
}

pub(super) fn field_block(k: &Kit, p: &Pal, label: &str, hint: Option<&str>, input: El) -> El {
    let mut c = col()
        .gap(Space::XS)
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(p.muted),
        )
        .child(input);
    if let Some(h) = hint {
        c = c.child(text(h.to_string()).font(k.ty.small).color(p.faint).wrap());
    }
    c
}

pub(super) fn note_card(k: &Kit, p: &Pal, title: &str, body: &str) -> El {
    col()
        .w_full()
        .gap(Space::XS)
        .padding(Space::LG)
        .radius(Radius::LG)
        .fill(p.card)
        .border(1.0, p.border_soft)
        .child(
            text(title.to_string())
                .font(k.ty.small_medium)
                .color(p.text),
        )
        .child(
            text(body.to_string())
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        )
}

pub(super) fn info_card(k: &Kit, p: &Pal, body: &str) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .padding(Space::LG)
        .radius(Radius::LG)
        .fill(p.accent.alpha(0.12))
        .border(1.0, p.accent.alpha(0.45))
        .child(text(body.to_string()).font(k.ty.small).color(p.text).wrap())
        .key("info-card")
}

pub(super) fn divider(p: &Pal) -> El {
    el().w_full().h(Heights::DIVIDER).fill(p.border_soft)
}

/// A labelled setting row: title and description on the left, a control on the right.
pub(super) fn toggle_row(k: &Kit, p: &Pal, title: &str, desc: &str, control: El) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(Space::XXS)
                .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text))
                .child(
                    text(desc.to_string())
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap(),
                ),
        )
        .child(control)
}

pub(super) fn credit_group(
    k: &Kit,
    p: &Pal,
    title: &str,
    subtitle: &str,
    items: &[(&str, &str, &str)],
) -> El {
    let mut c = col().w_full().min_w(0.0).gap(Space::SM).child(
        col()
            .w_full()
            .gap(Space::XXS)
            .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text))
            .child(
                text(subtitle.to_string())
                    .font(k.ty.small)
                    .color(p.faint)
                    .wrap(),
            ),
    );
    for (name, license, purpose) in items {
        c = c.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(Space::XXS)
                        .child(
                            text((*name).to_string())
                                .font(k.ty.small_medium)
                                .color(p.text),
                        )
                        .child(
                            text((*purpose).to_string())
                                .font(k.ty.small)
                                .color(p.muted)
                                .wrap(),
                        ),
                )
                .child(
                    el().mt(Space::XXS)
                        .child(pill(*license, p.card, p.muted, k.ty.small)),
                ),
        );
    }
    c
}
