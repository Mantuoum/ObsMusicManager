//! Settings → Audio: output device picker and master volume.

use rune::{col, el, icon, row, text, El};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Select, SelectAppearance, SelectOption, Slider,
    Spinner,
};

use super::super::theme::{Pal, Space, Widths};
use super::super::widgets::{self, *};
use super::super::{spawn_devices, toggle_select, AppState, DeviceList};
use super::common::{card, heading_style, note_card, section_title};
use crate::api::Command;

pub(super) fn tab_audio(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let st = &s.snap().settings;
    let audio = &s.snap().audio;

    // Output device picker
    let mut device_body = col().key("audio-device-body").w_full().gap(Space::MD);
    match &s.devices {
        DeviceList::Unloaded | DeviceList::Loading => {
            device_body = device_body.child(
                row()
                    .gap(Space::MD)
                    .center_y()
                    .child(Spinner::new().size(14.0).color(p.accent).build(k))
                    .child(
                        text("Scanning audio output devices\u{2026}")
                            .font(k.ty.small)
                            .color(p.muted),
                    ),
            );
        }
        DeviceList::Error(err) => {
            device_body = device_body.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(Space::MD)
                    .items_start()
                    .child(el().mt(Space::XXS).child(icon(&widgets::WARNING, 14.0).color(p.amber)))
                    .child(
                        text(format!(
                            "Device list unavailable: {err}. The app keeps using the Windows default output (or the cable endpoint the audio engine selects) until the device picker is available."
                        ))
                        .font(k.ty.small)
                        .color(p.amber_text())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                    ),
            );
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
            device_body = device_body.child(
                row()
                    .w_full()
                    .gap(Space::MD)
                    .center_y()
                    .child(select)
                    .child(
                        text(if st.output_device_name.is_empty() {
                            "Using the Windows default endpoint".to_string()
                        } else {
                            format!("Current: {}", st.output_device_name)
                        })
                        .font(k.ty.small)
                        .color(p.muted)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                    ),
            );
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
            .child(text(live_line).font(k.ty.small).color(p.muted).truncate())
            .child(el().grow(1.0))
            .child(
                Button::new("Refresh devices")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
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
        .child(section_title(
            k,
            p,
            "Output device",
            "Where the app renders audio. Pick the VB-Audio cable render endpoint (CABLE Input); the app defaults to it when present.",
        ))
        .child(device_body);

    let vol = s.volume_drag.unwrap_or(st.volume).clamp(0.0, 1.0);
    let volume_card = card(p)
        .key("audio-volume-card")
        .child(section_title(
            k,
            p,
            "Volume",
            "Master volume applied before the audio reaches the cable. OBS has its own fader on top of this.",
        ))
        .child(
            row()
                .w_full()
                .gap(Space::MD)
                .center_y()
                .child(icon(&widgets::VOLUME, 14.0).color(p.muted))
                .child(
                    Slider::new("set-volume", vol)
                        .range(0.0..=1.0)
                        .label("Volume")
                        .hide_label()
                        .width(Widths::SLIDER_AUDIO)
                        .value_text(format!("{:.0}%", vol * 100.0))
                        .on_change(|s: &mut AppState, v, _done| {
                            let v = v.clamp(0.0, 1.0);
                            s.volume_drag = Some(v);
                            s.send(Command::SetVolume(v));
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

    col()
        .key("settings-audio")
        .w_full()
        .gap(Space::XL)
        .child(text("Audio").font(heading_style(k)).color(p.text))
        .child(device_card)
        .child(volume_card)
        .child(note_card(
            k,
            p,
            "How the routing works",
            "The app plays into the VB-Audio Virtual Cable (CABLE Input); nothing is rendered to your speakers. OBS captures that cable with the Audio Input Capture source \u{201c}Scene Music\u{201d} on CABLE Output, which the app adds to every scene. OBS mixes the source into your stream and recording, not to other apps or Discord screen shares. To hear it yourself, right-click \u{201c}Scene Music\u{201d} in OBS \u{2192} Advanced Audio Properties \u{2192} Audio Monitoring \u{2192} \u{201c}Monitor and Output\u{201d} (set Monitor Off again to stay stream-only).",
        ))
}
