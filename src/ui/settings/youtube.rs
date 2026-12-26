//! Settings → YouTube: yt-dlp path and automatic installer.

use rune::{col, el, icon, row, text, El, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner, TextInput};

use super::super::theme::{Pal, Space};
use super::super::widgets;
use super::super::{toast, toast_info, AppState};
use super::common::{card, divider, heading_style, section_title};
use crate::api::{Command, YtdlpInstallState};

fn apply_ytdlp(s: &mut AppState, tx: &mut Tx) {
    let path = s.ytdlp.text.trim().to_string();
    s.update_settings(move |st| st.ytdlp_path = path);
    toast(s, tx, "YouTube settings saved");
}

pub(super) fn tab_youtube(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let st = s.settings();
    let install = snap.ytdlp_install.clone();
    let saved_path = st.ytdlp_path.clone();

    let done = matches!(
        install.as_ref().map(|v| v.state),
        Some(YtdlpInstallState::Done)
    );
    let downloading = matches!(
        install.as_ref().map(|v| v.state),
        Some(YtdlpInstallState::Downloading)
    );

    let mut status = col()
        .key("ytdlp-install-status")
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::XXS);
    match &install {
        None => {
            status = status.child(
                text("Not installed by the app yet")
                    .font(k.ty.small_medium)
                    .color(p.muted),
            );
            let line = if saved_path.is_empty() {
                "No path set \u{2014} uses yt-dlp.exe beside the app or on PATH.".to_string()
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
        .variant(if downloading {
            ButtonVariant::Outline
        } else if done {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Submit
        })
        .control_size(ControlSize::Regular)
        .icon(install_glyph)
        .disabled(downloading)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.send(Command::InstallYtdlp);
            toast_info(s, tx, "Downloading yt-dlp\u{2026}");
        })
        .build(k)
        .key("ytdlp-install");

    let ytdlp_card = card(p)
        .key("youtube-card")
        .child(section_title(
            k,
            p,
            "yt-dlp",
            Some("Only needed for YouTube tracks."),
        ))
        .child(
            row()
                .w_full()
                .min_w(0.0)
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
                        .control_size(ControlSize::Regular)
                        .icon(&widgets::CHECK)
                        .on_press(apply_ytdlp)
                        .build(k)
                        .key("ytdlp-save"),
                ),
        )
        .child(divider(p))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::LG)
                .center_y()
                .child(status)
                .child(install_btn),
        );

    col()
        .key("settings-youtube")
        .w_full()
        .gap(Space::LG)
        .child(text("YouTube").font(heading_style(k)).color(p.text))
        .child(ytdlp_card)
}
