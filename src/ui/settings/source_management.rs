//! Settings → OBS: the Automatic source management switch card (`auto_source_card`) and the
//! separate Scene exclusions card (`scene_exclusions_card`) listing every OBS scene in order
//! then stale saved exclusions, with live per-scene source status and Include/Exclude toggles.
//! Purely snapshot-driven: no timers, animations or background work, so an idle settings screen
//! stays idle.

use std::rc::Rc;

use rune::{col, el, icon, row, text, Color, Cursor, El, Tx};
use rune_kit::Kit;

use super::super::theme::{Heights, Pal, Radius, Space};
use super::super::widgets::{self, *};
use super::super::AppState;
use super::common::{card, divider, setting_row};
use crate::api::{set_scene_excluded, ObsSourcePresence, Playlist, Snapshot};

/// Live status of the active route's OBS source in one scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SceneSourceStatus {
    /// The scene is excluded from automatic source management.
    Excluded,
    /// A top-level scene item of the source exists and is enabled.
    Present,
    /// The source exists in the scene but every matching item is disabled in OBS.
    DisabledInObs,
    /// No top-level scene item of the source exists in the scene.
    Missing,
    /// The scene has no bound playlist or an empty playlist, so automatic
    /// management skips it.
    NoSongs,
    /// A saved exclusion names a scene OBS no longer reports (still shown so it
    /// can be un-excluded).
    NotInObs,
}

impl SceneSourceStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            SceneSourceStatus::Excluded => "Excluded",
            SceneSourceStatus::Present => "Present",
            SceneSourceStatus::DisabledInObs => "Disabled in OBS",
            SceneSourceStatus::Missing => "Not present",
            SceneSourceStatus::NoSongs => "No songs \u{2014} skipped",
            SceneSourceStatus::NotInObs => "Not in OBS",
        }
    }

    fn color(self, p: &Pal) -> Color {
        match self {
            SceneSourceStatus::Excluded => p.muted,
            SceneSourceStatus::Present => p.accent_text(),
            SceneSourceStatus::DisabledInObs => p.amber_text(),
            SceneSourceStatus::Missing => p.faint,
            SceneSourceStatus::NoSongs => p.muted,
            SceneSourceStatus::NotInObs => p.faint,
        }
    }

    /// Subtle wash and border for the compact status badge.
    fn badge_colors(self, p: &Pal) -> (Color, Color) {
        match self {
            SceneSourceStatus::Present => (p.accent.alpha(0.12), p.accent.alpha(0.4)),
            SceneSourceStatus::DisabledInObs => (p.amber.alpha(0.14), p.amber.alpha(0.45)),
            SceneSourceStatus::Excluded => (p.card_hover, p.border),
            SceneSourceStatus::Missing
            | SceneSourceStatus::NoSongs
            | SceneSourceStatus::NotInObs => (p.card, p.border_soft),
        }
    }
}

/// True when `scene` has a bound playlist with at least one track (a "song-bearing"
/// scene that automatic source management targets).
pub(super) fn scene_has_songs(playlists: &[Playlist], scene: &str) -> bool {
    scene_track_count(playlists, scene) > 0
}

/// Number of tracks in `scene`'s bound playlist (0 when unbound or empty).
pub(super) fn scene_track_count(playlists: &[Playlist], scene: &str) -> usize {
    playlists
        .iter()
        .find(|pl| pl.scene.as_deref() == Some(scene))
        .map_or(0, |pl| pl.items.len())
}

/// Secondary line under a scene name: track count, or the empty/stale explanation.
pub(super) fn scene_subline(in_obs: bool, track_count: usize) -> String {
    if !in_obs {
        "Not in OBS".to_string()
    } else if track_count == 0 {
        "No songs yet".to_string()
    } else {
        widgets::plural(track_count, "track")
    }
}

/// Summary of excluded OBS scenes ("No scenes excluded", "1 of 4 scenes excluded",
/// "All 2 scenes excluded"), with saved exclusions whose scene OBS no longer reports counted
/// separately so stale names never inflate the OBS scene total.
pub(super) fn exclusions_summary(obs_total: usize, obs_excluded: usize, stale: usize) -> String {
    if obs_excluded == 0 {
        return if stale > 0 {
            format!("{} not in OBS", widgets::plural(stale, "saved exclusion"))
        } else {
            "No scenes excluded".to_string()
        };
    }
    let mut summary = if obs_total <= 1 {
        format!("{} excluded", widgets::plural(obs_excluded, "scene"))
    } else if obs_excluded >= obs_total {
        format!("All {obs_total} scenes excluded")
    } else {
        format!("{obs_excluded} of {obs_total} scenes excluded")
    };
    if stale > 0 {
        summary.push_str(&format!(" \u{00b7} {stale} not in OBS"));
    }
    summary
}

/// Scenes shown in the exclusion list: every OBS scene in order, followed by saved
/// exclusions whose scene OBS no longer reports (so stale names can be un-excluded).
pub(super) fn exclusion_scenes(scenes: &[String], excluded: &[String]) -> Vec<String> {
    let mut out: Vec<String> = scenes.to_vec();
    for name in excluded {
        if !out.iter().any(|existing| existing == name) {
            out.push(name.clone());
        }
    }
    out
}

/// Per-scene source status shown beside each scene's exclusion toggle. A stale saved
/// exclusion wins (so it can be un-excluded), then an excluded scene, then scenes
/// without songs (skipped), then the live OBS presence (disabled never claims
/// "Present").
pub(super) fn scene_source_status(
    scene: &str,
    in_obs: bool,
    excluded: bool,
    has_songs: bool,
    presence: &ObsSourcePresence,
) -> SceneSourceStatus {
    if !in_obs {
        return SceneSourceStatus::NotInObs;
    }
    if excluded {
        return SceneSourceStatus::Excluded;
    }
    if !has_songs {
        return SceneSourceStatus::NoSongs;
    }
    if presence.disabled_in(scene) {
        return SceneSourceStatus::DisabledInObs;
    }
    if presence.present_in(scene) {
        return SceneSourceStatus::Present;
    }
    SceneSourceStatus::Missing
}

/// Colored switch track shared by the Automatic source management toggle and each scene's
/// Include/Exclude toggle.
fn switch_track(p: &Pal, on: bool) -> El {
    let mut track = row()
        .w(Space::XXL)
        .h(Space::LG)
        .px(Space::XXS)
        .radius(Radius::PILL)
        .center_y()
        .fill(if on { p.accent } else { p.card_hover })
        .border(1.0, if on { p.accent } else { p.border });
    if on {
        track = track
            .child(el().grow(1.0))
            .child(dot(p.on_accent(), Space::MD));
    } else {
        track = track.child(dot(p.muted, Space::MD)).child(el().grow(1.0));
    }
    track
}

/// Visible state word of a scene's Include switch: checked/on (the default) means the scene is
/// included; turned off means the scene is excluded from automatic source management.
pub(super) fn exclusion_toggle_label(excluded: bool) -> &'static str {
    if excluded {
        "Excluded"
    } else {
        "Included"
    }
}

/// Accessible name of a scene's Include switch; on/off state is carried by `checked`.
pub(super) fn exclusion_toggle_role_label(scene: &str) -> String {
    format!("Include {scene}")
}

/// Tooltip of a scene's Include switch: names the action toggling it performs from the current
/// state (turning it off excludes the scene; turning it on includes it again).
pub(super) fn exclusion_toggle_help(scene: &str, excluded: bool, in_obs: bool) -> String {
    if excluded {
        if in_obs {
            format!(
                "Include \u{201c}{scene}\u{201d} in automatic source management and playback again"
            )
        } else {
            format!(
                "\u{201c}{scene}\u{201d} is not in OBS \u{2014} turn Include on to forget this saved exclusion"
            )
        }
    } else {
        format!(
            "Exclude \u{201c}{scene}\u{201d} from automatic source management and playback, hide it from the Scenes panel and Scene Playlist, and remove the app\u{2019}s source from it"
        )
    }
}

/// Polished Include switch for one scene row: checked/on by default (scene included), off means
/// excluded. A small switch track plus a state label, selected/unselected wash, hover/press
/// overlays, focusability, role="switch" + checked + label, and Enter/Space activation through
/// `widgets::key_activate`.
fn scene_exclude_toggle(
    k: &Kit,
    p: &Pal,
    key: String,
    scene: &str,
    excluded: bool,
    in_obs: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> El {
    let included = !excluded;
    let visible = exclusion_toggle_label(excluded);
    let help = exclusion_toggle_help(scene, excluded, in_obs);
    let toggle_fn: Rc<dyn Fn(&mut AppState)> = Rc::new(on_toggle);
    let on_press = Rc::clone(&toggle_fn);
    let on_key = Rc::clone(&toggle_fn);
    let track = switch_track(p, included);
    let toggle = row()
        .key(key)
        .role("switch")
        .label(exclusion_toggle_role_label(scene))
        .checked(included)
        .help(help)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(Heights::SETTINGS_BUTTON_SM)
        .px(Space::SM)
        .gap(Space::SM)
        .center_y()
        .shrink()
        .radius(Radius::PILL)
        .fill(if included { p.selected_fill() } else { p.card })
        .border(
            if included { 1.5 } else { 1.0 },
            if included { p.accent } else { p.border_soft },
        )
        .hover(p.hover())
        .press(p.press())
        .on_press(move |s: &mut AppState| on_press(s))
        .child(track)
        .child(
            text(visible.to_string())
                .font(k.ty.small_medium)
                .color(if included { p.text } else { p.muted })
                .nowrap(),
        );
    widgets::key_activate(toggle, move |s: &mut AppState, _tx: &mut Tx| on_key(s))
}

/// Compact live-status badge on a scene row.
fn scene_status_badge(k: &Kit, p: &Pal, index: usize, status: SceneSourceStatus) -> El {
    let (fill, border) = status.badge_colors(p);
    row()
        .h(Heights::STATUS_PILL)
        .px(Space::SM)
        .gap(Space::XS)
        .center_y()
        .shrink()
        .radius(Radius::PILL)
        .fill(fill)
        .border(1.0, border)
        .child(dot(status.color(p), Space::SM))
        .child(
            text(status.label().to_string())
                .key(format!("obs-source-status-{index}"))
                .font(k.ty.small_medium)
                .color(status.color(p))
                .nowrap(),
        )
}

/// One scene card row in the exclusion list: scene name + track subline, live status badge,
/// and the Include/Exclude switch.
fn scene_exclusion_row(
    s: &AppState,
    k: &Kit,
    p: &Pal,
    snap: &Snapshot,
    index: usize,
    scene: &str,
) -> El {
    let excluded = s
        .settings()
        .source_excluded_scenes
        .iter()
        .any(|existing| existing == scene);
    let in_obs = snap.obs.scenes.iter().any(|existing| existing == scene);
    let track_count = scene_track_count(&snap.playlists, scene);
    let has_songs = track_count > 0;
    let status = scene_source_status(
        scene,
        in_obs,
        excluded,
        has_songs,
        &snap.obs.source_presence,
    );
    let name = scene.to_string();
    let toggle = move |s: &mut AppState| {
        let scene = name.clone();
        s.update_settings(move |st| {
            set_scene_excluded(&mut st.source_excluded_scenes, &scene, !excluded);
        });
    };
    row()
        .key(format!("obs-source-scene-{index}"))
        .w_full()
        .min_w(0.0)
        .gap(Space::MD)
        .center_y()
        .padding(Space::MD)
        .radius(Radius::MD)
        .fill(if excluded { p.panel_deep } else { p.card })
        .border(1.0, if excluded { p.border } else { p.border_soft })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(Space::XXS)
                .child(
                    text(scene.to_string())
                        .key(format!("obs-source-scene-name-{index}"))
                        .font(k.ty.ui_medium)
                        .color(p.text)
                        .truncate(),
                )
                .child(
                    text(scene_subline(in_obs, track_count))
                        .key(format!("obs-source-tracks-{index}"))
                        .font(k.ty.small)
                        .color(p.muted)
                        .truncate(),
                ),
        )
        .child(scene_status_badge(k, p, index, status))
        .child(scene_exclude_toggle(
            k,
            p,
            format!("obs-source-exclude-{index}"),
            scene,
            excluded,
            in_obs,
            toggle,
        ))
}

/// Compact error callout for a failed automatic source change (`obs.auto_source_error`).
pub(super) fn auto_source_error_row(k: &Kit, p: &Pal, key: &'static str, message: &str) -> El {
    row()
        .key(format!("{key}-row"))
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .items_start()
        .padding(Space::SM)
        .radius(Radius::MD)
        .fill(p.red.alpha(0.08))
        .border(1.0, p.red.alpha(0.5))
        .child(
            el().mt(Space::XXS)
                .child(icon(&widgets::ERROR, 14.0).color(p.red)),
        )
        .child(
            text(message.to_string())
                .key(key)
                .font(k.ty.small)
                .color(p.red_text())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Compact paused hint shown after a manual removal while automatic source
/// management is on (`obs.auto_source_suppressed`).
fn auto_source_paused_row(k: &Kit, p: &Pal) -> El {
    row()
        .key("obs-auto-source-paused-row")
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .items_start()
        .padding(Space::SM)
        .radius(Radius::MD)
        .fill(p.amber.alpha(0.08))
        .border(1.0, p.amber.alpha(0.45))
        .child(
            el().mt(Space::XXS)
                .child(icon(&widgets::WARNING, 14.0).color(p.amber)),
        )
        .child(
            text("Automatic placement paused after manual removal \u{2014} Set up OBS source, switch route, or toggle automatic management to resume.")
                .key("obs-auto-source-paused")
                .font(k.ty.small)
                .color(p.amber_text())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Automatic source management switch card: the master switch plus any auto-sync error and
/// the paused-after-manual-removal hint. Scene exclusions live in their own card below.
pub(super) fn auto_source_card(s: &AppState, k: &Kit, p: &Pal, snap: &Snapshot) -> El {
    let st = s.settings();
    let on = st.auto_manage_obs_source;
    let toggle_fn: Rc<dyn Fn(&mut AppState)> = Rc::new(move |s: &mut AppState| {
        let next = !on;
        s.update_settings(move |st| st.auto_manage_obs_source = next);
    });
    let on_press = Rc::clone(&toggle_fn);
    let on_key = Rc::clone(&toggle_fn);
    let manage_switch = row()
        .key("obs-auto-source-manage")
        .role("switch")
        .label("Automatic source management")
        .checked(on)
        .help(if on {
            "Pause automatic OBS source placement and cleanup"
        } else {
            "Enable automatic OBS source placement and cleanup"
        })
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(Heights::SETTINGS_BUTTON_SM)
        .px(Space::SM)
        .center_y()
        .shrink()
        .radius(Radius::PILL)
        .hover(p.hover())
        .press(p.press())
        .on_press(move |s: &mut AppState| on_press(s))
        .child(switch_track(p, on));
    let manage_switch =
        widgets::key_activate(manage_switch, move |s: &mut AppState, _tx: &mut Tx| {
            on_key(s)
        });
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(Space::SM)
        .child(setting_row(
            k,
            p,
            "Automatic source management",
            Some(
                "Adds and keeps the active route\u{2019}s source in non-excluded scenes that have music, swaps sources when the audio route changes, and keeps scene presence in sync with OBS. It can also start playback when it adds the source to the active scene.",
            ),
            manage_switch,
        ));
    if let Some(err) = snap
        .obs
        .auto_source_error
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        body = body.child(auto_source_error_row(k, p, "obs-auto-source-error", err));
    }
    if snap.obs.auto_source_suppressed {
        body = body.child(auto_source_paused_row(k, p));
    }
    card(p).key("obs-auto-source-card").child(body)
}

/// Scene exclusions card: collapsed by default behind its header toggle (title + count
/// summary). Expanded, it lists all OBS scenes in OBS order followed by stale saved exclusions,
/// with live presence/status and an Include switch per scene (on by default; off excludes).
pub(super) fn scene_exclusions_card(s: &AppState, k: &Kit, p: &Pal, snap: &Snapshot) -> El {
    let st = s.settings();
    let is_excluded = |scene: &str| {
        st.source_excluded_scenes
            .iter()
            .any(|existing| existing.as_str() == scene)
    };
    let listed = exclusion_scenes(&snap.obs.scenes, &st.source_excluded_scenes);
    let obs_excluded = snap
        .obs
        .scenes
        .iter()
        .filter(|scene| is_excluded(scene.as_str()))
        .count();
    let stale_excluded = listed
        .iter()
        .filter(|scene| {
            !snap.obs.scenes.iter().any(|existing| existing == *scene)
                && is_excluded(scene.as_str())
        })
        .count();
    let has_excluded = obs_excluded > 0 || stale_excluded > 0;
    let open = s.obs_scene_exclusions_open;
    let mut header = row()
        .key("obs-scene-exclusions-toggle")
        .role("button")
        .label("Scene exclusions")
        .help(if open {
            "Hide the scene exclusions list"
        } else {
            "Show the scene exclusions list"
        })
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .min_w(0.0)
        .h(Heights::SETTINGS_BUTTON_SM)
        .gap(Space::SM)
        .center_y()
        .radius(Radius::MD)
        .hover(p.hover())
        .press(p.press())
        .on_press(|s: &mut AppState| {
            s.obs_scene_exclusions_open = !s.obs_scene_exclusions_open;
        })
        .child(
            icon(
                if open {
                    &widgets::CHEVRON_DOWN
                } else {
                    &widgets::CHEVRON_RIGHT
                },
                14.0,
            )
            .color(p.muted),
        )
        .child(
            text("Scene exclusions")
                .key("obs-scene-exclusions-title")
                .font(k.ty.ui_medium)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0),
        );
    if !listed.is_empty() {
        header = header.child(
            row()
                .h(Heights::STATUS_PILL)
                .px(Space::SM)
                .center_y()
                .shrink()
                .radius(Radius::PILL)
                .fill(if has_excluded {
                    p.selected_fill()
                } else {
                    p.card
                })
                .border(
                    1.0,
                    if has_excluded {
                        p.accent.alpha(0.4)
                    } else {
                        p.border_soft
                    },
                )
                .child(
                    text(exclusions_summary(
                        snap.obs.scenes.len(),
                        obs_excluded,
                        stale_excluded,
                    ))
                    .key("obs-scene-exclusions-count")
                    .font(k.ty.small_medium)
                    .color(if has_excluded {
                        p.accent_text()
                    } else {
                        p.muted
                    })
                    .nowrap(),
                ),
        );
    }
    let header = widgets::key_activate(header, |s: &mut AppState, _tx: &mut Tx| {
        s.obs_scene_exclusions_open = !s.obs_scene_exclusions_open;
    });
    let mut body = col().w_full().min_w(0.0).gap(Space::SM).child(header);
    if open {
        body = body.child(
            text("Excluded scenes are skipped by automatic source management and music playback, hidden from the Scenes panel and Scene Playlist, and the app\u{2019}s source is removed from them.")
                .key("obs-scene-exclusions-desc")
                .font(k.ty.small)
                .color(p.muted)
                .wrap(),
        );
        if !snap.obs.connected && !listed.is_empty() {
            body = body.child(
                text("OBS is offline \u{2014} showing saved exclusions only.")
                    .key("obs-scene-exclusions-offline")
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap(),
            );
        }
        body = body.child(divider(p));
        if listed.is_empty() {
            let empty = if snap.obs.connected {
                "No scenes reported by OBS."
            } else {
                "Connect to OBS to list scenes."
            };
            body = body.child(
                text(empty)
                    .key("obs-source-exclusion-empty")
                    .font(k.ty.small)
                    .color(p.muted)
                    .wrap(),
            );
        } else {
            let mut list = col()
                .key("obs-source-exclusions")
                .w_full()
                .min_w(0.0)
                .gap(Space::XS);
            for (index, scene) in listed.iter().enumerate() {
                list = list.child(scene_exclusion_row(s, k, p, snap, index, scene));
            }
            body = body.child(list);
        }
    }
    card(p).key("obs-scene-exclusions-card").child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presence(present: &[&str], disabled: &[&str]) -> ObsSourcePresence {
        ObsSourcePresence {
            source_found: true,
            present_scenes: present.iter().map(|s| (*s).to_owned()).collect(),
            disabled_scenes: disabled.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn playlist(scene: Option<&str>, items: Vec<u64>) -> Playlist {
        Playlist {
            id: 1,
            name: scene.unwrap_or("none").to_string(),
            scene: scene.map(str::to_string),
            mode: crate::api::PlaybackMode::Shuffle,
            on_enter: crate::api::OnEnter::Fresh,
            items,
            paused: false,
        }
    }

    #[test]
    fn scene_status_covers_present_disabled_missing_excluded_no_songs_and_stale() {
        let p = presence(&["Scene 1", "Scene 2"], &["Scene 2"]);
        assert_eq!(
            scene_source_status("Scene 1", true, false, true, &p),
            SceneSourceStatus::Present
        );
        assert_eq!(
            scene_source_status("Scene 2", true, false, true, &p),
            SceneSourceStatus::DisabledInObs
        );
        assert_eq!(
            scene_source_status("Scene 3", true, false, true, &p),
            SceneSourceStatus::Missing
        );
        // Excluded wins over the live OBS state.
        assert_eq!(
            scene_source_status("Scene 1", true, true, true, &p),
            SceneSourceStatus::Excluded
        );
        assert_eq!(
            scene_source_status("Scene 2", true, true, true, &p),
            SceneSourceStatus::Excluded
        );
        // Scenes without songs are skipped, not "Not present".
        assert_eq!(
            scene_source_status("Scene 3", true, false, false, &p),
            SceneSourceStatus::NoSongs
        );
        assert_eq!(
            scene_source_status("Scene 1", true, false, false, &p),
            SceneSourceStatus::NoSongs
        );
        // Excluded still shows as Excluded for a songless scene that is in OBS.
        assert_eq!(
            scene_source_status("Scene 3", true, true, false, &p),
            SceneSourceStatus::Excluded
        );
        // A saved exclusion whose scene OBS no longer reports is shown as stale.
        assert_eq!(
            scene_source_status("Old Scene", false, true, false, &p),
            SceneSourceStatus::NotInObs
        );
        assert_eq!(
            scene_source_status("Old Scene", false, false, true, &p),
            SceneSourceStatus::NotInObs
        );
        // No source at all: every non-excluded scene with songs is missing.
        let none = ObsSourcePresence::default();
        assert_eq!(
            scene_source_status("Scene 1", true, false, true, &none),
            SceneSourceStatus::Missing
        );
        assert_eq!(SceneSourceStatus::Present.label(), "Present");
        assert_eq!(SceneSourceStatus::DisabledInObs.label(), "Disabled in OBS");
        assert_eq!(SceneSourceStatus::Missing.label(), "Not present");
        assert_eq!(SceneSourceStatus::Excluded.label(), "Excluded");
        assert_eq!(
            SceneSourceStatus::NoSongs.label(),
            "No songs \u{2014} skipped"
        );
        assert_eq!(SceneSourceStatus::NotInObs.label(), "Not in OBS");
    }

    #[test]
    fn exclusion_scenes_keep_obs_order_and_append_stale_saved_names() {
        let scenes = vec!["Scene 1".to_string(), "Scene 2".to_string()];
        assert_eq!(exclusion_scenes(&scenes, &[]), scenes);
        let listed = exclusion_scenes(
            &scenes,
            &[
                "Scene 2".to_string(),
                "Old Scene".to_string(),
                "Old Scene".to_string(),
                "Scene 1".to_string(),
            ],
        );
        assert_eq!(
            listed,
            vec![
                "Scene 1".to_string(),
                "Scene 2".to_string(),
                "Old Scene".to_string()
            ]
        );
        // Offline with saved exclusions: stale names still appear so they can be cleared.
        assert_eq!(
            exclusion_scenes(&[], &["Old Scene".to_string()]),
            vec!["Old Scene".to_string()]
        );
        assert!(exclusion_scenes(&[], &[]).is_empty());
    }

    #[test]
    fn scene_has_songs_requires_bound_playlist_with_items() {
        let playlists = vec![
            playlist(Some("Scene 1"), vec![1, 2]),
            playlist(Some("Scene 2"), vec![]),
            playlist(None, vec![3]),
        ];
        assert!(scene_has_songs(&playlists, "Scene 1"));
        assert!(!scene_has_songs(&playlists, "Scene 2"));
        assert!(!scene_has_songs(&playlists, "Scene 3"));
        assert!(!scene_has_songs(&playlists, ""));
        assert!(!scene_has_songs(&[], "Scene 1"));
    }

    #[test]
    fn scene_track_count_and_subline_read_the_bound_playlist() {
        let playlists = vec![
            playlist(Some("Scene 1"), vec![1, 2, 3]),
            playlist(Some("Scene 2"), vec![]),
            playlist(None, vec![9]),
        ];
        assert_eq!(scene_track_count(&playlists, "Scene 1"), 3);
        assert_eq!(scene_track_count(&playlists, "Scene 2"), 0);
        assert_eq!(scene_track_count(&playlists, "Scene 3"), 0);
        assert_eq!(scene_track_count(&playlists, "scene 1"), 0);
        assert_eq!(scene_track_count(&[], "Scene 1"), 0);

        assert_eq!(scene_subline(true, 0), "No songs yet");
        assert_eq!(scene_subline(true, 1), "1 track");
        assert_eq!(scene_subline(true, 4), "4 tracks");
        // Stale exclusions explain why the scene is listed instead of showing a count.
        assert_eq!(scene_subline(false, 4), "Not in OBS");
    }

    #[test]
    fn exclusions_summary_counts_obs_scenes_and_stale_ones_separately() {
        assert_eq!(exclusions_summary(4, 0, 0), "No scenes excluded");
        assert_eq!(exclusions_summary(4, 1, 0), "1 of 4 scenes excluded");
        assert_eq!(exclusions_summary(4, 2, 0), "2 of 4 scenes excluded");
        assert_eq!(exclusions_summary(4, 4, 0), "All 4 scenes excluded");
        assert_eq!(exclusions_summary(1, 1, 0), "1 scene excluded");
        assert_eq!(exclusions_summary(0, 0, 0), "No scenes excluded");
        // Stale saved exclusions are reported separately and never inflate the OBS total.
        assert_eq!(
            exclusions_summary(4, 1, 1),
            "1 of 4 scenes excluded \u{00b7} 1 not in OBS"
        );
        assert_eq!(
            exclusions_summary(4, 4, 1),
            "All 4 scenes excluded \u{00b7} 1 not in OBS"
        );
        assert_eq!(exclusions_summary(4, 0, 1), "1 saved exclusion not in OBS");
        assert_eq!(exclusions_summary(0, 0, 1), "1 saved exclusion not in OBS");
        assert_eq!(exclusions_summary(0, 0, 2), "2 saved exclusions not in OBS");
    }

    #[test]
    fn inclusion_toggle_is_on_by_default_and_names_its_action() {
        // Empty source_excluded_scenes means included: the switch is on (checked) and reads
        // "Included"; an excluded scene is off and reads "Excluded".
        assert_eq!(exclusion_toggle_label(false), "Included");
        assert_eq!(exclusion_toggle_label(true), "Excluded");
        assert_eq!(exclusion_toggle_role_label("Scene 1"), "Include Scene 1");

        // Included (checked): toggling off excludes the scene.
        let included_help = exclusion_toggle_help("Scene 1", false, true);
        assert!(included_help.contains("Exclude \u{201c}Scene 1\u{201d}"));
        assert!(included_help.contains("remove the app\u{2019}s source"));
        // Excluded (unchecked): toggling on includes the scene again.
        let excluded_help = exclusion_toggle_help("Scene 1", true, true);
        assert!(excluded_help.contains("Include \u{201c}Scene 1\u{201d}"));
        // A stale saved exclusion is forgotten by turning Include on.
        let stale_help = exclusion_toggle_help("Deleted Scene", true, false);
        assert!(stale_help.contains("turn Include on"));
        assert!(stale_help.contains("forget this saved exclusion"));
    }
}
