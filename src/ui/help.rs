//! In-app Help / Guide screen (File → Help, F1, Settings → About, Help & Guide button) and the
//! Keyboard shortcuts screen (File → Keyboard shortcuts).

use rune::{col, el, icon, row, text, Align, El, ScrollSpec, TextStyle};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Switch};

use super::theme::{Pal, Radius, Space, Widths};
use super::widgets::{self, *};
use super::{
    active_playlist_id, display_binding, shortcut_display, sync_drafts, AppState, Screen,
    SettingsTab,
};
use crate::api::{Command, PlayState, ShortcutAction};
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
                    s.recording_shortcut = None;
                    s.shortcut_error = None;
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
            para(k, pv, "OBS Studio 28 and newer include the WebSocket server the app talks to; the OBS plugin (direct) route requires OBS 33 or newer. The app changes OBS automatically only for source management when \u{201c}Automatic source management\u{201d} is on (adding the active route\u{2019}s source to non-excluded scenes whose playlist has music and swapping sources on an audio-route change). It also changes OBS when you click Set up OBS source, Remove source from all scenes (after confirmation), the plugin Install / Update / Reinstall button, confirm Uninstall plugin, or click Restart OBS now. Automatic management never installs the plugin."),
            bullet(k, pv, "Enable the server", "In OBS open Tools \u{2192} WebSocket Server Settings, tick \u{201c}Enable WebSocket Server\u{201d} and keep the port at 4455."),
            bullet(k, pv, "Set a password", "Type a password in the same dialog, then enter the host (127.0.0.1), port and password in Settings \u{2192} OBS and press Save OBS settings."),
            bullet(k, pv, "Reconnects automatically", "If OBS restarts or is closed, music keeps playing and the app reconnects in the background. The status bar shows OBS connected \u{00b7} WebSocket {version} when connected (the obs-websocket protocol version, not the OBS Studio version) or OBS offline."),
            bullet(k, pv, "Program scene only", "Studio Mode preview does not trigger playlist changes \u{2014} only the scene actually on air does."),
        ],
    );

    let s2 = section(
        k,
        pv,
        "2",
        "Audio routing: OBS plugin (direct), the default, and VB-Cable",
        vec![
            para(k, pv, "Fresh installs use the OBS plugin (direct) route: audio goes straight from the app into the OBS source plugin over a local pipe, with no virtual cable and no Audio Input Capture source (section 3). The optional VB-Cable route plays into the VB-Audio Virtual Cable, never to your speakers; OBS captures that cable with one Audio Input Capture source, \u{201c}Scene Music\u{201d}, listening on CABLE Output."),
            bullet(k, pv, "Choose VB-Cable (optional)", "Switch Settings \u{2192} OBS \u{2192} Audio route to VB-Cable if you prefer not to install the plugin. Install VB-Audio Virtual Cable (vb-audio.com/Cable) once and reboot. The app picks the \u{201c}CABLE Input\u{201d} render endpoint automatically; you can pin a different device in Settings \u{2192} Audio (applies to the VB-Cable route only)."),
            bullet(k, pv, "Set up the OBS source", "After connecting OBS, press Settings \u{2192} OBS \u{2192} \u{201c}Set up OBS source\u{201d}. It targets the audio route selected at click time and adds the source to every scene with monitoring off (VB-Cable: Audio Input Capture \u{201c}Scene Music\u{201d} on CABLE Output; OBS plugin: \u{201c}Scene Music (Direct)\u{201d}). \u{201c}Remove source from all scenes\u{201d} (after confirmation) removes only that route\u{2019}s exact source from every top-level scene (items inside OBS groups are left in place), leaving other sources and inputs alone; nothing is deleted from disk and the other route\u{2019}s source stays in place. While Automatic source management is on, a manual removal pauses automatic placement (it is not immediately added back) until you click Set up OBS source, switch the audio route, or toggle automatic management."),
            bullet(k, pv, "Automatic source management", "Settings \u{2192} OBS \u{2192} \u{201c}Automatic source management\u{201d} (on by default) governs source placement and cleanup only: it adds the active route\u{2019}s exact source to every non-excluded OBS scene as soon as that scene\u{2019}s playlist has music \u{2014} reusing the source when it exists, creating it when missing, and adding it as an enabled top-level scene item (an existing item, even a disabled one, is left alone). The source stays in place if the playlist later becomes empty. When you change the audio route, the old route\u{2019}s source is removed from non-excluded scenes and the new route\u{2019}s source is placed once it is ready. If the source is added to the OBS program scene while playback is stopped (not paused), that scene\u{2019}s playlist starts playing. Turning automatic management off stops automatic placement and cleanup. If an automatic change fails, the error shows in the card (and in the wizard\u{2019}s Set up source step). Automatic management never installs the plugin or deletes OBS inputs."),
            bullet(k, pv, "Excluded scenes", "Under Manage & details, the Scene exclusions card is collapsed until you expand it. Each scene has an Include switch that is on by default; turn it off to exclude that scene from automatic source management and playback: excluding a scene removes the app\u{2019}s source from it, hides it from the Scenes and Scene Playlist panels and the Library\u{2019}s playlist menu, and skips it during playback (OBS plays silence when that scene becomes active). Its saved playlist is kept and its status stays visible when you expand the card, so you can include the scene again later. Each row shows the scene\u{2019}s live source status: Present, Disabled in OBS, Not present, No songs \u{2014} skipped (a scene with no bound playlist or an empty playlist), Excluded, or Not in OBS for a saved exclusion whose scene OBS no longer reports (still listed so you can turn Include on to forget it). Excluded scenes are never auto-managed, never auto-started and never cleaned up on a route change. Manual Set up OBS source and Remove source from all scenes still work as before; a manual removal while automatic management is on pauses automatic placement until you click Set up OBS source, switch the audio route, or toggle automatic management."),
            bullet(k, pv, "Two-way sync with OBS", "While connected, the app checks the active route\u{2019}s source in OBS every 1.5 seconds and reflects changes made in OBS: its presence per scene (adding, disabling or removing the source in OBS shows as Present, Disabled in OBS or Not present). A disabled item is never re-enabled automatically; when automatic management is on and you remove the source in OBS from a non-excluded scene that has songs, it is added back \u{2014} unless automatic placement is paused after a manual Remove source from all scenes (resume with Set up OBS source, a route switch, or toggling automatic management). Excluding a scene removes the source from it. Top-level scene items only: items inside OBS groups are not seen or changed."),
            bullet(k, pv, "Hear it yourself", "OBS mixes the source into the stream/recording, but nothing plays on your speakers by default. To monitor it, right-click the active source in OBS \u{2192} Advanced Audio Properties \u{2192} Audio Monitoring \u{2192} \u{201c}Monitor and Output\u{201d} (\u{201c}Scene Music\u{201d} on VB-Cable, \u{201c}Scene Music (Direct)\u{201d} on the plugin route). Set it back to \u{201c}Monitor Off\u{201d} to keep it stream-only."),
            bullet(k, pv, "Other apps stay silent", "Discord screen shares and other apps capture the default playback device, which never receives this audio, so viewers hear only what OBS mixes."),
        ],
    );

    let s_plugin = section(
        k,
        pv,
        "3",
        "OBS plugin (direct audio)",
        vec![
            para(k, pv, "The OBS source plugin is the default audio route on fresh installs and sends audio directly from the app into OBS over a local pipe, with no virtual cable and no Audio Input Capture source. VB-Cable remains available in Settings \u{2192} OBS; the app never falls back to the other route automatically."),
            bullet(k, pv, "Manual install only", "The only thing that starts an install, upgrade or uninstall is Settings \u{2192} OBS \u{2192} the plugin button (Install plugin, Update plugin, Reinstall plugin) or the confirmed Uninstall button. Nothing is installed automatically from OBS detection, a route change or an old plugin handshake; a previously staged update may finish after OBS exits or at the next start only without elevation, and never opens a UAC prompt by itself."),
            bullet(k, pv, "Live status checks", "While OBS is open, the app periodically checks whether the plugin is installed, loaded by OBS and communicating, and keeps the Settings \u{2192} OBS status and main-screen link chip up to date. These checks only detect and guide: install, update, reinstall, uninstall and restarting OBS are always manual clicks, and the plugin is never installed automatically."),
            bullet(k, pv, "Bundled plugin payload", "The plugin ships beside the app in the plugin\\ folder (obs-music-manager.dll, LICENSE, README.txt; GPL-2.0-or-later, a separate component from the MIT app). It is version 0.1.0, protocol 1, built for OBS 33 or newer."),
            bullet(k, pv, "Where it installs", "Regular OBS: C:\\ProgramData\\obs-studio\\plugins\\obs-music-manager\\obs-music-manager.dll. Portable OBS: <OBS folder>\\plugins\\obs-music-manager\\. Use \u{201c}Choose OBS folder\u{2026}\u{201d} for a portable or custom OBS folder (the folder containing obs64.exe); an invalid folder shows an inline error, and \u{201c}Use automatic discovery\u{201d} forgets the choice."),
            bullet(k, pv, "Administrator prompt (UAC)", "Writing into the shared OBS plugin folder may ask Windows for administrator permission once. Accept the UAC prompt to finish. If it is cancelled or denied, the status shows that administrator permission is required \u{2014} retry, or use a portable OBS folder that does not need elevation."),
            bullet(k, pv, "OBS restart & deferral", "Clicking Install plugin or Update plugin while connected OBS is open and idle closes and reopens OBS gracefully to load the plugin (shown inline before you click). While OBS is streaming or recording the update is staged and deferred \u{2014} press \u{201c}Restart OBS now\u{201d} when it is safe. OBS is never force-killed; with OBS offline the files are installed on disk for the next launch."),
        ],
    )
    .key("help-plugin-direct");

    let s_plugin_routing = section(
        k,
        pv,
        "4",
        "OBS plugin: handshake, routing & removal",
        vec![
            bullet(k, pv, "Version handshake", "The OBS source reports its spoken plugin version and protocol over the pipe. Equal version shows current; a newer protocol-1 plugin is compatible and fine; an older plugin shows that it is older than bundled and offers the Update plugin button; any other protocol is incompatible and asks you to update the app (the app never downgrades it or removes it automatically \u{2014} explicit Uninstall stays available). The Settings \u{2192} OBS link card shows the handshake state."),
            bullet(k, pv, "Manual copy fallback", "If you prefer to install by hand, close OBS, copy plugin\\obs-music-manager.dll (plus LICENSE and README.txt) into the plugin folder above, and start OBS again."),
            bullet(k, pv, "Uninstall", "Settings \u{2192} OBS \u{2192} \u{201c}Uninstall plugin\u{201d} asks for confirmation first. It removes only the Obs Music Manager plugin files from OBS (installed ProgramData or portable folder) and legacy plugin copies; OBS scenes and other plugins are not touched. Direct audio to OBS stops until you reinstall the plugin or switch to VB-Cable."),
            bullet(k, pv, "Audio routes & source setup", "Settings \u{2192} OBS has the Audio route choice: OBS plugin (direct), the default, or VB-Cable. The plugin route sends 48 kHz stereo straight to OBS; the output device picker in Settings \u{2192} Audio applies to the VB-Cable route only and is disabled while the plugin route is selected (Library preview still uses its own preview device). \u{201c}Set up OBS source\u{201d} creates or reuses the active route\u{2019}s source (VB-Cable: Audio Input Capture \u{201c}Scene Music\u{201d} on CABLE Output; plugin: \u{201c}<source name> (Direct)\u{201d}, default \u{201c}Scene Music (Direct)\u{201d}) and adds it to every scene with monitoring off, leaving the other route\u{2019}s source in place; only the active route receives audio."),
            bullet(k, pv, "Remove source from all scenes", "Settings \u{2192} OBS \u{2192} \u{201c}Remove source from all scenes\u{201d} asks for confirmation and then removes only the current route\u{2019}s exact source (the VB-Cable capture source \u{201c}<source name>\u{201d}, or \u{201c}<source name> (Direct)\u{201d} on the plugin route) from every top-level scene; items inside OBS groups are left in place. Other sources and inputs are never adopted or removed, and nothing on disk is deleted. It works per route: switch the audio route to remove the other route\u{2019}s source. While Automatic source management is on, a manual removal pauses automatic placement until you click Set up OBS source, switch the audio route, or toggle automatic management."),
            bullet(k, pv, "When to use VB-Cable", "The OBS plugin (direct) route is the default and needs no virtual cable or extra capture source. Choose VB-Cable instead if you prefer not to install the plugin into OBS; it works without installing anything into OBS."),
        ],
    )
    .key("help-plugin-routing");

    let s3 = section(
        k,
        pv,
        "5",
        "Add music",
        vec![
            bullet(k, pv, "Import files or folders", "In the Library panel press Import or Import folder, or drag files/folders onto the window. Folders scan recursively; only the path reference is stored in config/library.json and audio streams from that location \u{2014} files are never copied or moved. Supported: MP3, WAV, FLAC, OGG Vorbis, M4A/AAC, AIFF/AIF, MP4/MKV audio (no Opus). Duplicates skipped."),
            bullet(k, pv, "Add URL (YouTube)", "Paste a video URL into Add URL for one track, or a playlist URL to expand it into one track per video (up to 300, duplicates skipped). Long resolves run as background jobs shown in the status bar."),
            bullet(k, pv, "yt-dlp auto-installs", "YouTube tracks are resolved with the external yt-dlp tool. Settings \u{2192} YouTube can install the official Windows release to config/tools/yt-dlp.exe automatically, or use yt-dlp on your PATH, beside the app, or at the path you set. Audio is streamed directly, never downloaded in full."),
            bullet(k, pv, "Cover art", "Covers load lazily in the background: embedded art or folder/stem images for local files, and YouTube thumbnails for links. A temporary placeholder shows while a cover loads; when no real art exists, a deterministic showcase gradient is shown instead (generated on demand, never saved to the cover cache)."),
        ],
    );

    let s4 = section(
        k,
        pv,
        "6",
        "Playlists & scenes",
        vec![
            bullet(k, pv, "One playlist per scene", "Every OBS scene gets its own playlist automatically \u{2014} just add tracks to it. There is nothing to create, assign or delete. The playlist is always named after its OBS scene. A scene whose playlist is empty stays silent. Scenes excluded in Settings \u{2192} OBS are hidden from the Scenes and Scene Playlist panels and skipped during playback; their saved playlists stay in Settings \u{2192} OBS."),
            bullet(k, pv, "Edit the playlist", "The Scene Playlist panel shows the playlist of the selected scene. Choose what happens when the scene becomes active: Fresh track, Resume where it left off, or Restart playlist. Shuffle / Ordered and the Play/Pause control live in the transport bar; its icon reflects the paused state, and there is no separate paused toggle or badge."),
            bullet(k, pv, "Add, reorder, remove", "Drag library tracks (or the current multi-selection) onto the Scene Playlist panel to add them, and drag playlist items to reorder them (the \u{2191}/\u{2193} buttons still work). Keyboard users can reorder a selected playlist item with Alt+\u{2191} / Alt+\u{2193} in both List and Box views. Remove an item with \u{00d7}, or select it and press Delete (removes it from the playlist only; the library track stays). The same track can live in any number of playlists."),
            bullet(k, pv, "Select & clear", "Click an item in Scene Playlist to select/highlight it; click empty space in the panel or press Esc to clear the selection. Clicking empty space in Library or pressing Esc clears the library selection too."),
            bullet(k, pv, "Shuffle & Ordered", "Shuffle uses a bag: every item plays once per cycle, and across a cycle boundary the track just played never comes next (unless it is the only item). Ordered plays the list top to bottom and wraps around."),
            bullet(k, pv, "Pause persists", "A paused playlist stays silent whenever its scene returns, until you unpause it from the transport bar. Switching modes keeps the current track playing."),
            bullet(k, pv, "Scene transitions & crossfades", "Settings \u{2192} Playback picks Cut or Crossfade for scene switches and one shared crossfade duration (default 500 ms; 0 ms disables fades). Toggles enable crossfades for Play/Pause (fade out on pause, fade back in on resume) and track changes (Next/Previous fade out the old track then fade the new one in; a natural advance fades in the new track since the old has already ended)."),
        ],
    );

    let s5 = section(
        k,
        pv,
        "7",
        "Library, groups, covers, views & themes",
        vec![
            bullet(k, pv, "Multi-select", "Click a track to select only it and preview it. Ctrl+click (Cmd+click) toggles single tracks, Shift+click extends the selection from the last anchor; modified selections never start or stop a preview. The footer shows how many tracks are selected. Click empty space in the Library or press Esc to clear the selection."),
            bullet(k, pv, "Library preview", "Clicking a track in the Library previews it directly through the preview output device in Settings \u{2192} Audio (default: system output, never the OBS cable) at the preview volume (default 50%). Click the selected track again, click empty Library space or press Esc to stop. Missing or unreadable local files show a warning and are skipped instead of stopping the app."),
            bullet(k, pv, "Discord-style groups", "With tracks selected, press New group and type a name. Group headers collapse/expand with the chevron; the \u{22ef} menu renames or deletes a group (its tracks stay in the library as Ungrouped)."),
            bullet(k, pv, "Groups are library-only", "Groups are folders for browsing the library \u{2014} they never add tracks to playlists and playlists ignore them. Use the Show dropdown to filter to one group, All music, or Ungrouped."),
            bullet(k, pv, "List and Box views", "Settings \u{2192} Appearance switches the Library and Scene Playlist between List (rows with a small cover) and Box (a cover-card grid). Covers are requested lazily as items become visible."),
            bullet(k, pv, "Item scale", "Settings \u{2192} Appearance has one Item scale selector \u{2014} Small, Mid (default) or Large \u{2014} shared by the Library and Scene Playlist panels: rows, cards, covers, titles, tags and metadata resize together. The change applies immediately and is saved in settings."),
            bullet(k, pv, "Remove tracks", "Select tracks and press Delete (or use the Delete button in the Library footer) to remove them from the library and from every playlist; a confirmation dialog asks first. Audio files on disk are never touched."),
            bullet(k, pv, "Themes (built-in + custom)", "Eleven built-in palettes \u{2014} dark: Graphite, Macchiato, Mocha, Frappe, Ember, Mosslight, Foundry; light: Latte, Nordic Frost, Oatgrass, Lavender Haze \u{2014} plus custom themes in Settings \u{2192} Appearance. Built-in palettes are cards in a four-column grid; custom themes appear as rows in the Custom themes list below them, with Use (when not active), Edit and a separate trash button (deleting asks for confirmation). Create theme, Import theme\u{2026}, Create JSON template and Reload sit under the grid. Custom themes live in config/themes/*.json using the same palette tokens; the chosen theme is saved in settings.json."),
            bullet(k, pv, "Theme maker (create & edit)", "Click Create theme to open the Theme maker prefilled from the active theme, or Edit on a custom theme row to change it. Pick Start from to load any built-in or custom palette, choose Dark or Light, type a theme name and tweak the 16 colours (#RRGGBB) with a live preview and non-blocking text contrast hints (the check covers text, muted and faint on the main surfaces; warnings never block saving). Save theme and Cancel stay in the editor header; Start from, Reset colours, Cancel and Esc are local-only and nothing is sent or written while you edit. Save theme validates the name and colours, writes the theme once and selects it; the editor stays open until the save is confirmed, and stays open with an inline error if saving fails or reports too late. Your draft is kept if you switch tabs or screens and come back; Cancel discards it. Delete stays in the Custom themes list; built-in cards are read-only."),
        ],
    );

    let s6 = section(
        k,
        pv,
        "8",
        "Panes, docks & shortcuts",
        vec![
            bullet(k, pv, "Select and maximize a pane", "Click a pane to select it \u{2014} its header shows an accent highlight. Press the fullscreen shortcut (default ~, the unshifted backquote key) or Docks \u{2192} Fullscreen selected pane to maximize it and press it again to restore the split."),
            bullet(k, pv, "Rearrange docks", "Drag a pane header (the grip and title area) onto another pane\u{2019}s edge to split beside it, or onto its middle to swap. The accent preview shows where it will land. Panes never shrink below 220 px."),
            bullet(k, pv, "Resize & persistence", "Drag the dividers to resize; double-click a divider to reset it to 50/50. The layout is saved to config/dock_layout.json and restored on launch. Docks \u{2192} Reset docks rebuilds the default layout of the active workspace preset (OMM_UI_LAYOUT=v1..v4, default v2: Scenes | Scene Playlist | Library)."),
            bullet(k, pv, "Menus & shortcuts", "File \u{2192} Settings, Help, Keyboard shortcuts (default F2), Exit. Docks \u{2192} Reset docks, Fullscreen selected pane. File \u{2192} Help (or F1) opens this Guide. File \u{2192} Keyboard shortcuts lets you click Change and record a new shortcut for any action, toggle the global shortcut, or reset defaults. Media keys are fixed (Media Play/Pause, Next, Previous). The pane fullscreen default is the backquote/`~` key (unshifted). Shortcuts with Ctrl, Alt or Super and standalone function keys (F1 Help, F2 Keyboard shortcuts, etc.) still work while typing in a field; plain keys such as Space and letters stay with the text field."),
            bullet(k, pv, "Keyboard controls", "Tab moves focus between controls. Enter or Space activates the focused control, including Settings tabs, theme cards, Playback scene-entry options, audio-route options and custom rows. Delete removes selected Library tracks (after confirmation) or the selected Scene Playlist item. Arrow keys move between Settings tabs, between the playback scene-entry options and between the audio-route options. Esc cancels shortcut recording, closes menus and dialogs, closes the Theme maker first while it is open in Settings \u{2192} Appearance (leaving that screen keeps your draft), or goes back."),
            bullet(k, pv, "Background & tray", "Closing the window hides it to the system tray when \u{201c}Minimize to tray when closing\u{201d} is on in Settings \u{2192} Appearance: playback keeps running, the configurable global Play/Pause shortcut (default Ctrl+Alt+P) and the media keys still play/pause and skip while hidden, and the tray menu brings the window back, pauses/resumes or exits. File \u{2192} Exit and the Quit shortcut (default Ctrl+Q) always quit completely."),
            bullet(k, pv, "Status bar & log", "The bottom bar shows OBS, scene, audio device, active jobs and the last log line. Press Log for the last 200 lines in the Log dialog, or Settings to jump to configuration."),
        ],
    );

    let content = col()
        .w_full()
        .max_w(Widths::HELP_CONTENT)
        .gap(Space::XL)
        .padding(Space::XXL)
        .child(header)
        .child(s1)
        .child(s2)
        .child(s_plugin)
        .child(s_plugin_routing)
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
                        .w(Widths::HELP_SIDE)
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

fn action_slug(action: ShortcutAction) -> &'static str {
    match action {
        ShortcutAction::PlayPause => "play-pause",
        ShortcutAction::GlobalPlayPause => "global-play-pause",
        ShortcutAction::Prev => "prev",
        ShortcutAction::Next => "next",
        ShortcutAction::Stop => "stop",
        ShortcutAction::Fullscreen => "fullscreen",
        ShortcutAction::Settings => "settings",
        ShortcutAction::Help => "help",
        ShortcutAction::Shortcuts => "shortcuts",
        ShortcutAction::Quit => "quit",
    }
}

fn action_description(action: ShortcutAction) -> &'static str {
    match action {
        ShortcutAction::PlayPause => "Toggle playback while the main screen is focused",
        ShortcutAction::GlobalPlayPause => {
            "Toggle playback even while the window is hidden to the tray"
        }
        ShortcutAction::Prev => "Play the previous track in the current playlist",
        ShortcutAction::Next => "Play the next track in the current playlist",
        ShortcutAction::Stop => "Stop playback and clear the now-playing track",
        ShortcutAction::Fullscreen => "Maximize or restore the selected pane",
        ShortcutAction::Settings => "Open the Settings screen from anywhere",
        ShortcutAction::Help => "Open the Help & Guide screen",
        ShortcutAction::Shortcuts => "Open this Keyboard shortcuts screen",
        ShortcutAction::Quit => "Quit completely, even when the window hides to the tray",
    }
}

/// One editable action row on the Keyboard shortcuts screen: label/description on the left,
/// current keycap (or recording prompt), optional global enable switch and Change button.
fn shortcut_action_row(s: &AppState, action: ShortcutAction, k: &Kit, p: &Pal) -> El {
    let sc = &s.settings().shortcuts;
    let slug = action_slug(action);
    let recording = s.recording_shortcut == Some(action);
    let enabled = sc.is_enabled(action);
    let raw = sc.binding(action);
    let display = display_binding(raw);
    let is_global = action == ShortcutAction::GlobalPlayPause;

    let mut title_row = row()
        .gap(Space::SM)
        .center_y()
        .child(text(action.label()).font(k.ty.ui_medium).color(p.text));
    if is_global {
        title_row = title_row.child(pill(
            "Global",
            p.purple.alpha(0.16),
            p.purple_text(),
            k.ty.small,
        ));
    }
    if !enabled {
        title_row = title_row.child(pill("Disabled", p.card, p.muted, k.ty.small));
    }
    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::XXS)
        .child(title_row)
        .child(
            text(action_description(action))
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );

    let shortcut_el = if recording {
        text("Press a key combination\u{2026} (Esc cancels)")
            .key(format!("shortcut-recording-{slug}"))
            .font(k.ty.small)
            .color(p.accent_text())
            .nowrap()
    } else {
        let label = if display.is_empty() {
            "Not set".to_string()
        } else {
            display.clone()
        };
        keycap(&label, k, p)
    };

    let mut right = row()
        .gap(Space::SM)
        .center_y()
        .shrink_by(0.0)
        .child(shortcut_el);
    if is_global {
        let on = sc.global_play_pause_enabled;
        right = right
            .child(text("Enabled").font(k.ty.small).color(p.muted).nowrap())
            .child(
                Switch::new(on)
                    .label("Enabled")
                    .hide_label()
                    .on_toggle(move |s: &mut AppState| {
                        let next = !on;
                        if !next {
                            s.shortcut_error = None;
                            s.update_settings(move |st| {
                                st.shortcuts.global_play_pause_enabled = false;
                            });
                            return;
                        }
                        // Enabling uses the same conflict rules as recording a shortcut.
                        let shortcuts = s.settings().shortcuts.clone();
                        let binding = shortcuts
                            .binding(ShortcutAction::GlobalPlayPause)
                            .trim()
                            .to_string();
                        if binding.is_empty() {
                            s.shortcut_error = Some(
                                "Set a shortcut for Global Play / Pause before enabling it."
                                    .into(),
                            );
                            return;
                        }
                        if let Some(other) = shortcuts
                            .enabled_conflict(ShortcutAction::GlobalPlayPause, &binding)
                        {
                            let shown = display_binding(&binding);
                            s.shortcut_error = Some(format!(
                                "Global Play / Pause can't be enabled: \"{}\" is already used by {}. Change one of them first.",
                                shown,
                                other.label()
                            ));
                            return;
                        }
                        s.shortcut_error = None;
                        s.update_settings(move |st| {
                            st.shortcuts.global_play_pause_enabled = true;
                        });
                    })
                    .build(k)
                    .key("shortcut-global-enabled"),
            );
    }
    let change_btn = Button::new(if recording {
        "Recording\u{2026}"
    } else {
        "Change"
    })
    .variant(if recording {
        ButtonVariant::Submit
    } else {
        ButtonVariant::Outline
    })
    .control_size(ControlSize::Small)
    .icon(&widgets::KEYBOARD)
    .on_press(move |s: &mut AppState| {
        if s.recording_shortcut == Some(action) {
            s.recording_shortcut = None;
        } else {
            s.recording_shortcut = Some(action);
        }
        s.shortcut_error = None;
    })
    .build(k)
    .key(format!("shortcut-change-{slug}"));
    right = right.child(change_btn);

    row()
        .key(format!("shortcut-row-{slug}"))
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .padding(Space::MD)
        .radius(Radius::LG)
        .fill(if recording { p.selected_fill() } else { p.card })
        .border(
            if recording { 1.5 } else { 1.0 },
            if recording { p.accent } else { p.border_soft },
        )
        .child(left)
        .child(right)
}

/// Keyboard shortcuts screen: a prominent Play/Pause button, editable per-action bindings
/// (with recording + error banner) and a fixed reference card.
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
                    s.recording_shortcut = None;
                    s.shortcut_error = None;
                    sync_drafts(s);
                })
                .build(k)
                .key("shortcuts-open-help"),
        );

    let sc = &s.settings().shortcuts;
    let global_enabled = sc.global_play_pause_enabled;
    let global_display = shortcut_display(s, ShortcutAction::GlobalPlayPause);
    let playback_hint = if !global_enabled {
        "Global Play / Pause is disabled. Turn it on in the Global Play / Pause row below to play or pause while the window is hidden to the tray."
    } else if global_display.is_empty() {
        "No global Play / Pause shortcut is set. Click Change in the Global Play / Pause row below to record one."
    } else {
        "Works even when the window is minimized to the tray using the global shortcut below, the tray menu\u{2019}s Play / Pause item, or the media Play / Pause key."
    };
    let global_row = if global_enabled && !global_display.is_empty() {
        row()
            .key("shortcuts-global-summary")
            .gap(Space::XS)
            .center_y()
            .child(keycap(&global_display, k, p))
            .child(
                text("Global \u{2014} works while the window is hidden to the tray")
                    .font(k.ty.small)
                    .color(p.faint),
            )
    } else {
        row()
            .key("shortcuts-global-summary")
            .gap(Space::XS)
            .center_y()
            .child(pill(
                if global_enabled {
                    "Not set"
                } else {
                    "Disabled"
                },
                p.card,
                p.muted,
                k.ty.small,
            ))
            .child(
                text(if global_enabled {
                    "No global shortcut is bound"
                } else {
                    "Global shortcut is turned off"
                })
                .font(k.ty.small)
                .color(p.faint),
            )
    };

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
        .child(text(playback_hint).font(k.ty.ui).color(p.muted).wrap())
        .child(global_row);

    let mut rows = col()
        .key("shortcut-rows")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM);
    for action in ShortcutAction::ALL {
        rows = rows.child(shortcut_action_row(s, action, k, p));
    }

    let reset_btn = Button::new("Reset to defaults")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .icon(&widgets::REFRESH)
        .help("Restore every shortcut to its default binding")
        .on_press(|s: &mut AppState| {
            s.update_settings(|st| st.shortcuts.reset_defaults());
            s.recording_shortcut = None;
            s.shortcut_error = None;
        })
        .build(k)
        .key("shortcuts-reset-defaults");

    let actions_card = col()
        .key("shortcuts-actions-card")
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
                .gap(Space::MD)
                .center_y()
                .child(
                    text("Configurable shortcuts")
                        .font(k.ty.ui_medium)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(reset_btn),
        )
        .child(
            text(
                "Changes save immediately. Click Change, then press a key combination; Esc cancels recording. Media keys are fixed (Media Play/Pause, Next, Previous). Esc closes dialogs or clears selection.",
            )
            .font(k.ty.small)
            .color(p.muted)
            .wrap(),
        )
        .child(rows);

    let fixed = shortcut_card(
        k,
        p,
        "Fixed keys & gestures",
        &[
            ("Media Play/Pause", "Play / Pause (hardware media key)"),
            ("Media Next", "Next track"),
            ("Media Previous", "Previous track"),
            (
                "Esc",
                "Cancel recording, close a menu or dialog, close the Theme maker (in Appearance), clear selection or go back",
            ),
            (
                "Delete",
                "Remove selected Library tracks (after confirmation) or the selected Scene Playlist item",
            ),
            (
                "Click a pane",
                "Select it (accent outline and header highlight)",
            ),
            (
                "Drag pane header",
                "Redock or split the pane; the accent preview shows where it lands",
            ),
            (
                "Click empty space",
                "Clear the Library or Scene Playlist selection (Esc does the same)",
            ),
        ],
    );

    let mut content = col()
        .key("shortcuts-content")
        .w_full()
        .max_w(Widths::HELP_CONTENT)
        .gap(Space::LG)
        .padding(Space::XXL)
        .child(header);

    if let Some(err) = &s.shortcut_error {
        content = content.child(
            col()
                .key("shortcuts-error")
                .role("alert")
                .label(err.clone())
                .w_full()
                .min_w(0.0)
                .gap(Space::XS)
                .padding(Space::LG)
                .radius(Radius::LG)
                .fill(p.red.alpha(0.12))
                .border(1.0, p.red.alpha(0.65))
                .child(
                    row()
                        .gap(Space::SM)
                        .center_y()
                        .child(icon(&widgets::WARNING, 14.0).color(p.red_text()))
                        .child(
                            text("Shortcut problem")
                                .font(k.ty.ui_medium)
                                .color(p.red_text()),
                        ),
                )
                .child(
                    text(err.clone())
                        .key("shortcuts-error-text")
                        .font(k.ty.small)
                        .color(p.text)
                        .wrap(),
                ),
        );
    }

    content = content
        .child(playback_card)
        .child(actions_card)
        .child(fixed);

    scroll_screen("screen-shortcuts", "shortcuts-scroll", p, content, k)
}
