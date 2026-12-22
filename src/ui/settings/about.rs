//! Settings → About: app description, repository link, credits and license notes.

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
                .control_size(ControlSize::Small)
                .icon(&widgets::EXTERNAL)
                .on_press(|_: &mut AppState, tx: &mut Tx| {
                    let _ = tx.open_url(repo);
                })
                .build(k)
                .key("about-open-repo"),
        );

    let credits = card(p)
        .key("about-credits-card")
        .child(section_title(
            k,
            p,
            "Credits & open-source components",
            "Obs Music Manager is MIT-licensed. It builds on these projects:",
        ))
        .child(credit_group(
            k,
            p,
            "User interface",
            "Window, widgets, dock workspace, dialogs and theme palettes.",
            &[
                ("Rune", "MIT", "UI framework"),
                ("rune-kit", "MIT", "Widgets, dock workspace and dialogs"),
            ],
        ))
        .child(divider(p))
        .child(credit_group(
            k,
            p,
            "Audio",
            "Streaming decode and Windows audio output.",
            &[
                ("Symphonia", "MPL-2.0", "Streaming audio decoding"),
                ("windows-rs", "MIT OR Apache-2.0", "WASAPI and Windows APIs"),
            ],
        ))
        .child(divider(p))
        .child(credit_group(
            k,
            p,
            "Networking & data",
            "OBS control, HTTP streaming, storage and media metadata.",
            &[
                ("ureq", "MIT OR Apache-2.0", "HTTP and Range streaming"),
                (
                    "tungstenite",
                    "MIT OR Apache-2.0",
                    "obs-websocket WebSocket client",
                ),
                (
                    "serde / serde_json",
                    "MIT OR Apache-2.0",
                    "Config, library and playlist storage",
                ),
                (
                    "crossbeam-channel",
                    "MIT OR Apache-2.0",
                    "Worker channels",
                ),
                (
                    "sha2",
                    "MIT OR Apache-2.0",
                    "OBS WebSocket auth hashing and cache keys",
                ),
                (
                    "base64",
                    "MIT OR Apache-2.0",
                    "WebSocket auth encoding",
                ),
                ("image", "MIT OR Apache-2.0", "Cover decoding and cropping"),
                (
                    "lofty",
                    "MIT OR Apache-2.0",
                    "Embedded audio metadata and cover art",
                ),
            ],
        ))
        .child(divider(p))
        .child(credit_group(
            k,
            p,
            "External tools (not bundled)",
            "Downloaded or installed separately by you.",
            &[
                (
                    "yt-dlp",
                    "Unlicense",
                    "YouTube metadata and stream resolution; auto-installed from the official release",
                ),
                (
                    "VB-Audio Virtual Cable",
                    "Donationware",
                    "Virtual audio routing to OBS",
                ),
                (
                    "OBS Studio",
                    "GPL-2.0",
                    "Scene source and obs-websocket host",
                ),
            ],
        ))
        .child(divider(p))
        .child(
            text("License identifiers and dependency notices are listed in THIRD_PARTY_NOTICES.md; full license texts live in each package's repository.")
                .font(k.ty.small)
                .color(p.faint)
                .wrap(),
        );

    col()
        .key("settings-about")
        .w_full()
        .gap(Space::XL)
        .child(text("About").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("about-app-card")
                .child(
                    row()
                        .w_full()
                        .gap(Space::LG)
                        .center_y()
                        .child(icon(&widgets::MUSIC, 22.0).color(p.accent))
                        .child(
                            col()
                                .gap(Space::XXS)
                                .child(text("Obs Music Manager").font(k.ty.ui_medium).color(p.text))
                                .child(
                                    text(format!("Version {version}"))
                                        .font(k.ty.small)
                                        .color(p.muted),
                                ),
                        ),
                )
                .child(
                    text("A lightweight Windows tray app that follows OBS Studio\u{2019}s program scene and plays that scene\u{2019}s playlist through one OBS audio source, with every track streamed from disk or YouTube without holding whole files in memory.")
                        .font(k.ty.ui)
                        .color(p.muted)
                        .wrap(),
                )
                .child(link_row),
        )
        .child(credits)
        .child(
            row()
                .w_full()
                .gap(Space::MD)
                .center_y()
                .child(
                    Button::new("Open Help & Guide")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| {
                            s.screen = Screen::Help;
                        })
                        .build(k)
                        .key("about-open-help"),
                )
                .child(
                    Button::new("Open OBS settings")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| {
                            s.settings_tab = SettingsTab::Obs;
                            sync_drafts(s);
                        })
                        .build(k)
                        .key("about-open-obs"),
                ),
        )
        .child(
            text("Settings are stored in config/settings.json beside the executable. Built-in palettes (graphite, macchiato, mocha, frappe, latte) can be extended with custom themes in config/themes/.")
                .font(k.ty.small)
                .color(p.faint)
                .wrap()
                .align(Align::Start),
        )
}
