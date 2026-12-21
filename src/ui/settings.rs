//! Settings screen with six tabs: OBS, Audio, Playback, YouTube, Appearance, About.
//! Toggles, pickers and sliders apply immediately; text fields apply on Enter or Save.

use rune::{col, el, icon, row, text, Align, Color, Cursor, El, ScrollSpec, TextStyle, Tx};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Select, SelectAppearance, SelectOption, Slider,
    Spinner, Switch, TextInput,
};

use super::theme::{self, Pal, THEMES};
use super::widgets::{self, *};
use super::{spawn_devices, toast, toggle_select, AppState, DeviceList, Screen, SettingsTab};
use crate::api::{Command, OnEnter, Settings};
use rune_kit::ScrollBar as _;

fn heading_style(k: &Kit) -> TextStyle {
    TextStyle {
        size: 22.0,
        weight: 600.0,
        line_height: 28.0,
        ..k.ty.ui_medium
    }
}

fn section_title(k: &Kit, p: &Pal, title: &str, desc: &str) -> El {
    col()
        .w_full()
        .gap(2.0)
        .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text))
        .child(
            text(desc.to_string())
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        )
}

fn card(p: &Pal) -> rune::El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .padding(14.0)
        .radius(10.0)
        .fill(p.panel)
        .border(1.0, p.border_soft)
}

fn field_block(k: &Kit, p: &Pal, label: &str, hint: Option<&str>, input: El) -> El {
    let mut c = col()
        .gap(4.0)
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(p.muted),
        )
        .child(input);
    if let Some(h) = hint {
        c = c.child(text(h.to_string()).font(k.ty.small).color(p.faint).wrap());
    }
    c
}

fn note_card(k: &Kit, p: &Pal, title: &str, body: &str) -> El {
    col()
        .w_full()
        .gap(4.0)
        .padding(12.0)
        .radius(8.0)
        .fill(p.card)
        .border(1.0, p.border_soft)
        .child(
            text(title.to_string())
                .font(k.ty.small_medium)
                .color(p.text),
        )
        .child(
            text(body.to_string())
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        )
}

fn info_card(k: &Kit, p: &Pal, body: &str) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .radius(8.0)
        .fill(p.accent.alpha(0.12))
        .border(1.0, p.accent.alpha(0.45))
        .child(text(body.to_string()).font(k.ty.small).color(p.text).wrap())
        .key("info-card")
}

fn save_obs(s: &mut AppState, tx: &mut Tx) -> bool {
    let port_txt = s.obs_port.text.trim().to_string();
    let port = match port_txt.parse::<u16>() {
        Ok(0) | Err(_) => {
            toast(s, tx, "Port must be a number from 1 to 65535");
            return false;
        }
        Ok(p) => p,
    };
    let mut st = s.snap().settings.clone();
    st.obs_host = s.obs_host.text.trim().to_string();
    st.obs_port = port;
    st.obs_password = s.obs_password.text.clone();
    st.obs_source_name = s.obs_source.text.trim().to_string();
    st.normalize();
    s.send(Command::UpdateSettings(Box::new(st)));
    true
}

fn apply_obs(s: &mut AppState, tx: &mut Tx) {
    if save_obs(s, tx) {
        toast(s, tx, "OBS settings saved");
    }
}

fn apply_ytdlp(s: &mut AppState, tx: &mut Tx) {
    let mut st = s.snap().settings.clone();
    st.ytdlp_path = s.ytdlp.text.trim().to_string();
    st.normalize();
    s.send(Command::UpdateSettings(Box::new(st)));
    toast(s, tx, "YouTube settings saved");
}

fn choose_theme(s: &mut AppState, name: &str) {
    s.pending_theme = Some(name.to_string());
    super::apply_theme(s, name);
    let mut st = s.snap().settings.clone();
    st.theme = name.to_string();
    st.normalize();
    s.send(Command::UpdateSettings(Box::new(st)));
}

fn tab_slug(t: SettingsTab) -> &'static str {
    match t {
        SettingsTab::Obs => "obs",
        SettingsTab::Audio => "audio",
        SettingsTab::Playback => "playback",
        SettingsTab::Youtube => "youtube",
        SettingsTab::Appearance => "appearance",
        SettingsTab::About => "about",
    }
}

pub fn view(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let tabs: [(SettingsTab, &str, &rune::Icon); 6] = [
        (SettingsTab::Obs, "OBS", &widgets::EXPAND),
        (SettingsTab::Audio, "Audio", &widgets::VOLUME),
        (SettingsTab::Playback, "Playback", &widgets::PLAY),
        (SettingsTab::Youtube, "YouTube", &widgets::LINK),
        (SettingsTab::Appearance, "Appearance", &widgets::HEADPHONES),
        (SettingsTab::About, "About", &widgets::MUSIC),
    ];

    let mut nav = col()
        .key("settings-nav")
        .w(176.0)
        .h_full()
        .shrink_by(0.0)
        .fill(p.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border_soft)
        .px(8.0)
        .py(12.0)
        .gap(2.0)
        .child(
            text("Settings")
                .font(k.ty.small_medium)
                .color(p.faint)
                .px(8.0)
                .pb(6.0),
        );
    for (tab, label, glyph) in tabs {
        let active = s.settings_tab == tab;
        nav = nav.child(
            el().key(format!("settings-tab-{}", tab_slug(tab)))
                .role("tab")
                .label(label)
                .a11y_selected(active)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .h(32.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .fill(if active {
                    p.selected_fill()
                } else {
                    Color::TRANSPARENT
                })
                .hover(p.hover())
                .press(p.press())
                .on_press(move |s: &mut AppState| {
                    s.settings_tab = tab;
                    if tab == SettingsTab::Audio && matches!(s.devices, DeviceList::Unloaded) {
                        spawn_devices(s);
                    }
                })
                .child(icon(glyph, 14.0).color(if active { p.accent } else { p.muted }))
                .child(text(label).font(k.ty.ui_medium).color(if active {
                    p.text
                } else {
                    p.muted
                })),
        );
    }

    let content = match s.settings_tab {
        SettingsTab::Obs => tab_obs(s, k, p, layer),
        SettingsTab::Audio => tab_audio(s, k, p, layer),
        SettingsTab::Playback => tab_playback(s, k, p, layer),
        SettingsTab::Youtube => tab_youtube(s, k, p, layer),
        SettingsTab::Appearance => tab_appearance(s, k, p, layer),
        SettingsTab::About => tab_about(s, k, p, layer),
    };

    let scroll = col()
        .key("settings-scroll")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            row()
                .key("settings-center")
                .w_full()
                .justify_center()
                .child(
                    col()
                        .key("settings-content")
                        .w_full()
                        .max_w(760.0)
                        .padding(24.0)
                        .gap(16.0)
                        .child(content),
                ),
        )
        .scroll_bar(k);

    row()
        .key("screen-settings")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .fill(p.bg)
        .child(nav)
        .child(scroll)
}

// ---------------------------------------------------------------------------------------------
// OBS
// ---------------------------------------------------------------------------------------------

fn tab_obs(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let obs = &s.snap().obs;
    let status_line = if obs.connected {
        if obs.version.is_empty() {
            "Connected to OBS".to_string()
        } else {
            format!("Connected to OBS {}", obs.version)
        }
    } else {
        "Not connected".to_string()
    };

    let mut status = card(p).key("obs-status-card").child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(dot(if obs.connected { p.accent } else { p.red }, 10.0))
            .child(
                text(status_line)
                    .key("obs-status")
                    .font(k.ty.ui_medium)
                    .color(if obs.connected { p.text } else { p.red_text() }),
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
                            toast(s, tx, "Reconnecting to OBS\u{2026}");
                        }
                    })
                    .build(k)
                    .key("obs-reconnect"),
            )
            .child(
                Button::new("Refresh scenes")
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Ask OBS for the current scene list")
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.send(Command::RefreshObsScenes);
                        toast(s, tx, "Requested the scene list from OBS");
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
                .gap(12.0)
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
                        .gap(4.0)
                        .w(120.0)
                        .shrink_by(0.0)
                        .child(text("Port").font(k.ty.small_medium).color(p.muted))
                        .child(
                            TextInput::new(&s.obs_port)
                                .label("OBS WebSocket port")
                                .placeholder("4455")
                                .width(Some(120.0))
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
                .gap(8.0)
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
                                toast(s, tx, "Setting up the OBS source\u{2026}");
                            }
                        })
                        .build(k)
                        .key("obs-setup-source"),
                ),
        );

    let mut out = col().key("settings-obs").w_full().gap(14.0).child(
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

// ---------------------------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------------------------

fn tab_audio(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let st = &s.snap().settings;
    let audio = &s.snap().audio;

    // Output device picker
    let mut device_body = col().key("audio-device-body").w_full().gap(8.0);
    match &s.devices {
        DeviceList::Unloaded | DeviceList::Loading => {
            device_body = device_body.child(
                row()
                    .gap(8.0)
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
                    .gap(8.0)
                    .items_start()
                    .child(el().mt(2.0).child(icon(&widgets::WARNING, 14.0).color(p.amber)))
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
                .width(360.0)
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
                row().w_full().gap(10.0).center_y().child(select).child(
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
            .gap(6.0)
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
                .gap(10.0)
                .center_y()
                .child(icon(&widgets::VOLUME, 14.0).color(p.muted))
                .child(
                    Slider::new("set-volume", vol)
                        .range(0.0..=1.0)
                        .label("Volume")
                        .hide_label()
                        .width(260.0)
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
        .gap(14.0)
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

// ---------------------------------------------------------------------------------------------
// Playback
// ---------------------------------------------------------------------------------------------

fn tab_playback(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let st = &s.snap().settings;
    let labels = [
        "Fresh track",
        "Resume where it left off",
        "Restart playlist",
    ];
    let cur = st.default_on_enter.label();
    let select = Select::new("set-onenter", &labels)
        .appearance(SelectAppearance::Field)
        .label("Default when a scene becomes active")
        .current(Some(cur))
        .width(240.0)
        .open(s.is_select_open("set-onenter"))
        .on_toggle(|s: &mut AppState| toggle_select(s, "set-onenter"))
        .on_close(|s: &mut AppState| {
            if s.open_select.as_deref() == Some("set-onenter") {
                s.open_select = None;
            }
        })
        .on_choose(|s: &mut AppState, v, _| {
            let oe = match v {
                "Resume where it left off" => OnEnter::Resume,
                "Restart playlist" => OnEnter::Restart,
                _ => OnEnter::Fresh,
            };
            s.open_select = None;
            s.update_settings(move |st| st.default_on_enter = oe);
        })
        .build(k, layer);

    let option_row = |name: &str, desc: &str, active: bool| -> El {
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .items_start()
            .child(el().mt(4.0).size(8.0, 8.0).radius(4.0).fill(if active {
                p.accent
            } else {
                p.border
            }))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(name.to_string()).font(k.ty.ui_medium).color(p.text))
                    .child(
                        text(desc.to_string())
                            .font(k.ty.small)
                            .color(p.muted)
                            .wrap(),
                    ),
            )
    };

    col()
        .key("settings-playback")
        .w_full()
        .gap(14.0)
        .child(text("Playback").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("playback-default-card")
                .child(section_title(
                    k,
                    p,
                    "When a scene becomes active",
                    "Default behaviour for a playlist when OBS switches to its scene. Each playlist can override it in the Scene Playlist panel.",
                ))
                .child(row().w_full().gap(10.0).center_y().child(select)),
        )
        .child(
            card(p)
                .key("playback-options-card")
                .child(option_row(
                    "Fresh track",
                    "Start the next track (next in order, or the next pick from the shuffle bag) from the beginning. This is the default.",
                    st.default_on_enter == OnEnter::Fresh,
                ))
                .child(option_row(
                    "Resume where it left off",
                    "Reopen the track that was playing and continue from the saved position. Falls back to Fresh if there is no saved position.",
                    st.default_on_enter == OnEnter::Resume,
                ))
                .child(option_row(
                    "Restart playlist",
                    "Reset the playlist and start from the top (ordered) or with a fresh shuffle bag.",
                    st.default_on_enter == OnEnter::Restart,
                )),
        )
        .child(note_card(
            k,
            p,
            "Shuffle, Ordered and Pause",
            "Shuffle draws from a per-playlist bag: every item plays once per cycle, and when the bag refills the track that just played is kept out of the first slot so it never repeats across the cycle boundary (unless it is the only item). Ordered follows the list order and wraps from the last track to the first. Switching mode keeps the current track playing. A paused playlist stays paused \u{2014} and silent \u{2014} every time its scene returns, until you unpause it.",
        ))
}

// ---------------------------------------------------------------------------------------------
// YouTube
// ---------------------------------------------------------------------------------------------

fn tab_youtube(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) -> El {
    let _ = layer;
    col()
        .key("settings-youtube")
        .w_full()
        .gap(14.0)
        .child(text("YouTube (yt-dlp)").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("youtube-path-card")
                .child(section_title(
                    k,
                    p,
                    "yt-dlp executable",
                    "Leave empty to look for yt-dlp.exe beside the app first and then on PATH; or enter an explicit path.",
                ))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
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
        .child(note_card(
            k,
            p,
            "Why yt-dlp is needed",
            "YouTube tracks are resolved with the external yt-dlp tool: single video URLs become one track; playlist URLs are expanded into one track per video (up to 300, duplicates skipped). Playback asks yt-dlp for a fresh direct audio URL and streams the AAC/MP4 audio with Range requests \u{2014} nothing is downloaded in full. Local files never use yt-dlp. Resolving runs on background worker threads; progress appears in the status bar.",
        ))
}

// ---------------------------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------------------------

fn tab_appearance(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let st = &s.snap().settings;
    let mut swatches = row()
        .key("theme-swatches")
        .w_full()
        .gap(10.0)
        .flex_wrap()
        .items_start();
    for (id, label) in THEMES {
        let tp = theme::palette(id);
        let active = s.theme_name == id;
        let preview = row()
            .w_full()
            .h(40.0)
            .px(6.0)
            .gap(4.0)
            .center_y()
            .radius(6.0)
            .fill(tp.bg)
            .border(1.0, tp.border_soft)
            .child(
                el().w(22.0)
                    .h(16.0)
                    .radius(3.0)
                    .fill(tp.panel)
                    .border(1.0, tp.border_soft),
            )
            .child(el().w(22.0).h(16.0).radius(3.0).fill(tp.card))
            .child(el().grow(1.0))
            .child(dot(tp.accent, 9.0))
            .child(dot(tp.purple, 9.0))
            .child(dot(tp.amber, 9.0))
            .child(dot(tp.red, 9.0));
        let name: &'static str = id;
        swatches = swatches.child(
            col()
                .key(format!("theme-card-{id}"))
                .role("button")
                .label(format!("Theme {label}"))
                .a11y_selected(active)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w(152.0)
                .gap(6.0)
                .padding(8.0)
                .radius(9.0)
                .fill(if active { tp.bg } else { p.card })
                .border(
                    if active { 2.0 } else { 1.0 },
                    if active { p.accent } else { p.border_soft },
                )
                .hover(p.hover())
                .press(p.press())
                .on_press(move |s: &mut AppState| choose_theme(s, name))
                .child(preview)
                .child(
                    row()
                        .w_full()
                        .gap(4.0)
                        .center_y()
                        .child(
                            text(label.to_string())
                                .font(k.ty.ui_medium)
                                .color(if active { p.text } else { p.muted })
                                .grow(1.0),
                        )
                        .child(if active {
                            icon(&widgets::CHECK, 13.0).color(p.accent)
                        } else {
                            el()
                        }),
                )
                .child(text(id.to_string()).font(k.ty.small).color(p.faint)),
        );
    }

    let minimize_to_tray = st.minimize_to_tray;
    let start_minimized = st.start_minimized;

    col()
        .key("settings-appearance")
        .w_full()
        .gap(14.0)
        .child(text("Appearance").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("appearance-theme-card")
                .child(section_title(
                    k,
                    p,
                    "Theme",
                    "Five SoundDeck palettes. The choice is saved in settings and applies to every screen immediately.",
                ))
                .child(swatches),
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
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(
                            col()
                                .grow(1.0)
                                .gap(1.0)
                                .child(
                                    text("Minimize to tray when closing")
                                        .font(k.ty.ui_medium)
                                        .color(p.text),
                                )
                                .child(
                                    text("Closing the window keeps playback and scene following alive in the tray. Use File \u{2192} Exit to quit.")
                                        .font(k.ty.small)
                                        .color(p.muted)
                                        .wrap(),
                                ),
                        )
                        .child(
                            Switch::new(minimize_to_tray)
                                .label("Minimize to tray when closing")
                                .hide_label()
                                .on_toggle(move |s: &mut AppState| {
                                    let next = !minimize_to_tray;
                                    s.update_settings(move |st| st.minimize_to_tray = next);
                                })
                                .build(k)
                                .key("set-minimize-to-tray"),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(
                            col()
                                .grow(1.0)
                                .gap(1.0)
                                .child(text("Start minimized").font(k.ty.ui_medium).color(p.text))
                                .child(
                                    text("Launch hidden in the tray (start with Windows is configured on the shortcut or startup folder).")
                                        .font(k.ty.small)
                                        .color(p.muted)
                                        .wrap(),
                                ),
                        )
                        .child(
                            Switch::new(start_minimized)
                                .label("Start minimized")
                                .hide_label()
                                .on_toggle(move |s: &mut AppState| {
                                    let next = !start_minimized;
                                    s.update_settings(move |st| st.start_minimized = next);
                                })
                                .build(k)
                                .key("set-start-minimized"),
                        ),
                ),
        )
}

// ---------------------------------------------------------------------------------------------
// About
// ---------------------------------------------------------------------------------------------

fn tab_about(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let _ = s;
    let version = env!("CARGO_PKG_VERSION");
    let repo = "https://github.com/Mantuoum/ObsMusicManager";

    let link_row = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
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

    col()
        .key("settings-about")
        .w_full()
        .gap(14.0)
        .child(text("About").font(heading_style(k)).color(p.text))
        .child(
            card(p)
                .key("about-app-card")
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(icon(&widgets::MUSIC, 22.0).color(p.accent))
                        .child(
                            col()
                                .gap(1.0)
                                .child(text("Obs Music Manager").font(k.ty.ui_medium).color(p.text))
                                .child(
                                    text(format!("Version {version} \u{00b7} inspired by SoundDeck"))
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
        .child(
            card(p)
                .key("about-credits-card")
                .child(section_title(
                    k,
                    p,
                    "Credits & open-source components",
                    "Obs Music Manager is MIT-licensed. It builds on these projects:",
                ))
                .child(
                    text("Rune + rune-kit (MIT) \u{00b7} Symphonia (MPL-2.0) \u{00b7} windows-rs (MIT/Apache-2.0) \u{00b7} tungstenite (MIT/Apache-2.0) \u{00b7} ureq (MIT/Apache-2.0) \u{00b7} serde / serde_json (MIT/Apache-2.0) \u{00b7} crossbeam-channel (MIT/Apache-2.0) \u{00b7} sha1 (MIT/Apache-2.0) \u{00b7} sha2 (MIT/Apache-2.0) \u{00b7} base64 (MIT/Apache-2.0).")
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap(),
                )
                .child(
                    text("External tools: yt-dlp (Unlicense), VB-Audio Virtual Cable (donationware), OBS Studio (GPL-2.0). Full notices ship in THIRD_PARTY_NOTICES.md.")
                        .font(k.ty.small)
                        .color(p.muted)
                        .wrap(),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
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
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| {
                        s.settings_tab = SettingsTab::Obs;
                        super::sync_drafts(s);
                    })
                        .build(k)
                        .key("about-open-obs"),
                ),
        )
        .child(
            text("Settings are stored in config/settings.json beside the executable. Palette tokens follow SoundDeck\u{2019}s themes (graphite, macchiato, mocha, frappe, latte).")
                .font(k.ty.small)
                .color(p.faint)
                .wrap()
                .align(Align::Start),
        )
}

#[allow(dead_code)]
fn unused_settings(_: &Settings) {}
