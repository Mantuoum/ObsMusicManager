//! Settings → Audio: master volume, VB-Cable output device and Library preview.

use rune::{col, icon, row, text, El};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Select, SelectAppearance, SelectOption, Slider,
    Spinner,
};

use super::super::theme::{Pal, Space, Widths};
use super::super::widgets::{self, *};
use super::super::{spawn_devices, toggle_select, AppState, DeviceList};
use super::common::{card, divider, heading_style, row_label, section_title};
use crate::api::AudioRoute;

/// One-line hint under the VB-Cable output device picker; the picker stays stored on every
/// route, but main playback only uses it on the VB-Cable route (disabled on the plugin route).
fn output_device_hint(route: AudioRoute) -> &'static str {
    match route {
        AudioRoute::Cable => "Used only on the VB-Cable route.",
        AudioRoute::ObsPlugin => {
            "Used only on the VB-Cable route \u{2014} switch to VB-Cable in Settings \u{2192} OBS to change it."
        }
    }
}

fn device_state_row(k: &Kit, p: &Pal, message: &str, tone: StatusLine) -> El {
    let (glyph, color) = match tone {
        StatusLine::Loading => {
            return row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(Spinner::new().size(14.0).color(p.accent).build(k))
                .child(
                    text(message.to_string())
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                );
        }
        StatusLine::Error => (&widgets::WARNING, p.amber_text()),
    };
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(icon(glyph, 14.0).color(p.amber))
        .child(
            text(message.to_string())
                .font(k.ty.small)
                .color(color)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

#[derive(Clone, Copy)]
enum StatusLine {
    Loading,
    Error,
}

pub(super) fn tab_audio(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let st = s.settings();
    let audio = &s.snap().audio;
    let route = st.audio_route;

    let vol = s.volume_drag.unwrap_or(st.volume).clamp(0.0, 1.0);
    let volume_card = card(p).key("audio-volume-card").child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(Space::MD)
            .center_y()
            .child(row_label(k, p, "Music volume", None))
            .child(icon(&widgets::VOLUME, 14.0).color(p.muted))
            .child(
                Slider::new("set-volume", vol)
                    .range(0.0..=1.0)
                    .label("Music volume")
                    .hide_label()
                    .width(Widths::SLIDER_AUDIO)
                    .value_text(format!("{:.0}%", vol * 100.0))
                    .on_change(|s: &mut AppState, v, _done| {
                        let v = v.clamp(0.0, 1.0);
                        s.volume_drag = Some(v);
                        s.set_volume(v);
                    })
                    .build(k)
                    .key("settings-volume-slider"),
            )
            .child(
                text(format!("{:.0}%", vol * 100.0))
                    .key("settings-volume-label")
                    .font(k.ty.ui_medium)
                    .color(p.text),
            ),
    );

    // Output device picker (VB-Cable route only; the OBS plugin route bypasses it).
    let mut device_body = col().key("audio-device-body").w_full().gap(Space::SM);
    match &s.devices {
        DeviceList::Unloaded | DeviceList::Loading => {
            device_body = device_body.child(device_state_row(
                k,
                p,
                "Scanning audio output devices\u{2026}",
                StatusLine::Loading,
            ));
        }
        DeviceList::Error(err) => {
            device_body = device_body.child(device_state_row(
                k,
                p,
                &format!(
                    "Device list unavailable: {err} \u{2014} the current output stays in use until it recovers."
                ),
                StatusLine::Error,
            ));
        }
        DeviceList::Loaded(list) => {
            let mut opts: Vec<SelectOption> =
                vec![SelectOption::new("__default__", "Windows default")];
            for d in list {
                let label = if d.is_default {
                    format!("{} (system default)", d.name)
                } else {
                    d.name.clone()
                };
                opts.push(SelectOption::new(d.id.clone(), label));
            }
            let cur = st
                .output_device
                .clone()
                .unwrap_or_else(|| "__default__".to_string());
            let select = Select::options("set-device", opts)
                .appearance(SelectAppearance::Field)
                .label("Output device")
                .current(Some(cur.as_str()))
                .width(Widths::SELECT_DEVICE)
                .disabled(route == AudioRoute::ObsPlugin)
                .open(s.is_select_open("set-device"))
                .on_toggle(|s: &mut AppState| toggle_select(s, "set-device"))
                .on_close(|s: &mut AppState| {
                    if s.open_select.as_deref() == Some("set-device") {
                        s.open_select = None;
                    }
                })
                .on_choose(|s: &mut AppState, v, _| {
                    s.open_select = None;
                    let chosen = match &s.devices {
                        DeviceList::Loaded(list) => {
                            list.iter().find(|d| d.id == v).map(|d| d.name.clone())
                        }
                        _ => None,
                    };
                    if v == "__default__" {
                        s.update_settings(|st| {
                            st.output_device = None;
                            st.output_device_name.clear();
                        });
                    } else if let Some(name) = chosen {
                        let id = v.to_string();
                        s.update_settings(|st| {
                            st.output_device = Some(id);
                            st.output_device_name = name;
                        });
                    }
                })
                .build(k, layer);
            device_body = device_body.child(select);
            if list.is_empty() {
                device_body = device_body.child(
                    text("No active render endpoints were reported.")
                        .font(k.ty.small)
                        .color(p.faint),
                );
            }
        }
    }
    let live_line = if audio.device_name.is_empty() {
        if audio.device_ok {
            "Audio engine: ready".to_string()
        } else {
            "Audio engine: no device in use yet".to_string()
        }
    } else {
        format!("Audio engine: {}", audio.device_name)
    };
    device_body = device_body.child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(Space::SM)
            .center_y()
            .child(dot(if audio.device_ok { p.accent } else { p.amber }, 7.0))
            .child(
                text(live_line)
                    .key("audio-engine-line")
                    .font(k.ty.small)
                    .color(p.muted)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Refresh devices")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .icon(&widgets::REFRESH)
                    .on_press(|s: &mut AppState| spawn_devices(s))
                    .build(k)
                    .key("audio-refresh-devices"),
            ),
    );
    if let Some(msg) = &audio.message {
        device_body = device_body.child(
            text(msg.clone())
                .font(k.ty.small)
                .color(p.amber_text())
                .wrap(),
        );
    }
    let device_card = card(p)
        .key("audio-device-card")
        .child(
            text("VB-Cable output device")
                .font(k.ty.ui_medium)
                .color(p.text),
        )
        .child(
            text(output_device_hint(route))
                .key("audio-route-note")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        )
        .child(device_body);

    // Library preview: separate output endpoint + preview volume. Previews never use the OBS
    // cable or the plugin source; the endpoint defaults to the Windows system default.
    let mut preview_body = col().key("audio-preview-body").w_full().gap(Space::SM);
    match &s.devices {
        DeviceList::Unloaded | DeviceList::Loading => {
            preview_body = preview_body.child(device_state_row(
                k,
                p,
                "Scanning audio output devices\u{2026}",
                StatusLine::Loading,
            ));
        }
        DeviceList::Error(err) => {
            preview_body = preview_body.child(device_state_row(
                k,
                p,
                &format!("Device list unavailable: {err}"),
                StatusLine::Error,
            ));
        }
        DeviceList::Loaded(list) => {
            let mut opts: Vec<SelectOption> =
                vec![SelectOption::new("__default__", "System default")];
            for d in list {
                let label = if d.is_default {
                    format!("{} (system default)", d.name)
                } else {
                    d.name.clone()
                };
                opts.push(SelectOption::new(d.id.clone(), label));
            }
            let cur = st
                .preview_device
                .clone()
                .unwrap_or_else(|| "__default__".to_string());
            let select = Select::options("settings-preview-device", opts)
                .appearance(SelectAppearance::Field)
                .label("Preview output device")
                .current(Some(cur.as_str()))
                .width(Widths::SELECT_DEVICE)
                .open(s.is_select_open("settings-preview-device"))
                .on_toggle(|s: &mut AppState| toggle_select(s, "settings-preview-device"))
                .on_close(|s: &mut AppState| {
                    if s.open_select.as_deref() == Some("settings-preview-device") {
                        s.open_select = None;
                    }
                })
                .on_choose(|s: &mut AppState, v, _| {
                    s.open_select = None;
                    let chosen = match &s.devices {
                        DeviceList::Loaded(list) => {
                            list.iter().find(|d| d.id == v).map(|d| d.name.clone())
                        }
                        _ => None,
                    };
                    if v == "__default__" {
                        s.update_settings(|st| {
                            st.preview_device = None;
                            st.preview_device_name.clear();
                        });
                    } else if let Some(name) = chosen {
                        let id = v.to_string();
                        s.update_settings(|st| {
                            st.preview_device = Some(id);
                            st.preview_device_name = name;
                        });
                    }
                })
                .build(k, layer);
            preview_body = preview_body.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(Space::MD)
                    .center_y()
                    .child(row_label(k, p, "Output device", None))
                    .child(select),
            );
        }
    }
    let pvol = s
        .preview_volume_drag
        .unwrap_or(st.preview_volume)
        .clamp(0.0, 1.0);
    preview_body = preview_body.child(divider(p)).child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(Space::MD)
            .center_y()
            .child(row_label(k, p, "Preview volume", None))
            .child(icon(&widgets::VOLUME, 14.0).color(p.muted))
            .child(
                Slider::new("set-preview-volume", pvol)
                    .range(0.0..=1.0)
                    .label("Preview volume")
                    .hide_label()
                    .width(Widths::SLIDER_AUDIO)
                    .value_text(format!("{:.0}%", pvol * 100.0))
                    .on_change(|s: &mut AppState, v, _done| {
                        let v = v.clamp(0.0, 1.0);
                        s.preview_volume_drag = Some(v);
                        s.set_preview_volume(v);
                    })
                    .build(k)
                    .key("settings-preview-volume-slider"),
            )
            .child(
                text(format!("{:.0}%", pvol * 100.0))
                    .key("settings-preview-volume-label")
                    .font(k.ty.ui_medium)
                    .color(p.text),
            ),
    );
    let preview_card = card(p)
        .key("audio-preview-card")
        .child(section_title(
            k,
            p,
            "Library preview",
            Some("Clicking a Library track previews it on this output \u{2014} never through OBS."),
        ))
        .child(preview_body);

    col()
        .key("settings-audio")
        .w_full()
        .gap(Space::LG)
        .child(text("Audio").font(heading_style(k)).color(p.text))
        .child(volume_card)
        .child(device_card)
        .child(preview_card)
}
