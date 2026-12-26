//! Shared layout helpers for the Settings tabs (compact cards, section titles, rows, fields).
//!
//! Settings is a preferences list, not a manual: every control is a row with a clear label
//! and a short one-line hint only when it is needed. Long explanations live in Help (`F1`).

use rune::{col, el, icon, row, text, El, Icon, TextStyle, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit};

use super::super::theme::{Heights, Pal, Radius, Space};
use super::super::widgets::*;
use super::super::AppState;

pub(super) fn heading_style(k: &Kit) -> TextStyle {
    TextStyle {
        size: 22.0,
        weight: 600.0,
        line_height: 28.0,
        ..k.ty.ui_medium
    }
}

/// Headline style of the guided wizard's current step: a little smaller than the tab
/// heading so the step number badge and the wizard card stay the visual focus.
pub(super) fn step_title_style(k: &Kit) -> TextStyle {
    TextStyle {
        size: 20.0,
        weight: 600.0,
        line_height: 26.0,
        ..k.ty.ui_medium
    }
}

/// Larger, bolder label style for the wizard's primary call-to-action buttons.
fn cta_label_font(base: TextStyle) -> TextStyle {
    TextStyle {
        size: 15.0,
        weight: 600.0,
        line_height: 20.0,
        ..base
    }
}

/// Slightly larger, semibold label style for the wizard's Back / Continue navigation buttons.
fn nav_label_font(base: TextStyle) -> TextStyle {
    TextStyle {
        size: 13.5,
        weight: 600.0,
        line_height: 18.0,
        ..base
    }
}

/// Wizard primary call-to-action: `Heights::WIZARD_CTA` (44 pt) tall with a high-contrast
/// fill when `primary` (outline otherwise), 15 pt semibold label, 18 pt icon and a clear
/// disabled state with tooltip.
pub(super) fn cta_button(
    label: impl Into<String>,
    glyph: &'static Icon,
    primary: bool,
    enabled: bool,
    help: impl Into<String>,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> Button {
    let label: String = label.into();
    let shown = label.clone();
    Button::new(label)
        .variant(if primary {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::ExtraLarge)
        .icon(glyph)
        .disabled(!enabled)
        .help(help)
        .label_with(move |font, ink| {
            text(shown.clone())
                .font(cta_label_font(font))
                .color(ink)
                .nowrap()
        })
        .on_press(on_press)
}

/// Square row-action icon button sized to the Settings button scale
/// (`Heights::SETTINGS_ICON_BUTTON`, 38 pt) instead of the app's compact 26 pt glyph buttons.
pub(super) fn row_icon_button(glyph: &'static Icon, label: &str) -> IconButton {
    IconButton::new(glyph)
        .label(label)
        .help(label)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
}

/// Wizard navigation button (Back / Continue): `Heights::SETTINGS_BUTTON_LG` (40 pt) tall,
/// high-contrast fill when it is the step's way forward, outline for Back.
pub(super) fn nav_button(
    label: impl Into<String>,
    glyph: &'static Icon,
    primary: bool,
    enabled: bool,
    help: impl Into<String>,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> Button {
    let label: String = label.into();
    let shown = label.clone();
    Button::new(label)
        .variant(if primary {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Large)
        .icon(glyph)
        .disabled(!enabled)
        .help(help)
        .label_with(move |font, ink| {
            text(shown.clone())
                .font(nav_label_font(font))
                .color(ink)
                .nowrap()
        })
        .on_press(on_press)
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

/// Result callout for a setup/removal message: accent with a check glyph when the action
/// succeeded (`ok`), red with an error glyph when it failed.
pub(super) fn message_card(k: &Kit, p: &Pal, body: &str, ok: bool) -> El {
    let (fill, border, ink, glyph, glyph_color) = if ok {
        (
            p.accent.alpha(0.12),
            p.accent.alpha(0.45),
            p.text,
            &CHECK,
            p.accent,
        )
    } else {
        (
            p.red.alpha(0.12),
            p.red.alpha(0.55),
            p.red_text(),
            &ERROR,
            p.red,
        )
    };
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .padding(Space::LG)
        .radius(Radius::LG)
        .fill(fill)
        .border(1.0, border)
        .child(
            el().mt(Space::XXS)
                .child(icon(glyph, 16.0).color(glyph_color)),
        )
        .child(
            text(body.to_string())
                .font(k.ty.ui)
                .color(ink)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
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
