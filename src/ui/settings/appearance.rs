//! Settings → Appearance: themes, the in-app theme maker, panel views, item scale and
//! window behaviour.

use rune::{col, el, icon, row, text, Cursor, El, FileDialogOptions, Tx};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, SegmentedControl, Select, SelectAppearance,
    SelectOption, Switch, TextInput,
};

use super::super::theme::{self, Heights, Pal, Radius, Space, Widths, THEMES};
use super::super::theme_editor::{self, ThemeEditorState};
use super::super::widgets::{self, *};
use super::super::{apply_theme, toast_error, toast_info, toggle_select, AppState, Confirm};
use super::common::{card, divider, row_icon_button, section_title, setting_row};
use crate::api::{Command, ItemScale, ItemView};

fn choose_theme(s: &mut AppState, name: impl Into<String>) {
    let name: String = name.into();
    s.pending_theme = Some(name.trim().to_ascii_lowercase());
    apply_theme(s, &name);
    s.update_settings(move |st| st.theme = name);
}

fn import_theme_dialog(_s: &mut AppState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Import theme JSON".into(),
        confirm_label: Some("Import".into()),
        filters: vec![("Theme JSON".into(), vec!["json".into()])],
        ..Default::default()
    };
    tx.open_files(options, |s: &mut AppState, result, tx| match result {
        Ok(Some(files)) => {
            if let Some(path) = files.into_iter().next() {
                s.send(Command::ImportCustomTheme { path });
                toast_info(s, tx, "Importing theme\u{2026}");
            }
        }
        Ok(_) => {}
        Err(e) => {
            toast_error(s, tx, format!("Theme import dialog failed: {e}"));
        }
    });
}

/// Labelled top-level field of the theme editor: small label above the control.
fn editor_field(k: &Kit, p: &Pal, label: &str, control: El) -> El {
    col()
        .gap(Space::XXS)
        .min_w(0.0)
        .child(
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(p.muted),
        )
        .child(control)
}

/// Technical token shown under a friendly label only when the two differ
/// (`muted` → "Muted text" repeats, `panel_deep` → "Deep panel" adds the exact key).
const DISTINCT_TOKENS: [&str; 4] = ["panel_deep", "card_hover", "border_soft", "accent_soft"];

/// One colour row: live swatch, friendly label (+ technical token only when it adds
/// information; the tooltip always names both) and hex input.
fn token_row(i: usize, ed: &ThemeEditorState, k: &Kit, p: &Pal) -> El {
    let token = theme_editor::TOKEN_KEYS[i];
    let label = theme_editor::TOKEN_LABELS[i];
    let raw = ed.colors[i].text.as_str();
    let valid = theme_editor::is_valid_hex(raw);
    let swatch_fill = rune::color::hex(raw.trim()).unwrap_or(p.card_hover);
    let swatch = el()
        .key(format!("theme-editor-swatch-{token}"))
        .size(Space::XXL, Space::XXL)
        .shrink_by(0.0)
        .radius(Radius::MD)
        .fill(swatch_fill)
        .border(
            if valid { 1.0 } else { 2.0 },
            if valid { p.border_soft } else { p.red },
        );
    let input = TextInput::new(&ed.colors[i])
        .label(format!("{label} hex colour"))
        .placeholder("#RRGGBB")
        .text_style(k.ty.mono)
        .width(Some(Widths::FIELD_HEX))
        .invalid(!valid)
        .on_edit(move |s: &mut AppState| {
            &mut s
                .theme_editor
                .as_mut()
                .expect("theme editor is open")
                .colors[i]
        })
        .on_change(|s: &mut AppState, _tx: &mut Tx| {
            if let Some(ed) = s.theme_editor.as_mut() {
                ed.error = None;
            }
        })
        .build(k)
        .key(format!("theme-editor-{token}"));
    let mut label_col = col().grow(1.0).min_w(0.0).gap(Space::XXS).child(
        text(label)
            .font(k.ty.small_medium)
            .color(p.text)
            .truncate()
            .help(format!("{label} ({token})")),
    );
    if DISTINCT_TOKENS.contains(&token) {
        label_col = label_col.child(
            text(token)
                .key(format!("theme-editor-token-{token}"))
                .font(k.ty.small)
                .color(p.faint)
                .truncate(),
        );
    }
    row()
        .key(format!("theme-editor-row-{token}"))
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(swatch)
        .child(label_col)
        .child(input)
}

/// One colour group (heading + rows) inside a grid column.
fn token_group(s: &AppState, group_idx: usize, k: &Kit, p: &Pal) -> El {
    let Some(ed) = s.theme_editor.as_ref() else {
        return col();
    };
    let (title, indices) = theme_editor::TOKEN_GROUPS[group_idx];
    let mut rows = col().w_full().min_w(0.0).gap(Space::XS);
    for &i in indices {
        rows = rows.child(token_row(i, ed, k, p));
    }
    col()
        .key(format!("theme-editor-group-{group_idx}"))
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .child(text(title).font(k.ty.small_medium).color(p.muted))
        .child(rows)
}

/// Compact mock of the app using the draft palette (invalid tokens already fell back).
fn theme_preview(d: &Pal, k: &Kit) -> El {
    let nav_row = |label: &str, ink: rune::Color, fill: rune::Color| {
        row()
            .w_full()
            .min_w(0.0)
            .h(Space::XL)
            .px(Space::XS)
            .gap(Space::XS)
            .center_y()
            .radius(Radius::SM)
            .fill(fill)
            .child(dot(ink, Space::XS))
            .child(
                text(label.to_string())
                    .font(k.ty.small)
                    .color(ink)
                    .truncate(),
            )
    };
    let sidebar = col()
        .key("theme-editor-preview-sidebar")
        .w(Widths::THEME_PREVIEW_SIDE)
        .shrink_by(0.0)
        .gap(Space::XXS)
        .padding(Space::SM)
        .radius(Radius::MD)
        .fill(d.panel)
        .border(1.0, d.border_soft)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::XS)
                .center_y()
                .child(dot(d.accent, Space::SM))
                .child(
                    text("Preview")
                        .font(k.ty.small_medium)
                        .color(d.text)
                        .truncate(),
                ),
        )
        .child(nav_row("Library", d.text, d.selected_fill()))
        .child(nav_row("Playlist", d.muted, rune::Color::TRANSPARENT))
        .child(nav_row("Scenes", d.faint, d.panel_deep));

    let card_block = col()
        .w_full()
        .min_w(0.0)
        .gap(Space::XXS)
        .padding(Space::SM)
        .radius(Radius::MD)
        .fill(d.card)
        .border(1.0, d.border_soft)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .child(
                    text("Neon Skyline")
                        .font(k.ty.small_medium)
                        .color(d.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(live_pill(k, d)),
        )
        .child(
            text("Muted sample text")
                .font(k.ty.small)
                .color(d.muted)
                .truncate(),
        )
        .child(
            text("Faint hint and metadata")
                .font(k.ty.small)
                .color(d.faint)
                .truncate(),
        );

    let field_and_button = row()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .h(Heights::SETTINGS_BUTTON_SM)
                .px(Space::SM)
                .center_y()
                .radius(Radius::MD)
                .fill(d.field)
                .border(1.0, d.border_soft)
                .child(
                    text("Search fields")
                        .font(k.ty.small)
                        .color(d.muted)
                        .truncate(),
                ),
        )
        .child(
            row()
                .shrink_by(0.0)
                .h(Heights::SETTINGS_BUTTON_SM)
                .px(Space::MD)
                .center_y()
                .radius(Radius::MD)
                .fill(d.accent)
                .child(text("Play").font(k.ty.small_medium).color(d.bg)),
        );

    let semantic_row = row()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(dot(d.accent, Space::SM))
        .child(dot(d.purple, Space::SM))
        .child(dot(d.amber, Space::SM))
        .child(dot(d.red, Space::SM))
        .child(
            text("Cards, borders and status accents")
                .font(k.ty.small)
                .color(d.faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );

    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::XS)
        .child(card_block)
        .child(field_and_button)
        .child(semantic_row);

    row()
        .key("theme-editor-preview")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .padding(Space::MD)
        .radius(Radius::LG)
        .fill(d.bg)
        .border(1.0, d.border)
        .child(sidebar)
        .child(main)
}

/// The inline Theme maker / Edit theme card shown in place of the theme overview while open.
fn theme_editor_card(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let Some(ed) = s.theme_editor.as_ref() else {
        return col();
    };
    let snap = s.snap();
    let editing = ed.editing_id.is_some();

    let title = if editing { "Edit theme" } else { "Theme maker" };
    let subtitle = if editing {
        "Adjust the colours and save; the theme file is updated only when you press Save theme."
    } else {
        "Build a custom theme from any palette. Nothing is saved until you press Save theme."
    };
    let saving = ed.saving();
    let reset_btn = Button::new("Reset colours")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Large)
        .icon(&widgets::REFRESH)
        .disabled(saving)
        .help(if saving {
            "Saving the theme\u{2026}"
        } else {
            "Restore the colours of the last chosen Start from theme"
        })
        .on_press(|s: &mut AppState| theme_editor::reset_theme_editor(s))
        .build(k)
        .key("theme-editor-reset");
    let cancel_btn = Button::new("Cancel")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Large)
        .disabled(saving)
        .help(if saving {
            "Saving the theme\u{2026}"
        } else {
            "Close the editor without saving (Esc also cancels)"
        })
        .on_press(|s: &mut AppState| {
            s.theme_editor = None;
            s.open_select = None;
        })
        .build(k)
        .key("theme-editor-cancel");
    let save_btn = Button::new("Save theme")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Large)
        .icon(&widgets::CHECK)
        .disabled(saving)
        .help(if saving {
            "Saving the theme\u{2026}"
        } else {
            "Validate and save this theme; nothing is written before you press this"
        })
        .on_press(|s: &mut AppState, tx: &mut Tx| theme_editor::save_theme_editor(s, tx))
        .build(k)
        .key("theme-editor-save");
    // Primary actions live in the header so Save theme and Cancel are visible without
    // scrolling (especially at 960x600); the colour editor scrolls below them.
    let header = col()
        .key("theme-editor-header")
        .w_full()
        .min_w(0.0)
        .gap(Space::XXS)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .child(icon(&widgets::HEADPHONES, 16.0).color(p.accent_text()))
                .child(
                    text(title)
                        .key("theme-editor-title")
                        .font(k.ty.ui_medium)
                        .color(p.text)
                        .nowrap(),
                )
                .child(pill(
                    if editing { "Custom theme" } else { "New theme" },
                    p.accent_soft,
                    p.accent_text(),
                    k.ty.small,
                ))
                .child(el().grow(1.0))
                .child(cancel_btn)
                .child(save_btn),
        )
        .child(text(subtitle).font(k.ty.small).color(p.muted).wrap());

    let name_invalid = ed.name.text.trim().is_empty() && ed.error.is_some();
    let name_input = TextInput::new(&ed.name)
        .label("Theme name")
        .placeholder("My theme")
        .width(None)
        .invalid(name_invalid)
        .on_edit(|s: &mut AppState| {
            &mut s.theme_editor.as_mut().expect("theme editor is open").name
        })
        .on_change(|s: &mut AppState, _tx: &mut Tx| {
            if let Some(ed) = s.theme_editor.as_mut() {
                ed.error = None;
            }
        })
        .build(k)
        .key("theme-editor-name");
    let name_field = editor_field(k, p, "Theme name", name_input)
        .grow(1.0)
        .min_w(0.0);

    let mut base_opts: Vec<SelectOption> = THEMES
        .iter()
        .map(|(id, label)| SelectOption::new(*id, *label))
        .collect();
    for t in &snap.custom_themes {
        base_opts.push(SelectOption::new(
            t.id.clone(),
            t.palette.display_name(&t.id),
        ));
    }
    let base_select = Select::options("theme-editor-base", base_opts)
        .appearance(SelectAppearance::Field)
        .label("Start from")
        .current(Some(ed.base.as_str()))
        .width(Widths::SELECT_THEME_BASE)
        .open(s.is_select_open("theme-editor-base"))
        .on_toggle(|s: &mut AppState| toggle_select(s, "theme-editor-base"))
        .on_close(|s: &mut AppState| {
            if s.open_select.as_deref() == Some("theme-editor-base") {
                s.open_select = None;
            }
        })
        .on_choose(|s: &mut AppState, v, _| {
            s.open_select = None;
            let _ = theme_editor::apply_base_to_editor(s, v);
        })
        .build(k, layer);
    let base_field = editor_field(
        k,
        p,
        "Start from",
        el().key("theme-editor-base")
            .w(Widths::SELECT_THEME_BASE)
            .shrink_by(0.0)
            .child(base_select),
    )
    .shrink_by(0.0);

    let light_idx = if ed.light { 1 } else { 0 };
    let light_seg = SegmentedControl::new(&["Dark", "Light"], Some(light_idx))
        .label("Dark or light theme")
        .fit()
        .on_pick(|s: &mut AppState, i, _| {
            if let Some(ed) = s.theme_editor.as_mut() {
                ed.light = i == 1;
                ed.error = None;
            }
        })
        .build(k)
        .key("theme-editor-light");
    let light_field = editor_field(k, p, "Dark / Light", light_seg).shrink_by(0.0);

    let fields = row()
        .key("theme-editor-fields")
        .w_full()
        .min_w(0.0)
        .gap(Space::LG)
        .items_end()
        .child(name_field)
        .child(base_field)
        .child(light_field);

    let draft = theme_editor::draft_palette(ed, p);
    let preview = theme_preview(&draft, k);

    let contrast = theme_editor::contrast_check(ed);
    let (contrast_ok, contrast_msg) = match theme_editor::contrast_message(&contrast) {
        Some((ok, msg)) => (Some(ok), msg),
        None => (
            None,
            "Text contrast: fix the invalid colours above to see contrast hints.".to_string(),
        ),
    };
    let (contrast_icon, contrast_color) = match contrast_ok {
        Some(true) => (&widgets::CHECK, p.muted),
        Some(false) => (&widgets::WARNING, p.amber_text()),
        None => (&widgets::WARNING, p.faint),
    };
    let contrast_el = row()
        .key("theme-editor-contrast-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::XS)
        .center_y()
        .child(icon(contrast_icon, 13.0).color(contrast_color))
        .child(
            text(contrast_msg)
                .key("theme-editor-contrast")
                .font(k.ty.small)
                .color(contrast_color)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );

    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::SM)
        .child(token_group(s, 0, k, p))
        .child(token_group(s, 1, k, p));
    let right = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::SM)
        .child(token_group(s, 2, k, p))
        .child(token_group(s, 3, k, p));
    let grid = row()
        .key("theme-editor-colors")
        .w_full()
        .min_w(0.0)
        .gap(Space::XL)
        .items_start()
        .child(left)
        .child(right);

    // Quiet secondary action below the colour grid; Save theme and Cancel stay in the
    // header so the primary actions are visible in the first viewport.
    let footer = row()
        .key("theme-editor-footer")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(reset_btn)
        .child(el().grow(1.0));

    let mut editor_el = card(p).key("theme-editor").child(header);
    if let Some(err) = &ed.error {
        // Inline error right under the header so a rejected or failed save is visible
        // without scrolling while the draft stays open.
        editor_el = editor_el.child(
            row()
                .key("theme-editor-error")
                .role("alert")
                .label(err.clone())
                .w_full()
                .min_w(0.0)
                .gap(Space::SM)
                .items_start()
                .padding(Space::SM)
                .radius(Radius::MD)
                .fill(p.red.alpha(0.12))
                .border(1.0, p.red.alpha(0.55))
                .child(
                    icon(&widgets::ERROR, 14.0)
                        .color(p.red_text())
                        .shrink_by(0.0),
                )
                .child(
                    text(err.clone())
                        .font(k.ty.small)
                        .color(p.text)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    editor_el
        .child(fields)
        .child(preview)
        .child(contrast_el)
        .child(grid)
        .child(footer)
}

pub(super) fn tab_appearance(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let st = s.settings();
    let editor_open = s.theme_editor.is_some();

    // Built-in palettes: eleven compact swatch cards in a balanced 4-column grid
    // (4 + 4 + 3 rows, no orphan 11th card at 960/1280).
    let mut swatches = row()
        .key("theme-swatches")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .flex_wrap();
    for (id, label) in THEMES {
        let tp = theme::palette(id);
        let active = s.theme_name.eq_ignore_ascii_case(id);
        let preview = row()
            .w_full()
            .h(Space::XXL)
            .px(Space::SM)
            .gap(Space::XS)
            .center_y()
            .radius(Radius::MD)
            .fill(tp.bg)
            .border(1.0, tp.border_soft)
            .child(
                el().w(Space::LG)
                    .h(Space::MD)
                    .radius(Radius::SM)
                    .fill(tp.panel)
                    .border(1.0, tp.border_soft),
            )
            .child(
                el().w(Space::LG)
                    .h(Space::MD)
                    .radius(Radius::SM)
                    .fill(tp.card),
            )
            .child(el().grow(1.0))
            .child(dot(tp.accent, Space::SM))
            .child(dot(tp.purple, Space::SM))
            .child(dot(tp.amber, Space::SM))
            .child(dot(tp.red, Space::SM));

        // Every theme card has the same title-row height.
        let title_row = row()
            .w_full()
            .h(Heights::BUTTON_SM)
            .min_w(0.0)
            .gap(Space::XS)
            .center_y()
            .child(
                text(label.to_string())
                    .font(k.ty.ui_medium)
                    .color(if active { p.text } else { p.muted })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(if active {
                icon(&widgets::CHECK, 13.0).color(p.accent)
            } else {
                el()
            });

        let choose_id = id.to_string();
        let key_id = id.to_string();
        let card_el = col()
            .key(format!("theme-card-{id}"))
            .role("button")
            .label(format!("Theme {label}"))
            .help(format!("Apply the {label} theme"))
            .a11y_selected(active)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w(Widths::THEME_CARD)
            .shrink_by(0.0)
            .gap(Space::SM)
            .padding(Space::SM)
            .radius(Radius::XL)
            .fill(if active { tp.bg } else { p.card })
            .border(
                if active { 2.0 } else { 1.0 },
                if active { p.accent } else { p.border_soft },
            )
            .hover(p.hover())
            .press(p.press())
            .on_press(move |s: &mut AppState| choose_theme(s, choose_id.clone()))
            .child(preview)
            .child(title_row);
        // Enter/Space activates the focused theme card like a pointer click.
        swatches = swatches.child(widgets::key_activate(
            card_el,
            move |s: &mut AppState, _tx: &mut Tx| choose_theme(s, key_id.clone()),
        ));
    }

    // Custom themes are compact rows below the built-ins (never duplicated as cards): active
    // state, Use when not current, Edit to open the Theme maker prefilled, and a sibling
    // delete control outside any card button; deletion goes through a confirmation dialog.
    let mut custom_rows = col().key("theme-custom-rows").w_full().gap(Space::XS);
    for t in &snap.custom_themes {
        let Some(tp) = theme::custom_palette(t) else {
            continue;
        };
        let label = t.palette.display_name(&t.id);
        let active = s.theme_name.eq_ignore_ascii_case(&t.id);
        let choose_id = t.id.clone();
        let edit_id = t.id.clone();
        let del_id = t.id.clone();
        let del_name = label.clone();
        let mut row_el = row()
            .key(format!("theme-custom-row-{}", t.id))
            .w_full()
            .min_w(0.0)
            .h(Heights::SETTINGS_BUTTON_LG)
            .px(Space::MD)
            .gap(Space::MD)
            .center_y()
            .radius(Radius::MD)
            .fill(if active { p.selected_fill() } else { p.card })
            .border(
                if active { 1.5 } else { 1.0 },
                if active { p.accent } else { p.border_soft },
            )
            .child(
                row()
                    .h(Space::XL)
                    .px(Space::XXS)
                    .gap(Space::XXS)
                    .center_y()
                    .radius(Radius::SM)
                    .fill(tp.bg)
                    .border(1.0, tp.border_soft)
                    .child(dot(tp.accent, 7.0))
                    .child(dot(tp.purple, 7.0)),
            )
            .child(
                text(label.clone())
                    .font(k.ty.ui_medium)
                    .color(if active { p.text } else { p.muted })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            );
        if active {
            row_el = row_el.child(pill("Active", p.accent_soft, p.accent_text(), k.ty.small));
        } else {
            row_el = row_el.child(
                Button::new("Use")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .help(format!("Apply the {label} theme"))
                    .on_press(move |s: &mut AppState| choose_theme(s, choose_id.clone()))
                    .build(k)
                    .key(format!("theme-use-{}", t.id)),
            );
        }
        row_el = row_el
            .child(
                Button::new("Edit")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .help(format!("Edit the {label} theme in the Theme maker"))
                    .on_press(move |s: &mut AppState| {
                        let _ = theme_editor::open_edit_theme(s, &edit_id);
                    })
                    .build(k)
                    .key(format!("theme-edit-{}", t.id)),
            )
            .child(
                row_icon_button(&widgets::TRASH, &format!("Delete custom theme {label}"))
                    .on_press(move |s: &mut AppState| {
                        s.confirm = Some(Confirm::DeleteTheme {
                            id: del_id.clone(),
                            name: del_name.clone(),
                        });
                    })
                    .build(k)
                    .key(format!("theme-delete-{}", t.id)),
            );
        custom_rows = custom_rows.child(row_el);
    }
    let custom_themes = col()
        .key("theme-custom-themes")
        .w_full()
        .gap(Space::SM)
        .child(text("Custom themes").font(k.ty.small_medium).color(p.muted))
        .child(custom_rows);

    let theme_controls = row()
        .key("theme-actions")
        .w_full()
        .gap(Space::MD)
        .center_y()
        .flex_wrap()
        .child(
            Button::new("Create theme")
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Regular)
                .icon(&widgets::PLUS)
                .help("Open the Theme maker (nothing is saved until you press Save theme)")
                .on_press(|s: &mut AppState| theme_editor::open_new_theme(s))
                .build(k)
                .key("theme-create"),
        )
        .child(
            Button::new("Import theme\u{2026}")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .icon(&widgets::IMPORT)
                .help("Import a theme JSON file into config/themes")
                .on_press(import_theme_dialog)
                .build(k)
                .key("theme-import"),
        )
        .child(
            Button::new("Create JSON template")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .icon(&widgets::PLUS)
                .help("Create an editable theme JSON template in config/themes")
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.send(Command::CreateCustomThemeTemplate);
                    toast_info(s, tx, "Creating a JSON theme template\u{2026}");
                })
                .build(k)
                .key("theme-template"),
        )
        .child(
            Button::new("Reload")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .icon(&widgets::REFRESH)
                .help("Reload custom themes from config/themes")
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.send(Command::ReloadCustomThemes);
                    toast_info(s, tx, "Reloading custom themes\u{2026}");
                })
                .build(k)
                .key("theme-reload"),
        );

    let lib_idx = if st.library_view == ItemView::Box {
        1
    } else {
        0
    };
    let lib_seg = SegmentedControl::new(&["List", "Box"], Some(lib_idx))
        .label("Library view")
        .fit()
        .on_pick(|s: &mut AppState, i, _| {
            let v = if i == 1 {
                ItemView::Box
            } else {
                ItemView::List
            };
            s.update_settings(move |st| st.library_view = v);
        })
        .build(k)
        .key("settings-library-view");

    let pl_idx = if st.playlist_view == ItemView::Box {
        1
    } else {
        0
    };
    let pl_seg = SegmentedControl::new(&["List", "Box"], Some(pl_idx))
        .label("Scene Playlist view")
        .fit()
        .on_pick(|s: &mut AppState, i, _| {
            let v = if i == 1 {
                ItemView::Box
            } else {
                ItemView::List
            };
            s.update_settings(move |st| st.playlist_view = v);
        })
        .build(k)
        .key("settings-playlist-view");

    let scale_labels = ItemScale::ALL.map(|v| v.label());
    let scale_idx = ItemScale::ALL
        .iter()
        .position(|v| *v == st.item_scale)
        .unwrap_or(1);
    let scale_seg = SegmentedControl::new(&scale_labels, Some(scale_idx))
        .label("Item scale")
        .fit()
        .on_pick(|s: &mut AppState, i, _| {
            let scale = ItemScale::ALL.get(i).copied().unwrap_or(ItemScale::Mid);
            s.update_settings(move |st| st.item_scale = scale);
        })
        .build(k)
        .key("settings-item-scale");

    let minimize_to_tray = st.minimize_to_tray;
    let start_minimized = st.start_minimized;

    let tray_switch = Switch::new(minimize_to_tray)
        .label("Minimize to tray when closing")
        .hide_label()
        .on_toggle(move |s: &mut AppState| {
            let next = !minimize_to_tray;
            s.update_settings(move |st| st.minimize_to_tray = next);
        })
        .build(k)
        .key("set-minimize-to-tray");
    let start_switch = Switch::new(start_minimized)
        .label("Start minimized")
        .hide_label()
        .on_toggle(move |s: &mut AppState| {
            let next = !start_minimized;
            s.update_settings(move |st| st.start_minimized = next);
        })
        .build(k)
        .key("set-start-minimized");

    let mut theme_card = card(p)
        .key("appearance-theme-card")
        .child(section_title(k, p, "Theme", None))
        .child(swatches);
    if !snap.custom_themes.is_empty() {
        theme_card = theme_card.child(custom_themes);
    }
    theme_card = theme_card.child(theme_controls);

    let views_card = card(p)
        .key("appearance-views-card")
        .child(section_title(k, p, "Panels", None))
        .child(setting_row(k, p, "Library view", None, lib_seg))
        .child(divider(p))
        .child(setting_row(k, p, "Scene Playlist view", None, pl_seg))
        .child(divider(p))
        .child(setting_row(k, p, "Item scale", None, scale_seg));

    let window_card = card(p)
        .key("appearance-window-card")
        .child(section_title(k, p, "Window", None))
        .child(setting_row(
            k,
            p,
            "Minimize to tray when closing",
            Some("Closing hides the window; File \u{2192} Exit quits."),
            tray_switch,
        ))
        .child(divider(p))
        .child(setting_row(k, p, "Start minimized", None, start_switch));

    let mut page = col().key("settings-appearance").w_full().gap(Space::LG);
    if editor_open {
        page = page.child(theme_editor_card(s, k, p, layer));
    } else {
        page = page.child(theme_card);
    }
    page.child(views_card).child(window_card)
}
