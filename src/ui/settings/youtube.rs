//! Settings → YouTube: yt-dlp path and automatic installer.

use rune::{col, el, icon, row, text, El, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner, TextInput};

use super::super::theme::{Pal, Space};
use super::super::widgets;
use super::super::{toast, toast_info, AppState};
use super::common::{card, heading_style, note_card, section_title};
use crate::api::{Command, YtdlpInstallState};

fn apply_ytdlp(s: &mut AppState, tx: &mut Tx) {
    let mut st = s.snap().settings.clone();
    st.ytdlp_path = s.ytdlp.text.trim().to_string();
    st.normalize();
    s.send(Command::UpdateSettings(Box::new(st)));
    toast(s, tx, "YouTube settings saved");
}

pub(super) fn tab_youtube(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let st = &s.snap().settings;
    let install = s.snap().ytdlp_install.clone();
    let saved_path = st.ytdlp_path.clone();

    let downloading = matches!(
        install.as_ref().map(|v| v.state),
        Some(YtdlpInstallState::Downloading)
    );
    let done = matches!(
        install.as_ref().map(|v| v.state),
        Some(YtdlpInstallState::Done)
    );

    let mut status = col()
        .key("ytdlp-install-status")
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::XS);
    match &install {
        None => {
            status = status.child(
                text("Not installed by the app yet")
                    .font(k.ty.small_medium)
                    .color(p.muted),
            );
            let line = if saved_path.is_empty() {
                "No path set \u{2014} will use yt-dlp.exe beside the app or on PATH if present."
                    .to_string()
            } else {
                format!("Using: {saved_path}")
            };
            status = status.child(text(line).font(k.ty.small).color(p.faint).wrap());
        }
        Some(v) => match v.state {
            YtdlpInstallState::Downloading => {
                status = status.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(Space::MD)
                        .center_y()
                        .child(Spinner::new().size(14.0).color(p.accent).build(k))
                        .child(
                            text(v.message.clone())
                                .font(k.ty.small)
                                .color(p.muted)
                                .wrap()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                );
            }
            YtdlpInstallState::Done => {
                let mut body = col().grow(1.0).min_w(0.0).gap(Space::XXS).child(
                    text(v.message.clone())
                        .font(k.ty.small)
                        .color(p.text)
                        .wrap(),
                );
                if !saved_path.is_empty() {
                    body = body.child(
                        text(format!("Saved path: {saved_path}"))
                            .font(k.ty.small)
                            .color(p.faint)
                            .wrap(),
                    );
                }
                status = status.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(Space::MD)
                        .items_start()
                        .child(
                            el().mt(Space::XXS)
                                .child(icon(&widgets::CHECK, 14.0).color(p.accent)),
                        )
                        .child(body),
                );
            }
            YtdlpInstallState::Failed => {
                status = status.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(Space::MD)
                        .items_start()
                        .child(
                            el().mt(Space::XXS)
                                .child(icon(&widgets::WARNING, 14.0).color(p.amber)),
                        )
                        .child(
                            text(v.message.clone())
                                .font(k.ty.small)
                                .color(p.amber_text())
                                .wrap()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                );
            }
        },
    }

    let (install_label, install_glyph): (&str, &'static rune::Icon) = if done {
        ("Reinstall yt-dlp", &widgets::REFRESH)
    } else {
        ("Install yt-dlp", &widgets::IMPORT)
    };
    let install_btn = Button::new(install_label)
        .variant(if done {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Submit
        })
        .control_size(ControlSize::Small)
        .icon(install_glyph)
        .disabled(downloading)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.send(Command::InstallYtdlp);
            toast_info(s, tx, "Downloading yt-dlp\u{2026}");
        })
        .build(k)
        .key("ytdlp-install");

    col()
        .key("settings-youtube")
        .w_full()
        .gap(Space::XL)
        .child(text("YouTube (yt-dlp)").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("youtube-path-card")
                .child(section_title(
                    k,
                    p,
                    "yt-dlp executable",
                    "Leave empty to look for yt-dlp.exe beside the app first and then on PATH; automatic install below fills this field for you. Or enter an explicit path.",
                ))
                .child(
                    row()
                        .w_full()
                        .gap(Space::MD)
                        .center_y()
                        .child(
                            el().grow(1.0).min_w(0.0).child(
                                TextInput::new(&s.ytdlp)
                                    .label("yt-dlp path")
                                    .placeholder("yt-dlp.exe (PATH or beside the app)")
                                    .width(None)
                                    .on_edit(|s: &mut AppState| &mut s.ytdlp)
                                    .on_submit(apply_ytdlp)
                                    .build(k)
                                    .key("ytdlp-path"),
                            ),
                        )
                        .child(
                            Button::new("Save")
                                .variant(ButtonVariant::Submit)
                                .control_size(ControlSize::Small)
                                .icon(&widgets::CHECK)
                                .on_press(apply_ytdlp)
                                .build(k)
                                .key("ytdlp-save"),
                        ),
                ),
        )
        .child(
            card(p)
                .key("youtube-install-card")
                .child(section_title(
                    k,
                    p,
                    "Automatic install",
                    "Downloads the official Windows yt-dlp.exe from the latest GitHub release (https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe) into config/tools/yt-dlp.exe, verifies that it runs (--version) and links its path in Settings automatically. yt-dlp is public-domain software (Unlicense); the app downloads it only at your request and never bundles it in the repo. An internet connection is required.",
                ))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(Space::LG)
                        .items_start()
                        .child(status)
                        .child(install_btn),
                ),
        )
        .child(note_card(
            k,
            p,
            "Why yt-dlp is needed",
            "YouTube tracks are resolved with the external yt-dlp tool: single video URLs become one track; playlist URLs are expanded into one track per video (up to 300, duplicates skipped). Playback asks yt-dlp for a fresh direct audio URL and streams the AAC/MP4 audio with Range requests \u{2014} nothing is downloaded in full. Local files never use yt-dlp. Resolving runs on background worker threads; progress appears in the status bar.",
        ))
}
