//! In-app Help / Guide screen (File → Help, Docks → Guide, Settings → About).

use rune::{col, el, icon, row, text, Align, El, ScrollSpec, TextStyle};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use super::theme::Pal;
use super::widgets::{self, *};
use super::{sync_drafts, AppState, Screen, SettingsTab};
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
        .gap(8.0)
        .items_start()
        .child(el().mt(6.0).size(5.0, 5.0).radius(2.5).fill(p.accent))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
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
        .gap(8.0)
        .padding(16.0)
        .radius(10.0)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(pill(num, p.accent_soft, p.accent_text(), k.ty.small_medium))
                .child(text(title.to_string()).font(k.ty.ui_medium).color(p.text)),
        )
        .children(children)
}

pub fn view(_s: &AppState, k: &Kit, p: &Pal) -> El {
    let pv = p;

    let header = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(icon(&widgets::MUSIC, 22.0).color(p.accent))
        .child(text("Help & Guide").font(heading_style(k)).color(p.text))
        .child(el().grow(1.0))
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
            bullet(k, pv, "yt-dlp is required", "YouTube tracks are resolved with the external yt-dlp tool \u{2014} on your PATH, as yt-dlp.exe beside the app, or at the path in Settings \u{2192} YouTube. Audio is streamed directly, never downloaded in full."),
            bullet(k, pv, "Duplicates are skipped", "The library ignores a file path or YouTube URL that is already present, so you can safely re-import a folder."),
        ],
    );

    let s4 = section(
        k,
        pv,
        "4",
        "Playlists & scenes",
        vec![
            bullet(k, pv, "Create and bind", "In the Scenes panel click a scene to select it for editing, then use its \u{22ef} menu to choose \u{201c}New playlist for this scene\u{201d} (or assign an existing playlist). A scene has at most one playlist."),
            bullet(k, pv, "Edit the playlist", "The Scene Playlist panel shows the playlist of the selected scene. Rename it with the pencil, delete it with the bin, toggle Paused, pick Shuffle or Ordered, and choose what happens when the scene becomes active: Fresh track, Resume where it left off, or Restart playlist."),
            bullet(k, pv, "Add, reorder, remove", "Select tracks in the Library and press \u{201c}Add selected (N)\u{201d}. Reorder with the \u{2191}/\u{2193} buttons and remove items with \u{00d7}. The same track can live in any number of playlists."),
            bullet(k, pv, "Shuffle & Ordered", "Shuffle uses a bag: every item plays once per cycle, and across a cycle boundary the track just played never comes next (unless it is the only item). Ordered plays the list top to bottom and wraps around."),
            bullet(k, pv, "Pause persists", "A paused playlist stays silent whenever its scene returns, until you unpause it. Switching modes keeps the current track playing."),
        ],
    );

    let s5 = section(
        k,
        pv,
        "5",
        "Library groups & multi-select",
        vec![
            bullet(k, pv, "Multi-select", "Click a track to select only it. Ctrl+click (Cmd+click) toggles single tracks, Shift+click extends the selection from the last anchor. The footer shows how many tracks are selected."),
            bullet(k, pv, "Discord-style groups", "With tracks selected, press New group and type a name. Group headers collapse/expand with the chevron; the \u{22ef} menu renames or deletes a group (its tracks stay in the library as Ungrouped)."),
            bullet(k, pv, "Groups are library-only", "Groups are folders for browsing the library \u{2014} they never add tracks to playlists and playlists ignore them. Use the Show dropdown to filter to one group, All music, or Ungrouped."),
            bullet(k, pv, "Remove tracks", "Delete removes the selected tracks from the library and from every playlist. Audio files on disk are never touched."),
        ],
    );

    let s6 = section(
        k,
        pv,
        "6",
        "Menus, docks & shortcuts",
        vec![
            bullet(k, pv, "Menus", "File \u{2192} Settings, Help, Exit. Docks \u{2192} Reset docks, Guide. Closing the window can keep the app running in the tray (Settings \u{2192} Appearance)."),
            bullet(k, pv, "Rearrange docks", "Drag a pane title (the grip and title area) onto another pane\u{2019}s edge to split beside it, or onto its middle to swap. The accent preview shows where it will land."),
            bullet(k, pv, "Maximize / restore", "Every pane header has a maximize button that fills the workspace without losing the split tree; press Restore to return."),
            bullet(k, pv, "Resize & persistence", "Drag the dividers to resize; double-click a divider to reset it to 50/50. The layout is saved to config/dock_layout.json and restored on launch. Docks \u{2192} Reset docks rebuilds the default layout of the active workspace preset (OMM_UI_LAYOUT=v1..v4, default v1: Library | Scene Playlist | Scenes)."),
            bullet(k, pv, "Background & tray", "Closing the window hides it to the system tray when \u{201c}Minimize to tray when closing\u{201d} is on in Settings \u{2192} Appearance: playback keeps running and the tray menu (or a click on the tray icon) brings the window back, pauses/resumes with Play / Pause, or exits with Exit. File \u{2192} Exit and Ctrl+Q always quit completely."),
            bullet(k, pv, "Status bar & log", "The bottom bar shows OBS, scene, audio device, active jobs and the last log line. Press Log for the last 200 lines, or Settings to jump to configuration."),
        ],
    );

    let content = col()
        .w_full()
        .max_w(880.0)
        .gap(14.0)
        .padding(24.0)
        .child(header)
        .child(s1)
        .child(s2)
        .child(s3)
        .child(s4)
        .child(s5)
        .child(s6)
        .child(
            text("Obs Music Manager \u{2014} inspired by SoundDeck. Built with Rune + rune-kit, Symphonia, WASAPI, tungstenite, ureq and yt-dlp.")
                .font(k.ty.small)
                .color(p.faint)
                .wrap()
                .align(Align::Start),
        );

    col()
        .key("screen-help")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg)
        .child(
            col()
                .key("help-scroll")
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
