//! Transport bar, status bar and the log dialog.

use rune::{col, el, icon, row, text, Cursor, El, Tx};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButtonVariant, Kit, SegmentedControl,
    SegmentedLook, Slider, Spinner,
};

use super::theme::{Heights, Pal, Radius, Space, Widths};
use super::widgets::{self, *};
use super::{
    active_playlist_id, playlist_by_id, playlist_for_scene, sync_drafts, AppState, Screen,
    ScrubOverride, SettingsTab,
};
use crate::api::{Command, LogLine, PlayState, PlaybackMode};

/// Full-width transport bar below the dock workspace.
///
/// Two rows: a full-width seek/progress row on top, then a three-column row with now-playing
/// on the left, previous / play / stop / next exactly centered (left and right columns share
/// equal `grow(1.0)` flex), and mode + volume on the right.
pub fn transport(s: &AppState, k: &Kit, p: &Pal, _layer: &mut Vec<El>) -> El {
    let snap = s.snap();
    let pb = &snap.playback;

    let active_id = active_playlist_id(snap);
    let active_pl = active_id.and_then(|id| playlist_by_id(snap, id));
    let has_live = active_id.is_some();

    let nothing = pb.title.is_empty() || pb.state == PlayState::Stopped;
    let title = if nothing {
        "Nothing playing".to_string()
    } else {
        pb.title.clone()
    };

    // The playlist actually producing audio right now (stopped playback has none, even if the
    // live scene still resolves to a playlist).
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
    };
    // Label the scene so the subtitle never reads like what is currently playing.
    let subtitle = match &pb.scene {
        Some(scene) => {
            let mut parts = vec![format!("Scene: {scene}")];
            // The core keeps one playlist per scene, named after the scene; only name a playlist
            // when it somehow differs from the scene.
            if let Some(pl) = playing_pl {
                if &pl.name != scene {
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
    let mode = active_pl.map(|pl| pl.mode).unwrap_or(PlaybackMode::Shuffle);
    let mode_idx = if mode == PlaybackMode::Ordered { 1 } else { 0 };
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
    let mode_seg = SegmentedControl::new(&["Shuffle", "Ordered"], Some(mode_idx))
        .label("Playlist mode")
        .look(mode_look)
        .fit()
        .segment_active_tint(0, mode_fill, mode_ink)
        .segment_active_tint(1, mode_fill, mode_ink)
        .on_pick(move |s: &mut AppState, i, _| {
            if let Some(id) = mode_pick_id {
                let mode = if i == 1 {
                    PlaybackMode::Ordered
                } else {
                    PlaybackMode::Shuffle
                };
                s.send(Command::SetPlaylistMode { id, mode });
            }
        })
        .build(k)
        .key("transport-mode");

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

    let vol = s
        .volume_drag
        .unwrap_or(snap.settings.volume)
        .clamp(0.0, 1.0);
    let vol_slider = Slider::new("volume", vol)
        .range(0.0..=1.0)
        .label("Volume")
        .hide_label()
        .width(Widths::SLIDER_VOLUME)
        .on_change(|s: &mut AppState, v, done| {
            let v = v.clamp(0.0, 1.0);
            s.volume_drag = Some(v);
            s.send(Command::SetVolume(v));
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

    // Output device
    let dev_text = if audio.device_name.is_empty() {
        "Audio: default".to_string()
    } else {
        format!("Audio: {}", audio.device_name)
    };
    bar = bar.child(
        row()
            .key("status-audio")
            .gap(Space::SM)
            .center_y()
            .child(dot(if audio.device_ok { p.accent } else { p.amber }, 6.0))
            .child(
                text(dev_text.clone())
                    .font(k.ty.small)
                    .color(p.muted)
                    .nowrap()
                    .help(dev_text),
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

    let last_log = snap
        .logs
        .last()
        .map(|l| format!("Last log: {}: {}", l.level, l.text))
        .unwrap_or_else(|| "No log lines yet".to_string());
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
                .on_press(|s: &mut AppState| {
                    s.open_menu = None;
                    s.open_select = None;
                    s.screen = Screen::Settings;
                    s.settings_tab = SettingsTab::Obs;
                    sync_drafts(s);
                })
                .build(k)
                .key("open-settings"),
        );
    bar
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
