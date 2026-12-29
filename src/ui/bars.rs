//! Transport bar, status bar and the log dialog.

use rune::{col, el, icon, row, text, Cursor, El, Tx};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButtonVariant, Kit, SegmentedControl,
    SegmentedLook, Slider, Spinner, State,
};

use super::theme::{Heights, Pal, Radius, Space, Widths};
use super::widgets::{self, *};
use super::{
    active_playlist_id_excluding, playlist_by_id, playlist_for_scene, playlist_is_excluded,
    scene_is_excluded, sync_drafts, AppState, Screen, ScrubOverride, SettingsTab,
};
use crate::api::{
    AudioRoute, Command, LogLine, PlayState, PlaybackMode, PluginInstallState, PluginLinkState,
    PluginLinkView,
};

/// Tone of the compact plugin-link chip on the main screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChipTone {
    Warn,
    Error,
}

/// Compact main-screen warning when the OBS plugin route has no healthy audio flow.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PluginLinkChip {
    label: &'static str,
    tone: ChipTone,
    tooltip: String,
}

/// Actionable chip label while the plugin link is listening (no handshake yet), derived from
/// what the app already knows about the plugin install state.
fn waiting_chip_label(install: PluginInstallState) -> &'static str {
    match install {
        PluginInstallState::Missing => "OBS plugin not installed \u{2014} click to install",
        PluginInstallState::NoHandshake => "Restart OBS to load the plugin",
        PluginInstallState::UnsupportedObs => "OBS 33+ needed for plugin \u{2014} use VB-Cable",
        _ => "Plugin link: waiting",
    }
}

/// Compact status-bar suffix for the same waiting state.
fn waiting_status_suffix(install: PluginInstallState) -> &'static str {
    match install {
        PluginInstallState::Missing => "OBS plugin not installed \u{2014} install in Settings",
        PluginInstallState::NoHandshake => "restart OBS to load the plugin",
        PluginInstallState::UnsupportedObs => "OBS 33+ needed for plugin \u{2014} use VB-Cable",
        _ => "plugin link waiting",
    }
}

/// Tooltip fallback while the plugin link is listening (the click instruction is appended once).
fn waiting_tooltip(install: PluginInstallState) -> &'static str {
    match install {
        PluginInstallState::Missing => "Install the bundled OBS plugin.",
        PluginInstallState::NoHandshake => {
            "OBS is running without the plugin loaded \u{2014} restart OBS."
        }
        PluginInstallState::UnsupportedObs => {
            "The plugin needs OBS 33 or newer; VB-Cable works with OBS 28+."
        }
        _ => "Waiting for the OBS source plugin.",
    }
}

/// Show the plugin-link chip only on the OBS plugin route when the link is not connected
/// (waiting / incompatible / error). A connected link stays hidden regardless of playback.
fn plugin_link_chip(
    route: AudioRoute,
    link: &PluginLinkView,
    install: PluginInstallState,
) -> Option<PluginLinkChip> {
    if route != AudioRoute::ObsPlugin {
        return None;
    }
    let tooltip = |fallback: &str| -> String {
        match link
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            Some(detail) if detail.to_ascii_lowercase().contains("open settings") => {
                detail.to_string()
            }
            Some(detail) => {
                format!("{detail}\nClick or press Enter to open Settings \u{2192} OBS")
            }
            None => format!("{fallback} Click or press Enter to open Settings \u{2192} OBS."),
        }
    };
    match link.state {
        PluginLinkState::Listening => Some(PluginLinkChip {
            label: waiting_chip_label(install),
            tone: ChipTone::Warn,
            tooltip: tooltip(waiting_tooltip(install)),
        }),
        PluginLinkState::Incompatible => Some(PluginLinkChip {
            label: "Plugin link: incompatible",
            tone: ChipTone::Error,
            tooltip: tooltip("Plugin link incompatible \u{2014} update the app."),
        }),
        PluginLinkState::Error => Some(PluginLinkChip {
            label: "Plugin link: error",
            tone: ChipTone::Error,
            tooltip: tooltip("Plugin link error."),
        }),
        PluginLinkState::Connected => None,
    }
}

/// Status-bar audio label for the active route; on the OBS plugin route it appends the broken
/// link state, and stays plain `Audio: <sink>` when the plugin link is connected.
fn audio_status_label(
    route: AudioRoute,
    state: PluginLinkState,
    install: PluginInstallState,
    base_dev: &str,
) -> String {
    if route == AudioRoute::ObsPlugin {
        match state {
            PluginLinkState::Connected => format!("Audio: {base_dev}"),
            PluginLinkState::Listening => {
                format!(
                    "Audio: {base_dev} \u{00b7} {}",
                    waiting_status_suffix(install)
                )
            }
            PluginLinkState::Incompatible => {
                format!("Audio: {base_dev} \u{00b7} plugin link incompatible")
            }
            PluginLinkState::Error => format!("Audio: {base_dev} \u{00b7} plugin link error"),
        }
    } else {
        format!("Audio: {base_dev}")
    }
}

/// Jump to Settings → OBS from a main-screen chip, error action or status button.
fn open_settings_obs(s: &mut AppState) {
    s.open_menu = None;
    s.open_select = None;
    s.screen = Screen::Settings;
    s.settings_tab = SettingsTab::Obs;
    sync_drafts(s);
}

/// Full-width transport bar below the dock workspace.
///
/// Two rows: a full-width seek/progress row on top, then a three-column row with now-playing
/// on the left, previous / play / stop / next exactly centered (left and right columns share
/// equal `grow(1.0)` flex), and mode + volume on the right.
pub fn transport(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let pb = &snap.playback;
    let settings = s.settings();

    let active_id = active_playlist_id_excluding(snap, &settings.source_excluded_scenes);
    let active_pl = active_id.and_then(|id| playlist_by_id(snap, id));
    let has_live = active_id.is_some();

    let nothing = pb.title.is_empty() || pb.state == PlayState::Stopped;
    let title = if nothing {
        "Nothing playing".to_string()
    } else {
        pb.title.clone()
    };

    // The playlist actually producing audio right now (stopped playback has none, even if the
    // live scene still resolves to a playlist). An excluded scene's playlist never counts.
    let playing_pl = if nothing {
        None
    } else {
        pb.playlist_id
            .and_then(|id| playlist_by_id(snap, id))
            .or_else(|| {
                pb.scene
                    .as_deref()
                    .and_then(|sc| playlist_for_scene(snap, Some(sc)))
            })
            .filter(|pl| !playlist_is_excluded(settings, pl))
    };
    // Never surface an excluded scene name in now-playing, even if playback state lags.
    let visible_pb_scene = pb
        .scene
        .as_deref()
        .filter(|scene| !scene_is_excluded(settings, scene));
    // Label the scene so the subtitle never reads like what is currently playing.
    let subtitle = match visible_pb_scene {
        Some(scene) => {
            let mut parts = vec![format!("Scene: {scene}")];
            // The core keeps one playlist per scene, named after the scene; only name a playlist
            // when it somehow differs from the scene.
            if let Some(pl) = playing_pl {
                if pl.name.as_str() != scene {
                    parts.push(format!("Playlist: {}", pl.name));
                }
            }
            parts.join(" \u{00b7} ")
        }
        None => match playing_pl {
            Some(pl) => format!("Playlist: {}", pl.name),
            None => "No active scene playlist".to_string(),
        },
    };

    let mut title_row = row()
        .key("now-playing-title-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .center_y()
        .child(
            text(title.clone())
                .key("now-playing-title")
                .font(k.ty.ui_medium)
                .color(if nothing { p.muted } else { p.text })
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(title),
        );
    if let Some(chip) = plugin_link_chip(
        snap.settings.audio_route,
        &snap.plugin_link,
        snap.plugin_install.state,
    ) {
        let (ink, fill, border) = match chip.tone {
            ChipTone::Warn => (p.amber_text(), p.amber.alpha(0.16), p.amber.alpha(0.55)),
            ChipTone::Error => (p.red_text(), p.red.alpha(0.16), p.red.alpha(0.55)),
        };
        let link_chip = row()
            .key("plugin-link-chip")
            .role("button")
            .label(format!("{}. Open Settings \u{2192} OBS.", chip.label))
            .shrink()
            .gap(Space::XS)
            .px(Space::MD)
            .h(Heights::BUTTON_SM)
            .center()
            .radius(Radius::SM)
            .fill(fill)
            .border(1.0, border)
            .hover(p.hover())
            .press(p.press())
            .cursor(Cursor::Pointer)
            .focusable(true)
            .help(chip.tooltip)
            .on_press(|s: &mut AppState| open_settings_obs(s))
            .child(icon(&widgets::WARNING, 11.0).color(ink))
            .child(text(chip.label).font(k.ty.small_medium).color(ink).nowrap());
        title_row = title_row.child(widgets::key_activate(
            link_chip,
            |s: &mut AppState, _tx: &mut Tx| open_settings_obs(s),
        ));
    }
    if let Some(err) = &pb.last_error {
        let error_chip = row()
            .key("transport-error")
            .role("button")
            .label(format!("Playback error: {err}. Open the log."))
            .shrink()
            .gap(Space::XS)
            .px(Space::SM)
            .h(Space::XL)
            .center()
            .radius(Radius::SM)
            .fill(p.red.alpha(0.16))
            .border(1.0, p.red.alpha(0.55))
            .hover(p.hover())
            .press(p.press())
            .cursor(Cursor::Pointer)
            .focusable(true)
            .help(format!("{err}\nClick or press Enter to open the log"))
            .on_press(|s: &mut AppState| s.log_open = true)
            .child(icon(&widgets::WARNING, 11.0).color(p.red_text()))
            .child(
                text("Playback error")
                    .font(k.ty.small_medium)
                    .color(p.red_text())
                    .nowrap(),
            );
        title_row = title_row.child(widgets::key_activate(
            error_chip,
            |s: &mut AppState, _tx: &mut Tx| s.log_open = true,
        ));
    }

    let now_playing = col()
        .key("now-playing")
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::XXS)
        .child(title_row)
        .child(
            text(subtitle.clone())
                .key("now-playing-sub")
                .font(k.ty.small)
                .color(p.muted)
                .truncate()
                .help(subtitle),
        );

    // Row 1: seek / progress (idle when nothing is playing).
    let duration = if nothing {
        None
    } else {
        pb.duration_ms.filter(|d| *d > 0)
    };
    let scrub_target = s
        .scrub_override
        .filter(|sc| sc.track_id == pb.track_id)
        .map(|sc| sc.target_ms);
    let pos_ms = if nothing {
        0
    } else {
        scrub_target.unwrap_or(pb.position_ms)
    };
    let elapsed_text = match duration {
        Some(d) => format_ms(pos_ms.min(d)),
        None => format_ms(pos_ms),
    };
    let total_text = match duration {
        Some(d) => format_ms(d),
        None => "--:--".to_string(),
    };
    let seek_slider: El = match duration {
        Some(dur) => {
            let pos_secs = (pos_ms.min(dur) as f32) / 1000.0;
            let dur_secs = (dur as f32) / 1000.0;
            let key = format!("seek-{}", pb.track_id.unwrap_or(0));
            Slider::new(key, pos_secs)
                .range(0.0..=dur_secs.max(0.1))
                .knobless()
                .label("Playback position")
                .hide_label()
                .fill()
                .on_change(|s: &mut AppState, v, done| {
                    let ms = (v.max(0.0) * 1000.0).round() as u64;
                    s.scrub_override = Some(ScrubOverride {
                        track_id: s.snap().playback.track_id,
                        target_ms: ms,
                    });
                    if done {
                        s.send(Command::Seek { position_ms: ms });
                    }
                })
                .build(k)
                .grow(1.0)
                .min_w(0.0)
        }
        None => row()
            .key("seek-inert")
            .grow(1.0)
            .min_w(0.0)
            .h(Space::XL)
            .center_y()
            .child(
                el().w_full()
                    .h(Space::SM)
                    .radius(Radius::SM)
                    .fill(p.card_hover),
            ),
    };
    let seek_row = row()
        .key("seek")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .child(
            row().w(Widths::TIME_LABEL).justify_end().center_y().child(
                text(elapsed_text)
                    .key("elapsed")
                    .font(k.ty.small)
                    .color(p.muted)
                    .nowrap(),
            ),
        )
        .child(seek_slider)
        .child(
            row().w(Widths::TIME_LABEL).center_y().child(
                text(total_text)
                    .key("duration")
                    .font(k.ty.small)
                    .color(p.muted)
                    .nowrap(),
            ),
        );

    // Row 2: controls.
    let mode_enabled = active_pl.is_some();
    let mode = active_pl.map(|pl| pl.mode).unwrap_or(PlaybackMode::Shuffle);
    let mode_idx = if mode == PlaybackMode::Ordered { 1 } else { 0 };
    let mode_selected = if mode_enabled { Some(mode_idx) } else { None };
    let mode_pick_id = active_id;
    // Selected segment: accent fill with a high-contrast ink (dark blue on light themes so
    // latte stays readable; bg ink on dark themes). Unselected/hovered inks stay legible on the
    // recessed track.
    let mode_fill = if p.light { p.accent_text() } else { p.accent };
    let mode_ink = p.bg;
    let mode_look = SegmentedLook {
        track_fill: p.panel_deep,
        track_border_width: 0.0,
        track_border_color: p.border,
        indicator_fill: mode_fill,
        indicator_border_width: 0.0,
        indicator_border_color: mode_fill,
        active_ink: p.text,
        inactive_ink: p.muted,
        flat: true,
    };
    let mut mode_builder = SegmentedControl::new(&["Shuffle", "Ordered"], mode_selected)
        .label("Playlist mode")
        .look(mode_look)
        .fit()
        .segment_active_tint(0, mode_fill, mode_ink)
        .segment_active_tint(1, mode_fill, mode_ink);
    if mode_enabled {
        mode_builder = mode_builder.on_pick(move |s: &mut AppState, i, _| {
            if let Some(id) = mode_pick_id {
                let mode = if i == 1 {
                    PlaybackMode::Ordered
                } else {
                    PlaybackMode::Shuffle
                };
                s.send(Command::SetPlaylistMode { id, mode });
            }
        });
    } else {
        // Offline / no active playlist: visibly disabled and non-interactive (no selected
        // segment, dimmed segments, aria-disabled).
        mode_builder = mode_builder
            .aria_disabled(true)
            .segment_state(0, State::Disabled)
            .segment_state(1, State::Disabled);
    }
    let mode_seg = mode_builder.build(k).key("transport-mode");

    let playing = pb.state == PlayState::Playing;
    let (play_icon, play_label) = if playing {
        (&widgets::PAUSE, "Pause")
    } else {
        (&widgets::PLAY, "Play")
    };
    // Play cannot start an empty playlist; Pause stays available while a track is active (even
    // if its playlist was emptied).
    let has_items = active_pl.is_some_and(|pl| !pl.items.is_empty());
    let play_enabled = has_live && (has_items || pb.state != PlayState::Stopped);
    let play_help = if has_live && !has_items && pb.state == PlayState::Stopped {
        "Playlist is empty \u{2014} add tracks first".to_string()
    } else {
        format!("{play_label} (shortcuts are configurable in File \u{2192} Keyboard shortcuts)")
    };
    let play_btn = transport_icon_btn(play_icon, play_label)
        .help(play_help)
        .variant(IconButtonVariant::Contrast)
        .disabled(!play_enabled)
        .on_press(|s: &mut AppState| s.send(Command::TogglePause))
        .build(k)
        .key("transport-play");

    let buttons = row()
        .key("transport-buttons")
        .shrink()
        .gap(Space::SM)
        .center_y()
        .child(
            transport_icon_btn(&widgets::PREV, "Previous track")
                .disabled(!has_live)
                .on_press(|s: &mut AppState| s.send(Command::Prev))
                .build(k)
                .key("transport-prev"),
        )
        .child(play_btn)
        .child(
            transport_icon_btn(&widgets::STOP, "Stop")
                .disabled(!has_live)
                .on_press(|s: &mut AppState| s.send(Command::Stop))
                .build(k)
                .key("transport-stop"),
        )
        .child(
            transport_icon_btn(&widgets::NEXT, "Next track")
                .disabled(!has_live)
                .on_press(|s: &mut AppState| s.send(Command::Next))
                .build(k)
                .key("transport-next"),
        );

    let vol = s.volume_drag.unwrap_or(s.settings().volume).clamp(0.0, 1.0);
    let vol_slider = Slider::new("volume", vol)
        .range(0.0..=1.0)
        .label("Volume")
        .hide_label()
        .width(Widths::SLIDER_VOLUME)
        .on_change(|s: &mut AppState, v, done| {
            let v = v.clamp(0.0, 1.0);
            s.volume_drag = Some(v);
            s.set_volume(v);
            if done {
                s.volume_drag = Some(v);
            }
        })
        .build(k)
        .key("volume-slider");
    let volume = row()
        .key("volume")
        .gap(Space::SM)
        .center_y()
        .child(icon(&widgets::VOLUME, 14.0).color(p.muted))
        .child(vol_slider)
        .child(
            text(format!("{:.0}%", vol * 100.0))
                .key("volume-label")
                .font(k.ty.small)
                .color(p.muted)
                .w(Widths::VOLUME_LABEL),
        );

    let controls = row()
        .key("transport-controls")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::LG)
        .center_y()
        .child(now_playing)
        .child(buttons)
        .child(
            row()
                .key("transport-right")
                .grow(1.0)
                .min_w(0.0)
                .justify_end()
                .center_y()
                .gap(Space::MD)
                .child(mode_seg)
                .child(volume),
        );

    col()
        .key("transport-bar")
        .w_full()
        .h(Heights::TRANSPORT)
        .px(Space::LG)
        .py(Space::SM)
        .gap(Space::XS)
        .fill(p.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(seek_row)
        .child(controls)
}

/// Thin status bar at the bottom of the main screen.
pub fn status(s: &AppState, k: &Kit, p: &Pal) -> El {
    let snap = s.snap();
    let obs = &snap.obs;
    let audio = &snap.audio;

    let mut bar = row()
        .key("status-bar")
        .w_full()
        .h(Heights::STATUS)
        .px(Space::MD)
        .gap(Space::LG)
        .center_y()
        .fill(p.panel_deep)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft);

    // OBS connection
    let obs_text = if obs.connected {
        if obs.version.is_empty() {
            "OBS connected".to_string()
        } else {
            // `obs.version` is the obs-websocket protocol version, not the OBS Studio version.
            format!("OBS connected \u{00b7} WebSocket {}", obs.version)
        }
    } else {
        "OBS offline".to_string()
    };
    let mut obs_row = row()
        .key("status-obs")
        .gap(Space::SM)
        .center_y()
        .child(dot(if obs.connected { p.accent } else { p.red }, 8.0))
        .child(
            text(obs_text.clone())
                .font(k.ty.small)
                .color(if obs.connected { p.muted } else { p.red_text() })
                .nowrap(),
        );
    if let Some(err) = &obs.error {
        obs_row = obs_row.help(err.clone());
    }
    bar = bar.child(obs_row);

    // Current scene
    let scene_text = match (&obs.current_scene, obs.connected) {
        (Some(scene), true) => format!("Scene: {scene}"),
        _ => "No scene".to_string(),
    };
    bar = bar.child(
        text(scene_text.clone())
            .key("status-scene")
            .font(k.ty.small)
            .color(p.muted)
            .nowrap(),
    );

    // Output device / active sink. On the OBS plugin route the status reflects the live plugin
    // link state (waiting / incompatible / error); a connected link shows the plain sink name.
    let base_dev = if audio.device_name.is_empty() {
        "default".to_string()
    } else {
        audio.device_name.clone()
    };
    let link = &snap.plugin_link;
    let (audio_dot, dev_text, dev_color, dev_help) =
        if snap.settings.audio_route == AudioRoute::ObsPlugin {
            let link_detail = |fallback: &str| -> String {
                link.detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| fallback.to_string())
            };
            let (dot_color, color, fallback) = match link.state {
                PluginLinkState::Connected => {
                    (p.accent, p.muted, "OBS source plugin (direct) connected")
                }
                PluginLinkState::Listening => {
                    (p.amber, p.amber_text(), "Waiting for the OBS source plugin")
                }
                PluginLinkState::Incompatible => (
                    p.red,
                    p.red_text(),
                    "Plugin protocol incompatible \u{2014} update the app",
                ),
                PluginLinkState::Error => (p.red, p.red_text(), "Plugin link error"),
            };
            (
                dot_color,
                audio_status_label(
                    snap.settings.audio_route,
                    link.state,
                    snap.plugin_install.state,
                    &base_dev,
                ),
                color,
                link_detail(fallback),
            )
        } else {
            let text = format!("Audio: {base_dev}");
            (
                if audio.device_ok { p.accent } else { p.amber },
                text.clone(),
                p.muted,
                text,
            )
        };
    bar = bar.child(
        row()
            .key("status-audio")
            .gap(Space::SM)
            .center_y()
            .help(dev_help.clone())
            .child(dot(audio_dot, 6.0))
            .child(
                text(dev_text.clone())
                    .key("status-audio-text")
                    .font(k.ty.small)
                    .color(dev_color)
                    .nowrap()
                    .help(dev_help),
            ),
    );

    if let Some(msg) = &audio.message {
        bar = bar.child(
            text(msg.clone())
                .key("status-audio-message")
                .font(k.ty.small)
                .color(p.amber_text())
                .truncate()
                .help(msg.clone()),
        );
    }

    for job in &snap.jobs {
        bar = bar.child(
            row()
                .key(format!("job-{}", job.id))
                .shrink()
                .min_w(0.0)
                .gap(Space::SM)
                .center_y()
                .child(Spinner::new().size(12.0).color(p.accent).build(k))
                .child(
                    text(job.label.clone())
                        .font(k.ty.small)
                        .color(p.muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }

    let last_log = last_log_ticker(&snap.logs);
    bar = bar.child(
        el().key("status-log-wrap")
            .grow(1.0)
            .min_w(Widths::STATUS_LOG)
            .child(
                text(last_log.clone())
                    .key("status-log")
                    .font(k.ty.small)
                    .color(p.faint)
                    .truncate()
                    .help(last_log),
            ),
    );

    bar = bar
        .child(
            Button::new("Log")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Show the log")
                .on_press(|s: &mut AppState| s.log_open = true)
                .build(k)
                .key("open-log"),
        )
        .child(
            Button::new("Settings")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .icon(&widgets::GEAR)
                .on_press(|s: &mut AppState| open_settings_obs(s))
                .build(k)
                .key("open-settings"),
        );
    bar
}

/// Status-bar ticker text for the newest log line: omits the internal `info` level label and
/// gives warning/error/debug lines readable prefixes instead of raw lowercase keys.
fn last_log_ticker(logs: &[LogLine]) -> String {
    match logs.last() {
        None => "No log lines yet".to_string(),
        Some(line) => format!("Last log: {}", friendly_log_line(line)),
    }
}

fn friendly_log_line(line: &LogLine) -> String {
    let level = line.level.trim().to_ascii_lowercase();
    match level.as_str() {
        "warn" | "warning" => format!("Warning: {}", line.text),
        "error" | "err" => format!("Error: {}", line.text),
        "debug" | "trace" => format!("Debug: {}", line.text),
        _ => line.text.clone(),
    }
}

/// Modal overlay listing the most recent log lines from the snapshot.
pub fn log_dialog(s: &AppState, k: &Kit, p: &Pal, layer: &mut Vec<El>) {
    let snap = s.snap();
    let start = snap.logs.len().saturating_sub(200);
    let lines: Vec<&LogLine> = snap.logs[start..].iter().collect();
    let mut list = col().key("log-lines").w_full().gap(Space::XS);
    if lines.is_empty() {
        list = list.child(text("No log lines yet.").font(k.ty.small).color(p.muted));
    }
    for (i, line) in lines.iter().enumerate() {
        let level = line.level.to_ascii_lowercase();
        let ink = match level.as_str() {
            "error" | "err" => p.red_text(),
            "warn" | "warning" => p.amber_text(),
            "info" => p.text,
            _ => p.muted,
        };
        list = list.child(
            row()
                .key(format!("log-{i}"))
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .items_start()
                .child(
                    text(line.level.to_ascii_uppercase())
                        .key("lvl")
                        .font(k.ty.mono)
                        .color(p.faint)
                        .w(Widths::STATUS_LOG)
                        .nowrap(),
                )
                .child(
                    text(line.text.clone())
                        .key("msg")
                        .font(k.ty.mono)
                        .color(ink)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    let footer = row()
        .w_full()
        .padding(Space::LG)
        .gap(Space::MD)
        .justify_end()
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| s.log_open = false)
                .build(k),
        );
    Dialog::new("log-dialog", "Log")
        .description(format!(
            "Last {} (newest at the bottom)",
            widgets::plural(lines.len(), "log line")
        ))
        .width(Widths::DIALOG_LOG_W)
        .height(Heights::DIALOG_LOG_H)
        .body_padded(true)
        .body_scrollable(true)
        .open(true)
        .on_close(|s: &mut AppState| s.log_open = false)
        .footer(footer)
        .child(list)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: &str, text: &str) -> LogLine {
        LogLine {
            level: level.into(),
            text: text.into(),
        }
    }

    #[test]
    fn plugin_link_chip_only_warns_when_route_plugin_and_not_connected() {
        let mut link = PluginLinkView {
            state: PluginLinkState::Listening,
            ..Default::default()
        };
        let ready = PluginInstallState::Current;
        assert!(plugin_link_chip(AudioRoute::Cable, &link, ready).is_none());
        let chip = plugin_link_chip(AudioRoute::ObsPlugin, &link, ready).unwrap();
        assert_eq!(chip.label, "Plugin link: waiting");
        assert_eq!(chip.tone, ChipTone::Warn);
        assert_eq!(
            chip.tooltip
                .to_ascii_lowercase()
                .matches("open settings")
                .count(),
            1
        );

        // Listening is state-aware: the chip names the actual blocker when the app knows it.
        let missing =
            plugin_link_chip(AudioRoute::ObsPlugin, &link, PluginInstallState::Missing).unwrap();
        assert_eq!(
            missing.label,
            "OBS plugin not installed \u{2014} click to install"
        );
        let no_handshake = plugin_link_chip(
            AudioRoute::ObsPlugin,
            &link,
            PluginInstallState::NoHandshake,
        )
        .unwrap();
        assert_eq!(no_handshake.label, "Restart OBS to load the plugin");
        let unsupported = plugin_link_chip(
            AudioRoute::ObsPlugin,
            &link,
            PluginInstallState::UnsupportedObs,
        )
        .unwrap();
        assert_eq!(
            unsupported.label,
            "OBS 33+ needed for plugin \u{2014} use VB-Cable"
        );
        assert!(unsupported.tooltip.contains("OBS 33 or newer"));
        // Unknown/other install states keep the neutral waiting label.
        for state in [
            PluginInstallState::Idle,
            PluginInstallState::Working,
            PluginInstallState::Outdated,
            PluginInstallState::Error,
        ] {
            assert_eq!(
                plugin_link_chip(AudioRoute::ObsPlugin, &link, state)
                    .unwrap()
                    .label,
                "Plugin link: waiting",
                "{state:?}"
            );
        }

        link.state = PluginLinkState::Incompatible;
        let chip = plugin_link_chip(AudioRoute::ObsPlugin, &link, ready).unwrap();
        assert_eq!(chip.label, "Plugin link: incompatible");
        assert_eq!(chip.tone, ChipTone::Error);
        assert!(!chip.tooltip.contains("protocol"));

        link.state = PluginLinkState::Error;
        link.detail = Some("pipe lost".into());
        let chip = plugin_link_chip(AudioRoute::ObsPlugin, &link, ready).unwrap();
        assert_eq!(chip.label, "Plugin link: error");
        assert_eq!(chip.tone, ChipTone::Error);
        assert!(chip.tooltip.contains("pipe lost"));
        assert_eq!(
            chip.tooltip
                .to_ascii_lowercase()
                .matches("open settings")
                .count(),
            1
        );
        // A detail that already mentions Settings does not get a second instruction appended.
        link.detail = Some("Link lost. Open Settings \u{2192} OBS to reconnect.".into());
        let chip = plugin_link_chip(AudioRoute::ObsPlugin, &link, ready).unwrap();
        assert_eq!(
            chip.tooltip
                .to_ascii_lowercase()
                .matches("open settings")
                .count(),
            1
        );

        // Connected is always hidden — the app cannot detect real audio flow from its echo, so
        // stats/playback state never drives the chip.
        link.state = PluginLinkState::Connected;
        link.detail = None;
        link.stats = None;
        assert!(plugin_link_chip(AudioRoute::ObsPlugin, &link, ready).is_none());
        link.stats = Some(crate::api::PluginStats {
            streaming: true,
            route: AudioRoute::ObsPlugin,
            ..Default::default()
        });
        assert!(plugin_link_chip(AudioRoute::ObsPlugin, &link, ready).is_none());
        link.stats = Some(crate::api::PluginStats {
            streaming: false,
            route: AudioRoute::ObsPlugin,
            ..Default::default()
        });
        assert!(plugin_link_chip(AudioRoute::ObsPlugin, &link, ready).is_none());

        // Status-bar label is healthy (plain sink) when connected and appends the broken link
        // state otherwise; the cable route never shows plugin-link suffixes.
        let base = "OBS source plugin (direct)";
        let connected = audio_status_label(
            AudioRoute::ObsPlugin,
            PluginLinkState::Connected,
            ready,
            base,
        );
        assert_eq!(connected, "Audio: OBS source plugin (direct)");
        assert!(!connected.contains("idle"));
        assert_eq!(
            audio_status_label(
                AudioRoute::ObsPlugin,
                PluginLinkState::Listening,
                ready,
                base
            ),
            "Audio: OBS source plugin (direct) \u{00b7} plugin link waiting"
        );
        assert_eq!(
            audio_status_label(
                AudioRoute::ObsPlugin,
                PluginLinkState::Listening,
                PluginInstallState::Missing,
                base
            ),
            "Audio: OBS source plugin (direct) \u{00b7} OBS plugin not installed \u{2014} install in Settings"
        );
        assert_eq!(
            audio_status_label(
                AudioRoute::ObsPlugin,
                PluginLinkState::Listening,
                PluginInstallState::NoHandshake,
                base
            ),
            "Audio: OBS source plugin (direct) \u{00b7} restart OBS to load the plugin"
        );
        assert_eq!(
            audio_status_label(AudioRoute::ObsPlugin, PluginLinkState::Error, ready, base),
            "Audio: OBS source plugin (direct) \u{00b7} plugin link error"
        );
        assert_eq!(
            audio_status_label(AudioRoute::Cable, PluginLinkState::Error, ready, "cable"),
            "Audio: cable"
        );
    }

    #[test]
    fn status_ticker_hides_internal_info_level_and_labels_warnings_and_errors() {
        assert_eq!(last_log_ticker(&[]), "No log lines yet");
        assert_eq!(
            last_log_ticker(&[line("info", "Playing: Neon Skyline")]),
            "Last log: Playing: Neon Skyline"
        );
        assert_eq!(
            last_log_ticker(&[
                line("info", "old"),
                line(
                    "warn",
                    "Waiting for OBS at 127.0.0.1:4455 (retrying\u{2026})"
                ),
            ]),
            "Last log: Warning: Waiting for OBS at 127.0.0.1:4455 (retrying\u{2026})"
        );
        assert_eq!(
            last_log_ticker(&[line("ERROR", "Could not connect")]),
            "Last log: Error: Could not connect"
        );
        assert_eq!(
            last_log_ticker(&[line("debug", "Resolve attempt 2")]),
            "Last log: Debug: Resolve attempt 2"
        );
        // Unknown levels never leak raw internal keys into the ticker.
        assert_eq!(
            last_log_ticker(&[line("custom", "hello")]),
            "Last log: hello"
        );
    }
}
