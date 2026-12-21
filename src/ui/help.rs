//! In-app Help / Guide screen (File → Help, Docks → Guide, Settings → About) and the
//! Keyboard shortcuts screen (File → Keyboard shortcuts).

use rune::{col, el, icon, row, text, Align, El, ScrollSpec, TextStyle};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use super::theme::{Pal, Radius, Space};
use super::widgets::{self, *};
use super::{active_playlist_id, sync_drafts, AppState, Screen, SettingsTab};
use crate::api::{Command, PlayState};
use rune_kit::ScrollBar as _;

fn heading_style(k: &Kit) -> TextStyle {
    TextStyle {
        size: 24.0,
        weight: 600.0,
        line_height: 30.0,
        ..k.ty.ui_medium
    }
}

fn para(k: &Kit, p: &Pal, s: &str) -> El {
    text(s.to_string()).font(k.ty.ui).color(p.muted).wrap()
}

fn bullet(k: &Kit, p: &Pal, lead: &str, body: &str) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .items_start()
        .child(
            el().mt(Space::SM)
                .size(Space::XS, Space::XS)
                .radius(Radius::PILL)
                .fill(p.accent),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(Space::XXS)
                .child(
                    text(lead.to_string())
                        .font(k.ty.ui_medium)
                        .color(p.text)
                        .wrap(),
                )
                .child(text(body.to_string()).font(k.ty.ui).color(p.muted).wrap()),
        )
}

fn section(k: &Kit, p: &Pal, num: &str, title: &str, children: Vec<El>) -> El {
    col()
        .w_full()
        .gap(Space::MD)
        .padding(Space::XL)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(
            row()
                .gap(Space::MD)
                .center_y()
                .child(pill(num, p.accent_soft, p.accent_text(), k.ty.small_medium))
                .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text)),
        )
        .children(children)
}

/// Shared outer shell for the Help and Keyboard shortcuts screens: a full-height, scrollable,
/// centered column.
fn scroll_screen(key: &'static str, scroll_key: &'static str, p: &Pal, content: El, k: &Kit) -> El {
    col()
        .key(key)
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg)
        .child(
            col()
                .key(scroll_key)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(row().w_full().justify_center().child(content))
                .scroll_bar(k),
        )
}

pub fn view(_s: &AppState, k: &Kit, p: &Pal) -> El {
    let pv = p;

    let header = row()
        .w_full()
        .gap(Space::MD)
        .center_y()
        .child(icon(&widgets::MUSIC, 22.0).color(p.accent))
        .child(text("Help & Guide").font(heading_style(k)).color(p.text))
        .child(el().grow(1.0))
        .child(
            Button::new("Keyboard shortcuts")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::KEYBOARD)
                .on_press(|s: &mut AppState| {
                    s.screen = Screen::Shortcuts;
                    sync_drafts(s);
                })
                .build(k)
                .key("help-open-shortcuts"),
        )
        .child(
            Button::new("Open Settings")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::GEAR)
                .on_press(|s: &mut AppState| {
                    s.screen = Screen::Settings;
                    s.settings_tab = SettingsTab::Obs;
                    sync_drafts(s);
                })
                .build(k)
                .key("help-open-settings"),
        );

    let s1 = section(
        k,
        pv,
        "1",
        "Connect OBS (obs-websocket 5)",
        vec![
            para(k, pv, "OBS Studio 28 and newer include the WebSocket server the app talks to. It only watches the program scene and never touches your scenes, sources or audio except through the helper below."),
            bullet(k, pv, "Enable the server", "In OBS open Tools \u{2192} WebSocket Server Settings, tick \u{201c}Enable WebSocket Server\u{201d} and keep the port at 4455."),
            bullet(k, pv, "Set a password", "Type a password in the same dialog, then enter the host (127.0.0.1), port and password in Settings \u{2192} OBS and press Save OBS settings."),
            bullet(k, pv, "Reconnects automatically", "If OBS restarts or is closed, music keeps playing and the app reconnects in the background. The status bar shows OBS connected / OBS offline."),
            bullet(k, pv, "Program scene only", "Studio Mode preview does not trigger playlist changes \u{2014} only the scene actually on air does."),
        ],
    );

    let s2 = section(
        k,
        pv,
        "2",
        "Audio routing (VB-Cable + one OBS source)",
        vec![
            para(k, pv, "Music is sent to the VB-Audio Virtual Cable, never to your speakers. OBS captures the cable with one Audio Input Capture source, \u{201c}Scene Music\u{201d}, listening on CABLE Output."),
            bullet(k, pv, "Install the cable", "Install VB-Audio Virtual Cable (vb-audio.com/Cable) once and reboot. The app picks the \u{201c}CABLE Input\u{201d} render endpoint automatically; you can pin a different device in Settings \u{2192} Audio."),
            bullet(k, pv, "Set up the OBS source", "After connecting OBS, press Settings \u{2192} OBS \u{2192} \u{201c}Set up OBS source\u{201d}. The app creates (or reuses) the Audio Input Capture source named \u{201c}Scene Music\u{201d} on CABLE Output and adds it to every scene, with monitoring off."),
            bullet(k, pv, "Hear it yourself", "OBS mixes the source into the stream/recording, but nothing plays on your speakers by default. To monitor it, right-click \u{201c}Scene Music\u{201d} \u{2192} Advanced Audio Properties \u{2192} Audio Monitoring \u{2192} \u{201c}Monitor and Output\u{201d}. Set it back to \u{201c}Monitor Off\u{201d} to keep it stream-only."),
            bullet(k, pv, "Other apps stay silent", "Discord screen shares and other apps capture the default playback device, which never receives this audio, so viewers hear only what OBS mixes."),
        ],
    );

    let s3 = section(
        k,
        pv,
        "3",
        "Add music",
        vec![
            bullet(k, pv, "Import files", "In the Library panel press Import (or drop files onto the window). Local files are decoded as they play; they are never copied, moved or preloaded into memory. Supported: MP3, AAC/M4A, FLAC, WAV, OGG, AIFF, plus MKV/MP4 audio."),
            bullet(k, pv, "Add URL (YouTube)", "Paste a video URL into Add URL for one track, or a playlist URL to expand it into one track per video (up to 300, duplicates skipped). Long resolves run as background jobs shown in the status bar."),
            bullet(k, pv, "yt-dlp auto-installs", "YouTube tracks are resolved with the external yt-dlp tool. Settings \u{2192} YouTube can install the official Windows release to config/tools/yt-dlp.exe automatically, or use yt-dlp on your PATH, beside the app, or at the path you set. Audio is streamed directly, never downloaded in full."),
            bullet(k, pv, "Duplicates are skipped", "The library ignores a file path or YouTube URL that is already present, so you can safely re-import a folder."),
            bullet(k, pv, "Cover art", "Covers load lazily in the background: embedded art or folder/stem images for local files, and YouTube thumbnails for links. A neutral music placeholder shows until a cover is ready."),
        ],
    );

    let s4 = section(
        k,
        pv,
        "4",
        "Playlists & scenes",
        vec![
            bullet(k, pv, "One playlist per scene", "Every OBS scene gets its own playlist automatically \u{2014} just add tracks to it. There is nothing to create, assign or delete. A scene whose playlist is empty stays silent."),
            bullet(k, pv, "Edit the playlist", "The Scene Playlist panel shows the playlist of the selected scene. Rename it with the pencil and choose what happens when the scene becomes active: Fresh track, Resume where it left off, or Restart playlist. Shuffle / Ordered and Paused live in the transport bar."),
            bullet(k, pv, "Add, reorder, remove", "Drag library tracks (or the current multi-selection) onto the Scene Playlist panel to add them, and drag playlist items to reorder them (the \u{2191}/\u{2193} buttons still work). Remove items with \u{00d7}. The same track can live in any number of playlists."),
            bullet(k, pv, "Shuffle & Ordered", "Shuffle uses a bag: every item plays once per cycle, and across a cycle boundary the track just played never comes next (unless it is the only item). Ordered plays the list top to bottom and wraps around."),
            bullet(k, pv, "Pause persists", "A paused playlist stays silent whenever its scene returns, until you unpause it from the transport bar. Switching modes keeps the current track playing."),
            bullet(k, pv, "Scene transitions", "Settings \u{2192} Playback picks Cut or Crossfade and the crossfade length (default 500 ms) used when OBS switches scenes. Transitions never apply to a natural track end, Next/Previous, seeking or device changes."),
        ],
    );

    let s5 = section(
        k,
        pv,
        "5",
        "Library, groups, covers & views",
        vec![
            bullet(k, pv, "Multi-select", "Click a track to select only it. Ctrl+click (Cmd+click) toggles single tracks, Shift+click extends the selection from the last anchor. The footer shows how many tracks are selected."),
            bullet(k, pv, "Discord-style groups", "With tracks selected, press New group and type a name. Group headers collapse/expand with the chevron; the \u{22ef} menu renames or deletes a group (its tracks stay in the library as Ungrouped)."),
            bullet(k, pv, "Groups are library-only", "Groups are folders for browsing the library \u{2014} they never add tracks to playlists and playlists ignore them. Use the Show dropdown to filter to one group, All music, or Ungrouped."),
            bullet(k, pv, "List and Box views", "Settings \u{2192} Appearance switches the Library and Scene Playlist between List (rows with a small cover) and Box (a cover-card grid). Covers are requested lazily as items become visible."),
            bullet(k, pv, "Remove tracks", "Delete removes the selected tracks from the library and from every playlist. Audio files on disk are never touched."),
        ],
    );

    let s6 = section(
        k,
        pv,
        "6",
        "Panes, docks & shortcuts",
        vec![
            bullet(k, pv, "Select and maximize a pane", "Click a pane to select it \u{2014} its header shows an accent highlight. Press ~ (or Docks \u{2192} Fullscreen selected pane) to maximize it and ~ again to restore the split."),
            bullet(k, pv, "Rearrange docks", "Drag a pane header (the grip and title area) onto another pane\u{2019}s edge to split beside it, or onto its middle to swap. The accent preview shows where it will land. Panes never shrink below 220 px."),
            bullet(k, pv, "Resize & persistence", "Drag the dividers to resize; double-click a divider to reset it to 50/50. The layout is saved to config/dock_layout.json and restored on launch. Docks \u{2192} Reset docks rebuilds the default layout of the active workspace preset (OMM_UI_LAYOUT=v1..v4, default v2: Scenes | Scene Playlist | Library)."),
            bullet(k, pv, "Menus & shortcuts", "File \u{2192} Settings, Help, Keyboard shortcuts, Exit. Docks \u{2192} Reset docks, Fullscreen selected pane, Guide. File \u{2192} Keyboard shortcuts lists every key, including Space, Ctrl+Alt+P (global Play/Pause), the media keys, Ctrl+, and F1."),
            bullet(k, pv, "Background & tray", "Closing the window hides it to the system tray when \u{201c}Minimize to tray when closing\u{201d} is on in Settings \u{2192} Appearance: playback keeps running, Ctrl+Alt+P and the media keys still play/pause and skip while hidden, and the tray menu brings the window back, pauses/resumes or exits. File \u{2192} Exit and Ctrl+Q always quit completely."),
            bullet(k, pv, "Status bar & log", "The bottom bar shows OBS, scene, audio device, active jobs and the last log line. Press Log for the last 200 lines, or Settings to jump to configuration."),
        ],
    );

    let content = col()
        .w_full()
        .max_w(880.0)
        .gap(Space::XL)
        .padding(Space::XXL)
        .child(header)
        .child(s1)
        .child(s2)
        .child(s3)
        .child(s4)
        .child(s5)
        .child(s6)
        .child(
            text("Obs Music Manager \u{2014} built with Rune + rune-kit, Symphonia, WASAPI, tungstenite, ureq and yt-dlp.")
                .font(k.ty.small)
                .color(p.faint)
                .wrap()
                .align(Align::Start),
        );

    scroll_screen("screen-help", "help-scroll", p, content, k)
}

/// Card of shortcut rows: each row is a keycap (or gesture label) on the left and a
/// description on the right.
fn shortcut_card(k: &Kit, p: &Pal, title: &str, rows: &[(&str, &str)]) -> El {
    let mut body = col().w_full().min_w(0.0).gap(Space::SM);
    for (keys, desc) in rows {
        body = body.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::MD)
                .center_y()
                .child(
                    row()
                        .w(200.0)
                        .shrink_by(0.0)
                        .center_y()
                        .child(keycap(keys, k, p)),
                )
                .child(
                    text(desc.to_string())
                        .font(k.ty.ui)
                        .color(p.muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    col()
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .padding(Space::XL)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text))
        .child(body)
}

/// Keyboard shortcuts screen: a prominent Play/Pause button plus shortcut tables.
pub fn shortcuts_view(s: &AppState, k: &Kit, p: &Pal) -> El {
    let snap = s.snap();
    let pb = &snap.playback;
    let has_live = active_playlist_id(snap).is_some();
    let playing = pb.state == PlayState::Playing;
    let (play_icon, play_label) = if playing {
        (&widgets::PAUSE, "Pause")
    } else {
        (&widgets::PLAY, "Play")
    };
    let state_word = match pb.state {
        PlayState::Playing => "Playing",
        PlayState::Paused => "Paused",
        PlayState::Stopped => "Stopped",
    };
    let now_title = if pb.title.is_empty() {
        "Nothing playing".to_string()
    } else {
        pb.title.clone()
    };
    let status_line = format!("{state_word} \u{00b7} {now_title}");

    let header = row()
        .w_full()
        .gap(Space::MD)
        .center_y()
        .child(icon(&widgets::KEYBOARD, 22.0).color(p.accent))
        .child(
            text("Keyboard shortcuts")
                .font(heading_style(k))
                .color(p.text),
        )
        .child(el().grow(1.0))
        .child(
            Button::new("Help & Guide")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&widgets::MUSIC)
                .on_press(|s: &mut AppState| {
                    s.screen = Screen::Help;
                    sync_drafts(s);
                })
                .build(k)
                .key("shortcuts-open-help"),
        );

    let playback_card = col()
        .key("shortcuts-playback-card")
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .padding(Space::XL)
        .radius(Radius::XL)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(Space::LG)
                .center_y()
                .child(
                    Button::new(play_label)
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Regular)
                        .icon(play_icon)
                        .disabled(!has_live)
                        .help("Play or pause the current playlist")
                        .on_press(|s: &mut AppState| {
                            s.app.wake();
                            s.send(Command::TogglePause);
                        })
                        .build(k)
                        .key("shortcuts-play-toggle"),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(Space::XXS)
                        .child(text("Playback").font(k.ty.ui_medium).color(p.text))
                        .child(
                            text(status_line.clone())
                                .key("shortcuts-play-status")
                                .font(k.ty.small)
                                .color(p.muted)
                                .truncate()
                                .help(status_line),
                        ),
                ),
        )
        .child(
            text("Works even when the window is minimized to the tray using the global shortcut Ctrl+Alt+P, the tray menu\u{2019}s Play / Pause item, or the media Play / Pause key.")
                .font(k.ty.ui)
                .color(p.muted)
                .wrap(),
        )
        .child(
            row()
                .gap(Space::XS)
                .center_y()
                .child(keycap("Ctrl+Alt+P", k, p))
                .child(
                    text("Global \u{2014} works while the window is hidden to the tray")
                        .font(k.ty.small)
                        .color(p.faint),
                ),
        );

    let playback = shortcut_card(
        k,
        p,
        "Playback",
        &[
            (
                "Ctrl+Alt+P",
                "Play / Pause (global \u{2014} works while hidden to tray)",
            ),
            ("Space", "Play / Pause (window focused)"),
            ("Media Play/Pause", "Play / Pause (hardware media key)"),
            ("Media Next", "Next track"),
            ("Media Previous", "Previous track"),
        ],
    );

    let panes = shortcut_card(
        k,
        p,
        "Panes & layout",
        &[
            (
                "Click a pane",
                "Select it (accent outline and header highlight)",
            ),
            ("~", "Maximize / restore the selected pane"),
            (
                "Drag pane header",
                "Redock or split the pane; the accent preview shows where it lands",
            ),
            (
                "Docks \u{2192} Reset docks",
                "Reset the layout to the default preset",
            ),
        ],
    );

    let app = shortcut_card(
        k,
        p,
        "App",
        &[
            ("F1", "Help & Guide"),
            ("Ctrl+,", "Settings"),
            (
                "Ctrl+Q",
                "Quit completely (even when the window hides to tray)",
            ),
            ("Esc", "Close a dialog or go back"),
        ],
    );

    let content = col()
        .key("shortcuts-content")
        .w_full()
        .max_w(880.0)
        .gap(Space::LG)
        .padding(Space::XXL)
        .child(header)
        .child(playback_card)
        .child(playback)
        .child(panes)
        .child(app);

    scroll_screen("screen-shortcuts", "shortcuts-scroll", p, content, k)
}
