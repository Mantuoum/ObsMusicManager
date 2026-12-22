//! Settings → OBS: connection fields, source setup and scene refresh.

use rune::{col, el, row, text, El, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};

use super::super::theme::{Pal, Space, Widths};
use super::super::widgets::{self, *};
use super::super::{toast, toast_error, toast_info, AppState};
use super::common::{card, field_block, heading_style, info_card, note_card};
use crate::api::Command;

fn save_obs(s: &mut AppState, tx: &mut Tx) -> bool {
    let port_txt = s.obs_port.text.trim().to_string();
    let port = match port_txt.parse::<u16>() {
        Ok(0) | Err(_) => {
            toast_error(s, tx, "Port must be a number from 1 to 65535");
            return false;
        }
        Ok(p) => p,
    };
    let host = s.obs_host.text.trim().to_string();
    let password = s.obs_password.text.clone();
    let source = s.obs_source.text.trim().to_string();
    s.update_settings(move |st| {
        st.obs_host = host;
        st.obs_port = port;
        st.obs_password = password;
        st.obs_source_name = source;
    });
    true
}

fn apply_obs(s: &mut AppState, tx: &mut Tx) {
    if save_obs(s, tx) {
        toast(s, tx, "OBS settings saved");
    }
}

pub(super) fn tab_obs(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let obs = &s.snap().obs;
    let connected = obs.connected;
    let status_line = if connected {
        if obs.version.is_empty() {
            "Connected to OBS".to_string()
        } else {
            // `obs.version` is the obs-websocket protocol version, not the OBS Studio version.
            format!("Connected to OBS (WebSocket {})", obs.version)
        }
    } else {
        "Not connected".to_string()
    };

    let mut status = card(p).key("obs-status-card").child(
        row()
            .w_full()
            .gap(Space::MD)
            .center_y()
            .child(dot(if connected { p.accent } else { p.red }, 10.0))
            .child(
                text(status_line)
                    .key("obs-status")
                    .font(k.ty.ui_medium)
                    .color(if connected { p.text } else { p.red_text() }),
            )
            .child(el().grow(1.0))
            .child(
                Button::new("Reconnect")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .icon(&widgets::REFRESH)
                    .help("Save these OBS settings and reconnect now")
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if save_obs(s, tx) {
                            s.send(Command::ReconnectObs);
                            toast_info(s, tx, "Reconnecting to OBS\u{2026}");
                        }
                    })
                    .build(k)
                    .key("obs-reconnect"),
            )
            .child(
                Button::new("Refresh scenes")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help(if connected {
                        "Ask OBS for the current scene list"
                    } else {
                        "OBS is offline \u{2014} reconnect first"
                    })
                    .disabled(!connected)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if !s.snap().obs.connected {
                            return;
                        }
                        s.send(Command::RefreshObsScenes);
                        toast_info(s, tx, "Requested the scene list from OBS");
                    })
                    .build(k)
                    .key("obs-refresh-scenes"),
            ),
    );
    if let Some(err) = &obs.error {
        status = status.child(
            text(format!("Last error: {err}"))
                .key("obs-error")
                .font(k.ty.small)
                .color(p.red_text())
                .wrap(),
        );
    }

    let fields = card(p)
        .key("obs-fields-card")
        .child(
            row()
                .key("obs-host-port-row")
                .w_full()
                .gap(Space::LG)
                .items_start()
                .child(field_block(
                    k,
                    p,
                    "Host",
                    None,
                    TextInput::new(&s.obs_host)
                        .label("OBS WebSocket host")
                        .placeholder("127.0.0.1")
                        .width(None)
                        .on_edit(|s: &mut AppState| &mut s.obs_host)
                        .on_submit(apply_obs)
                        .build(k)
                        .key("obs-host"),
                ))
                .child(
                    col()
                        .gap(Space::XS)
                        .w(Widths::FIELD_PORT)
                        .shrink_by(0.0)
                        .child(text("Port").font(k.ty.small_medium).color(p.muted))
                        .child(
                            TextInput::new(&s.obs_port)
                                .label("OBS WebSocket port")
                                .placeholder("4455")
                                .width(Some(Widths::FIELD_PORT))
                                .on_edit(|s: &mut AppState| &mut s.obs_port)
                                .on_submit(apply_obs)
                                .build(k)
                                .key("obs-port"),
                        ),
                ),
        )
        .child(field_block(
            k,
            p,
            "Password",
            Some("Stored only in config/settings.json. Leave empty if the OBS server has no password."),
            TextInput::new(&s.obs_password)
                .label("OBS WebSocket password")
                .placeholder("OBS WebSocket password")
                .secure()
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.obs_password)
                .on_submit(apply_obs)
                .build(k)
                .key("obs-password"),
        ))
        .child(field_block(
            k,
            p,
            "Source name",
            Some("The Audio Input Capture source the app creates and attaches to every scene."),
            TextInput::new(&s.obs_source)
                .label("OBS source name")
                .placeholder("Scene Music")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.obs_source)
                .on_submit(apply_obs)
                .build(k)
                .key("obs-source"),
        ))
        .child(
            row()
                .key("obs-actions")
                .w_full()
                .gap(Space::MD)
                .center_y()
                .child(
                    Button::new("Save OBS settings")
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Small)
                        .icon(&widgets::CHECK)
                        .on_press(apply_obs)
                        .build(k)
                        .key("obs-save"),
                )
                .child(
                    Button::new("Set up OBS source")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Small)
                        .icon(&widgets::EXPAND)
                        .help("Create or reuse the source on CABLE Output and add it to every scene (monitoring off)")
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if save_obs(s, tx) {
                                s.send(Command::SetupObsSource);
                                toast_info(s, tx, "Setting up the OBS source\u{2026}");
                            }
                        })
                        .build(k)
                        .key("obs-setup-source"),
                ),
        );

    let mut out = col().key("settings-obs").w_full().gap(Space::XL).child(
        row()
            .w_full()
            .center_y()
            .child(text("OBS Studio").font(heading_style(k)).color(p.text)),
    );
    out = out.child(status).child(fields);

    if let Some(msg) = &obs.setup_message {
        out = out.child(info_card(k, p, msg));
    }

    out.child(note_card(
        k,
        p,
        "How to connect OBS",
        "In OBS open Tools \u{2192} WebSocket Server Settings, enable \u{201c}WebSocket Server\u{201d} (port 4455) and set a password, then enter the same values above. After connecting, press \u{201c}Set up OBS source\u{201d}: the app creates (or reuses) the Audio Input Capture source named \u{201c}Scene Music\u{201d} on the VB-Audio CABLE Output endpoint, sets monitoring to off, and adds it to every scene so music never stops on a scene switch.",
    ))
}
