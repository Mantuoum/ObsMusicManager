//! Settings → About: app info, repository link and credits/license notes.

use rune::{col, icon, row, text, Align, El, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use super::super::theme::{Pal, Space};
use super::super::widgets;
use super::super::{sync_drafts, AppState, Screen, SettingsTab};
use super::common::{card, credit_group, divider, heading_style, section_title};

pub(super) fn tab_about(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let _ = s;
    let version = env!("CARGO_PKG_VERSION");
    let repo = "https://github.com/Mantuoum/ObsMusicManager";

    let link_row = row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(
            text(repo.to_string())
                .key("about-repo-url")
                .font(k.ty.mono)
                .color(p.accent_text())
                .selectable(true)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Open GitHub")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .icon(&widgets::EXTERNAL)
                .on_press(|_: &mut AppState, tx: &mut Tx| {
                    let _ = tx.open_url(repo);
                })
                .build(k)
                .key("about-open-repo"),
        );

    let app_actions = row()
        .w_full()
        .gap(Space::MD)
        .center_y()
        .child(
            Button::new("Open Help & Guide")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut AppState| {
                    s.screen = Screen::Help;
                })
                .build(k)
                .key("about-open-help"),
        )
        .child(
            Button::new("Open OBS settings")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut AppState| {
                    s.settings_tab = SettingsTab::Obs;
                    sync_drafts(s);
                })
                .build(k)
                .key("about-open-obs"),
        );

    let credits = card(p)
        .key("about-credits-card")
        .child(section_title(k, p, "Credits & open-source components", None))
        .child(credit_group(
            k,
            p,
            "User interface",
            &[("Rune", "MIT"), ("rune-kit", "MIT")],
        ))
        .child(divider(p))
        .child(credit_group(
            k,
            p,
            "Audio",
            &[
                ("Symphonia", "MPL-2.0"),
                ("windows-rs", "MIT OR Apache-2.0"),
            ],
        ))
        .child(divider(p))
        .child(credit_group(
            k,
            p,
            "Bundled OBS plugin",
            &[("Obs Music Manager OBS plugin", "GPL-2.0-or-later")],
        ))
        .child(divider(p))
        .child(credit_group(
            k,
            p,
            "Networking & data",
            &[
                ("ureq", "MIT OR Apache-2.0"),
                ("tungstenite", "MIT OR Apache-2.0"),
                ("serde / serde_json", "MIT OR Apache-2.0"),
                ("crossbeam-channel", "MIT OR Apache-2.0"),
                ("sha2", "MIT OR Apache-2.0"),
                ("base64", "MIT OR Apache-2.0"),
                ("image", "MIT OR Apache-2.0"),
                ("lofty", "MIT OR Apache-2.0"),
            ],
        ))
        .child(divider(p))
        .child(credit_group(
            k,
            p,
            "External tools (not bundled)",
            &[
                ("yt-dlp", "Unlicense"),
                ("VB-Audio Virtual Cable", "Donationware"),
                ("OBS Studio", "GPL-2.0"),
            ],
        ))
        .child(
            text("Obs Music Manager is MIT-licensed; the bundled OBS plugin is a separate GPL-2.0-or-later component that is not linked into the app. License identifiers and dependency notices are listed in THIRD_PARTY_NOTICES.md; full license texts live in each package's repository.")
                .font(k.ty.small)
                .color(p.faint)
                .wrap(),
        );

    col()
        .key("settings-about")
        .w_full()
        .gap(Space::LG)
        .child(text("About").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("about-app-card")
                .child(
                    row()
                        .w_full()
                        .gap(Space::MD)
                        .center_y()
                        .child(icon(&widgets::MUSIC, 20.0).color(p.accent))
                        .child(
                            text("Obs Music Manager")
                                .font(k.ty.ui_medium)
                                .color(p.text),
                        )
                        .child(
                            text(format!("Version {version}"))
                                .font(k.ty.small)
                                .color(p.muted),
                        ),
                )
                .child(
                    text("Follows OBS Studio\u{2019}s program scene and plays its playlist through one OBS audio source.")
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap(),
                )
                .child(link_row)
                .child(app_actions),
        )
        .child(credits)
        .child(
            text("Settings live in config/settings.json beside the executable.")
                .font(k.ty.small)
                .color(p.faint)
                .wrap()
                .align(Align::Start),
        )
}
