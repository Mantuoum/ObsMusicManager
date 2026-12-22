//! Settings → Appearance: themes, panel views, item scale and window behaviour.

use rune::{col, el, icon, row, text, Cursor, El, FileDialogOptions, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl, Switch};

use super::super::theme::{self, Heights, Pal, Radius, Space, Widths, THEMES};
use super::super::widgets::{self, *};
use super::super::{apply_theme, toast_error, toast_info, AppState, Confirm};
use super::common::{card, divider, heading_style, section_title, toggle_row};
use crate::api::{Command, ItemScale, ItemView};

fn choose_theme(s: &mut AppState, name: impl Into<String>) {
    let name: String = name.into();
    s.pending_theme = Some(name.clone());
    apply_theme(s, &name);
    let mut st = s.snap().settings.clone();
    st.theme = name;
    st.normalize();
    s.send(Command::UpdateSettings(Box::new(st)));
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

pub(super) fn tab_appearance(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let st = &snap.settings;
    let mut entries: Vec<_> = THEMES
        .iter()
        .map(|(id, label)| ((*id).to_string(), (*label).to_string(), theme::palette(id)))
        .collect();
    for t in &snap.custom_themes {
        if let Some(pal) = theme::custom_palette(t) {
            entries.push((t.id.clone(), t.palette.display_name(&t.id), pal));
        }
    }

    let mut swatches = row()
        .key("theme-swatches")
        .w_full()
        .gap(Space::LG)
        .flex_wrap()
        .items_start();
    for (id, label, tp) in entries {
        let active = s.theme_name.eq_ignore_ascii_case(&id);
        let preview = row()
            .w_full()
            .h(Heights::ROW)
            .px(Space::SM)
            .gap(Space::XS)
            .center_y()
            .radius(Radius::MD)
            .fill(tp.bg)
            .border(1.0, tp.border_soft)
            .child(
                el().w(Widths::INDEX)
                    .h(Space::XL)
                    .radius(Radius::SM)
                    .fill(tp.panel)
                    .border(1.0, tp.border_soft),
            )
            .child(
                el().w(Widths::INDEX)
                    .h(Space::XL)
                    .radius(Radius::SM)
                    .fill(tp.card),
            )
            .child(el().grow(1.0))
            .child(dot(tp.accent, 9.0))
            .child(dot(tp.purple, 9.0))
            .child(dot(tp.amber, 9.0))
            .child(dot(tp.red, 9.0));

        // Every theme card has the same title-row height (built-in and custom alike).
        let title_row = row()
            .w_full()
            .h(Heights::BUTTON_SM)
            .min_w(0.0)
            .gap(Space::XS)
            .center_y()
            .child(
                text(label.clone())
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

        let choose_id = id.clone();
        let key_id = id.clone();
        let card_el = col()
            .key(format!("theme-card-{id}"))
            .role("button")
            .label(format!("Theme {label}"))
            .help(format!("Apply the {label} theme"))
            .a11y_selected(active)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w(Widths::THEME_CARD)
            .gap(Space::SM)
            .padding(Space::MD)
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

    // Custom themes are listed below the cards with a sibling delete control (never nested
    // inside a card button) so selecting a theme and deleting one are separate, unambiguous
    // actions; deletion goes through a confirmation dialog.
    let mut custom_rows = col().key("theme-custom-rows").w_full().gap(Space::XS);
    for t in &snap.custom_themes {
        let label = t.palette.display_name(&t.id);
        let del_id = t.id.clone();
        let del_name = label.clone();
        custom_rows = custom_rows.child(
            row()
                .key(format!("theme-custom-row-{}", t.id))
                .w_full()
                .min_w(0.0)
                .h(Heights::ROW)
                .px(Space::MD)
                .gap(Space::MD)
                .center_y()
                .radius(Radius::MD)
                .fill(p.card)
                .border(1.0, p.border_soft)
                .child(
                    text(label.clone())
                        .font(k.ty.ui_medium)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    icon_btn(&widgets::TRASH, &format!("Delete custom theme {label}"))
                        .on_press(move |s: &mut AppState| {
                            s.confirm = Some(Confirm::DeleteTheme {
                                id: del_id.clone(),
                                name: del_name.clone(),
                            });
                        })
                        .build(k)
                        .key(format!("theme-delete-{}", t.id)),
                ),
        );
    }
    let custom_themes = col()
        .key("theme-custom-themes")
        .w_full()
        .gap(Space::SM)
        .child(
            text("Custom themes")
                .font(k.ty.small_medium)
                .color(p.muted),
        )
        .child(custom_rows)
        .child(
            text("Deleting a custom theme asks for confirmation and removes its file from config/themes.")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );

    let theme_controls = row()
        .key("theme-actions")
        .w_full()
        .gap(Space::MD)
        .center_y()
        .child(
            Button::new("Import theme\u{2026}")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::IMPORT)
                .help("Import a theme JSON file into config/themes")
                .on_press(import_theme_dialog)
                .build(k)
                .key("theme-import"),
        )
        .child(
            Button::new("New theme template")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::PLUS)
                .help("Create an editable theme JSON template in config/themes")
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.send(Command::CreateCustomThemeTemplate);
                    toast_info(s, tx, "Creating a theme template\u{2026}");
                })
                .build(k)
                .key("theme-template"),
        )
        .child(
            Button::new("Reload")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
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
        .child(section_title(
            k,
            p,
            "Theme",
            "Five built-in palettes (Graphite, Macchiato, Mocha, Frappe, Latte) plus custom themes. The choice is saved in settings and applies to every screen immediately. Custom themes live in config/themes/*.json using the same palette tokens (name, light, bg, panel, panel_deep, card, card_hover, field, border, border_soft, text, muted, faint, accent, accent_soft, purple, amber, red); import a JSON file, start from the template, or reload without restarting.",
        ))
        .child(swatches);
    if !snap.custom_themes.is_empty() {
        theme_card = theme_card.child(custom_themes);
    }
    theme_card = theme_card.child(theme_controls);

    col()
        .key("settings-appearance")
        .w_full()
        .gap(Space::XL)
        .child(text("Appearance").font(heading_style(k)).color(p.text))
        .child(theme_card)
        .child(
            card(p)
                .key("appearance-views-card")
                .child(section_title(
                    k,
                    p,
                    "Panel views",
                    "How tracks are laid out in the Library and Scene Playlist panels. Changes apply immediately and are saved in settings.",
                ))
                .child(
                    row()
                        .w_full()
                        .gap(Space::MD)
                        .center_y()
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(Space::XXS)
                                .child(text("Library view").font(k.ty.ui_medium).color(p.text))
                                .child(
                                    text("List: compact rows with a small cover thumbnail. Box: cover-card grid.")
                                        .font(k.ty.small)
                                        .color(p.muted)
                                        .wrap(),
                                ),
                        )
                        .child(lib_seg),
                )
                .child(
                    row()
                        .w_full()
                        .gap(Space::MD)
                        .center_y()
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(Space::XXS)
                                .child(
                                    text("Scene Playlist view")
                                        .font(k.ty.ui_medium)
                                        .color(p.text),
                                )
                                .child(
                                    text("List: compact rows with a small cover thumbnail. Box: cover-card grid.")
                                        .font(k.ty.small)
                                        .color(p.muted)
                                        .wrap(),
                                ),
                        )
                        .child(pl_seg),
                )
                .child(divider(p))
                .child(toggle_row(
                    k,
                    p,
                    "Item scale",
                    "Scales item rows, cards, covers, titles, tags and metadata in both the Library and Scene Playlist panels together. Applies immediately and is saved in settings.",
                    scale_seg,
                )),
        )
        .child(
            card(p)
                .key("appearance-window-card")
                .child(section_title(
                    k,
                    p,
                    "Window",
                    "How the app behaves when its window is closed or when it starts.",
                ))
                .child(toggle_row(
                    k,
                    p,
                    "Minimize to tray when closing",
                    "Closing the window keeps playback and scene following alive in the tray. Use File \u{2192} Exit to quit.",
                    tray_switch,
                ))
                .child(toggle_row(
                    k,
                    p,
                    "Start minimized",
                    "Launch hidden in the tray (start with Windows is configured on the shortcut or startup folder).",
                    start_switch,
                )),
        )
}
