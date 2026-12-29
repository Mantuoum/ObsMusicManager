use super::test_support::{TestDir, TestWiring};
use super::*;
use crate::api::{Group, Track, TrackSource};
use std::path::Path;

fn touch(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b"").unwrap();
    p
}

/// Writes a minimal valid 16-bit PCM mono WAV (8 kHz, silence) of `seconds`.
fn write_pcm_wav(path: &Path, seconds: u32) {
    let sample_rate: u32 = 8_000;
    let channels: u16 = 1;
    let bits: u16 = 16;
    let block_align = channels * (bits / 8);
    let data_len = sample_rate * u32::from(block_align) * seconds;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0);
    std::fs::write(path, wav).unwrap();
}

fn local_track(id: TrackId, path: &Path, duration_ms: Option<u64>) -> Track {
    Track {
        id,
        source: TrackSource::Local {
            path: path.to_path_buf(),
        },
        title: format!("Track {id}"),
        channel: None,
        duration_ms,
        group_id: None,
    }
}

fn yt_track(id: TrackId, url: &str) -> Track {
    Track {
        id,
        source: TrackSource::Youtube { url: url.into() },
        title: format!("YT {id}"),
        channel: None,
        duration_ms: Some(120_000),
        group_id: None,
    }
}

fn playlist(
    id: PlaylistId,
    name: &str,
    scene: Option<&str>,
    mode: PlaybackMode,
    on_enter: OnEnter,
    items: &[TrackId],
) -> Playlist {
    Playlist {
        id,
        name: name.into(),
        scene: scene.map(str::to_string),
        mode,
        on_enter,
        items: items.to_vec(),
        paused: false,
    }
}

use crate::api::OnEnter;

/// Baseline settings for tests that exercise VB-Cable route/device behaviour
/// (explicit Cable route; fresh installs now default to the direct OBS plugin).
fn cable_settings() -> Settings {
    Settings {
        audio_route: AudioRoute::Cable,
        ..Settings::default()
    }
}

/// Library with `n` local tracks backed by real (empty) files + one YouTube track.
fn fixture(dir: &Path, n: u64) -> Library {
    let mut tracks = Vec::new();
    for id in 1..=n {
        let p = touch(dir, &format!("track{id}.mp3"));
        tracks.push(local_track(id + 100, &p, Some(180_000)));
    }
    tracks.push(yt_track(200, "https://youtu.be/test200"));
    Library {
        tracks,
        groups: Vec::<Group>::new(),
    }
}

fn set_frames(engine: &mut Engine, frames: u64) {
    engine.frames_played.store(frames, Ordering::Relaxed);
}

/// Simulate the mixer currently counting the engine's loaded voice (set
/// `current_voice_token` to the loaded voice's token): equivalent to the mixer
/// having processed its `Play` or completed a `Transition` swap.
fn mark_mixer_on_current(engine: &mut Engine) {
    let token = engine.current.as_ref().map(|c| c.voice_token).unwrap_or(0);
    engine.mixer_voice_token.store(token, Ordering::Relaxed);
}

/// Emits `AudioEvent::TrackEnded` for the engine's current voice (natural end).
fn end_voice(engine: &mut Engine) {
    let voice_token = engine
        .current
        .as_ref()
        .expect("no current voice to end")
        .voice_token;
    engine.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded { voice_token }));
}

/// Emits `AudioEvent::TrackEnded` with a token that matches no current voice.
fn stale_end(engine: &mut Engine) {
    engine.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: u64::MAX,
    }));
}

fn audio_cmd_kind(c: &AudioCommand) -> &'static str {
    match c {
        AudioCommand::Play { .. } => "play",
        AudioCommand::Stop => "stop",
        AudioCommand::SetPaused(true) => "pause",
        AudioCommand::SetPaused(false) => "resume",
        AudioCommand::FadePause { .. } => "fade_pause",
        AudioCommand::FadeResume { .. } => "fade_resume",
        AudioCommand::SetVolume(_) => "volume",
        AudioCommand::SetDevice(_) => "device",
        AudioCommand::SetRoute(_) => "route",
        AudioCommand::FadeOut { .. } => "fade_out",
        AudioCommand::Transition { .. } => "transition",
        AudioCommand::Shutdown => "shutdown",
    }
}

/// Extract the kinds of the queued main-audio commands for compact assertions.
fn audio_kinds(w: &TestWiring) -> Vec<&'static str> {
    w.audio_cmds().iter().map(audio_cmd_kind).collect()
}

/// Extract the kinds of the queued preview-audio commands.
fn preview_kinds(w: &TestWiring) -> Vec<&'static str> {
    w.preview_cmds().iter().map(audio_cmd_kind).collect()
}

/// Emits `TrackEnded` matching the engine's current preview voice and mixer session.
fn end_preview_voice(engine: &mut Engine) {
    let voice_token = engine
        .preview_current
        .as_ref()
        .expect("no current preview voice to end")
        .voice_token;
    let session = engine.preview_audio_session;
    engine.handle_internal(InternalEvent::PreviewAudio {
        session,
        event: AudioEvent::TrackEnded { voice_token },
    });
}

/// Simulate OBS reporting its current scene (Connected + Scenes) and the mixer
/// having processed the resulting playback start.
fn obs_scene(engine: &mut Engine, scene: &str) {
    engine.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    engine.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec![scene.to_string(), "Other".into()],
        current: Some(scene.to_string()),
    }));
    mark_mixer_on_current(engine);
}

fn logs_contain(engine: &Engine, needle: &str) -> bool {
    engine.logs.iter().any(|l| l.text.contains(needle))
}

/// Wait for the async import worker's LocalScanReady event and handle it (plus
/// any earlier internal events), like the real engine event loop would.
fn pump_until_local_scan(engine: &mut Engine) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for LocalScanReady");
        match engine.ev_rx.recv_timeout(remaining) {
            Ok(InternalEvent::LocalScanReady { scan }) => {
                engine.handle_internal(InternalEvent::LocalScanReady { scan });
                return;
            }
            Ok(ev) => {
                engine.handle_internal(ev);
            }
            Err(_) => panic!("timed out waiting for LocalScanReady"),
        }
    }
}

fn next_internal(engine: &mut Engine) -> InternalEvent {
    engine
        .ev_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("expected an internal event")
}

// ------------------------------------------------------------------ scene activation

#[test]
fn scene_activation_plays_bound_playlist_in_order() {
    let dir = TestDir::new("activate");
    let lib = fixture(dir.path(), 3);
    // Tracks 101, 102, 103 (local files exist).
    let pls = vec![
        playlist(
            1,
            "Play",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102, 101, 103],
        ),
        playlist(
            2,
            "Other",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[103],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");

    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(
        e.playback.track_id,
        Some(102),
        "first item of ordered playlist"
    );
    assert_eq!(e.playback.title, "Track 102");
    assert_eq!(e.playback.duration_ms, Some(180_000));
    assert_eq!(e.playback.position_ms, 0);
    assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
    assert!(e.obs.connected);
    assert!(e.obs.scenes.contains(&"Scene 1".to_string()));
    assert!(logs_contain(
        &e,
        "OBS scene: \"Scene 1\" → playlist \"Play\""
    ));
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert!(e.runtimes.get(&1).unwrap().active);
    assert!(!e.runtimes.get(&2).map(|r| r.active).unwrap_or(false));

    // Repeated identical scene report is ignored (no new audio commands).
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    assert!(audio_kinds(&w).is_empty());
    assert_eq!(e.playback.track_id, Some(102));
}

#[test]
fn scene_without_tracks_is_silent_with_auto_created_playlist() {
    let dir = TestDir::new("no-playlist");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "Play",
        Some("Scene 1"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Nothing Here");

    let pid = e.live_playlist_id().expect("scene playlist auto-created");
    assert_ne!(pid, 1);
    let created = e.playlist(pid).unwrap().clone();
    assert_eq!(created.name, "Nothing Here");
    assert_eq!(created.scene.as_deref(), Some("Nothing Here"));
    assert_eq!(created.mode, PlaybackMode::Shuffle);
    assert_eq!(created.on_enter, OnEnter::Fresh);
    assert!(created.items.is_empty());
    assert!(!created.paused);
    assert!(e.dirty.playlists);

    // Every scene OBS reported has its own playlist (Scenes = [scene, "Other"]).
    assert!(e
        .playlists
        .iter()
        .any(|p| p.scene.as_deref() == Some("Other")));

    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(pid));
    assert_eq!(e.playback.scene.as_deref(), Some("Nothing Here"));
    assert_eq!(e.playback.track_id, None);
    assert!(audio_kinds(&w).is_empty(), "no voice to fade or stop");
    assert!(logs_contain(
        &e,
        "Created playlist \"Nothing Here\" for scene \"Nothing Here\""
    ));
    assert!(logs_contain(
        &e,
        "OBS scene: \"Nothing Here\" → playlist \"Nothing Here\""
    ));
    assert!(!logs_contain(&e, "no playlist"));

    // The same scene reported again never creates a second playlist or logs again.
    let count = e.playlists.len();
    let created_logs = e
        .logs
        .iter()
        .filter(|l| l.text.starts_with("Created playlist"))
        .count();
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Nothing Here".into(),
    }));
    assert_eq!(e.playlists.len(), count);
    assert_eq!(
        e.logs
            .iter()
            .filter(|l| l.text.starts_with("Created playlist"))
            .count(),
        created_logs
    );
}

#[test]
fn scene_switch_saves_position_and_resume_continues() {
    let dir = TestDir::new("resume");
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "Resume",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Resume,
            &[101, 102],
        ),
        playlist(
            2,
            "Other",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // 20 s of audio played.
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 20);
    e.on_tick();
    assert_eq!(
        e.playback.position_ms, 20_000,
        "tick refreshes the published position"
    );

    // Switch away: old playlist remembers (101, 20000) and the voice is stopped.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 101,
            position_ms: 20_000
        })
    );
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.playlist_id, Some(2));
    assert_eq!(e.playback.track_id, Some(102));
    // The new track's Transition (crossfade 500 ms) replaces the old voice
    // without a Stop.
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // Replacing a voice emits no TrackEnded in the mixer, so the very next
    // TrackEnded is the new voice's own natural end (playlist 2 has one item,
    // so it repeats it).
    end_voice(&mut e);
    assert_eq!(
        e.playback.track_id,
        Some(102),
        "natural end of 102 restarts it"
    );
    assert_eq!(
        audio_kinds(&w),
        vec!["resume", "transition"],
        "natural advance fades the next track in (no Stop)"
    );

    // Back to Scene 1: Resume starts 101 at 20 s (the position saved when we left).
    set_frames(&mut e, 0);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 20_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 20_000);
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        None,
        "resume point consumed"
    );
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // Position continues from the offset: +5 s of audio → 25 s.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 25_000);
}

#[test]
fn on_enter_fresh_ignores_saved_position_and_restart_starts_over() {
    let dir = TestDir::new("fresh-restart");
    let lib = fixture(dir.path(), 3);
    let mut pls = vec![
        playlist(
            1,
            "Fresh",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        ),
        playlist(
            2,
            "Restart",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Restart,
            &[101, 102, 103],
        ),
    ];
    pls[1].paused = false;
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());

    // Fresh: play 101, advance manually to 102 (cursor moves), switch away/back.
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.track_id, Some(101));
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    set_frames(&mut e, 48_000); // 1 s
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    // Restart playlist plays 101 from 0 (even though it has no cursor yet).
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 0);
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));

    // Move Restart playlist's seat away and back: it starts from 0 again.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    assert_eq!(
        e.playback.track_id,
        Some(103),
        "Fresh continues after cursor"
    );
    set_frames(&mut e, 48_000 * 30);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(
        e.playback.track_id,
        Some(101),
        "Restart resets cursor and plays first"
    );
    assert_eq!(e.playback.position_ms, 0);

    // Restart also discards a saved resume point.
    e.handle_command(Command::Next); // 102
    set_frames(&mut e, 48_000 * 10);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Other".into(),
    }));
    assert_eq!(
        e.runtimes
            .get(&2)
            .unwrap()
            .saved
            .as_ref()
            .map(|s| s.track_id),
        Some(102)
    );
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.runtimes.get(&2).unwrap().saved, None);
}

#[test]
fn saved_position_of_removed_track_or_missing_file_falls_back_to_fresh() {
    let dir = TestDir::new("resume-invalid");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Resume,
        &[101, 102],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    e.live_scene = Some("S".into());
    e.playback.scene = Some("S".into());
    e.playback.playlist_id = Some(1);
    // Saved track no longer in playlist.
    e.runtimes.entry(1).or_default().saved = Some(ResumePoint {
        track_id: 999,
        position_ms: 5000,
    });
    e.start_for_on_enter(1, None);
    assert_eq!(
        e.playback.track_id,
        Some(101),
        "fallback Fresh starts at index 0"
    );
    assert_eq!(e.playback.position_ms, 0);

    // Saved track in playlist but its file is gone.
    e.stop_voice();
    e.clear_playback_track();
    std::fs::remove_file(dir.path().join("track1.mp3")).unwrap();
    let rt = e.runtimes.entry(1).or_default();
    rt.saved = Some(ResumePoint {
        track_id: 101,
        position_ms: 5000,
    });
    rt.cursor = None;
    rt.last_played = None;
    e.start_for_on_enter(1, None);
    assert_eq!(
        e.playback.track_id,
        Some(102),
        "unplayable saved track skipped"
    );
    assert_eq!(e.playback.position_ms, 0);
}

// ------------------------------------------------------------------ pause

#[test]
fn paused_playlist_stays_silent_on_scene_return_until_unpaused() {
    let dir = TestDir::new("paused");
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "Paused",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        ),
        playlist(
            2,
            "Live",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.state, PlayState::Playing);
    let _ = audio_kinds(&w);

    // Pause via TogglePause: voice fades to silence (pause fade default on),
    // playlist.paused persists.
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert!(e.playlist(1).unwrap().paused);
    assert!(e.dirty.playlists);
    assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

    // Switching away (to a playing playlist) must not wake the held paused voice:
    // the new track starts with an immediate Play (no Transition), unpaused.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.playlist_id, Some(2));
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);

    // Returning to Scene 1 while paused: silent, bound, playlist_id kept, and the
    // paused voice is faded out (scene crossfade instead of a stop).
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(e.playback.scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.track_id, None);
    assert_eq!(audio_kinds(&w), vec!["fade_out"]);

    // Unpausing while its scene is live starts playback (on_enter Fresh → next bag/cursor).
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: false,
    });
    assert!(!e.playlist(1).unwrap().paused);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(e.playback.track_id.is_some());
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

#[test]
fn set_playlist_paused_reflects_live_pause_and_unpause_of_existing_voice() {
    let dir = TestDir::new("pause-cmd");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let track = e.playback.track_id;
    let _ = audio_kinds(&w);

    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: true,
    });
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.track_id, track);
    assert_eq!(audio_kinds(&w), vec!["fade_pause"]);
    // Same value again → no-op.
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: true,
    });
    assert!(audio_kinds(&w).is_empty());

    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: false,
    });
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(
        e.playback.track_id, track,
        "same voice resumed, not restarted"
    );
    assert_eq!(audio_kinds(&w), vec!["fade_resume"]);
}

#[test]
fn paused_resume_playlist_resumes_its_saved_position_when_unpaused() {
    let dir = TestDir::new("paused-resume");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Resume,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 8);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 8_000);

    // Pause the playlist flag while it is not live: its outgoing position is saved
    // when the scene changes, and returning stays silent.
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: true,
    });
    // (pausing while live freezes the voice; now leave the scene)
    let _ = audio_kinds(&w);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Other".into(),
    }));
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 101,
            position_ms: 8_000
        })
    );
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "S".into(),
    }));
    assert_eq!(
        e.playback.state,
        PlayState::Stopped,
        "paused playlist stays silent"
    );
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(audio_kinds(&w).iter().all(|k| *k != "play"));

    // Unpausing while live: Resume resumes track 101 at 8 s.
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: false,
    });
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 8_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 8_000);
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        None,
        "resume point consumed"
    );
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

#[test]
fn pausing_a_non_live_playlist_only_persists_the_flag() {
    let dir = TestDir::new("pause-other");
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "Live",
            Some("S1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "NotLive",
            Some("S2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S1");
    let _ = audio_kinds(&w);
    e.handle_command(Command::SetPlaylistPaused {
        id: 2,
        paused: true,
    });
    assert!(e.playlist(2).unwrap().paused);
    assert!(e.dirty.playlists);
    assert_eq!(
        e.playback.state,
        PlayState::Playing,
        "live playlist unaffected"
    );
    assert!(audio_kinds(&w).is_empty());

    // When Scene 2 becomes live later it stays silent because it is paused.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "S2".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(2));
    assert_eq!(e.playback.track_id, None);
    assert_eq!(
        audio_kinds(&w),
        vec!["fade_out"],
        "going silent on a scene switch uses a fade-out under crossfade"
    );
}

// ------------------------------------------------------------------ transport commands

#[test]
fn ordered_next_prev_stop_and_wrap() {
    let dir = TestDir::new("transport");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(103));
    let _ = audio_kinds(&w);
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(101), "wraps to first");
    let _ = audio_kinds(&w);

    // Prev at position 0 goes to previous index wrapping (101 → 103).
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(103));
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(102));
    let _ = audio_kinds(&w);

    // Prev past 3 s restarts the current track from 0.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 4);
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(102), "same track restarted");
    assert_eq!(e.playback.position_ms, 0);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 0);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // At exactly 3 s or less it goes back normally.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 3);
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // Stop: stops the voice, keeps the playlist, state Stopped.
    e.handle_command(Command::Stop);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(e.playback.scene.as_deref(), Some("S"));
    assert!(e.manual_stopped);
    assert_eq!(audio_kinds(&w), vec!["stop"]);

    // The Stop-induced TrackEnded is swallowed.
    stale_end(&mut e);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(audio_kinds(&w).is_empty());

    // A later Next starts again from where the ordered cursor is.
    e.handle_command(Command::Next);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert!(!e.manual_stopped);
    let _ = audio_kinds(&w);
}

#[test]
fn stop_then_toggle_pause_starts_per_on_enter() {
    let dir = TestDir::new("stop-toggle");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Resume,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // Play 10 s, Stop: position saved as a resume point.
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 10);
    e.handle_command(Command::Stop);
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 101,
            position_ms: 10_000
        })
    );
    assert_eq!(audio_kinds(&w), vec!["stop"]);
    stale_end(&mut e); // stale Stop end

    // TogglePause on a stopped live playlist: not paused flag, starts per on_enter
    // (Resume → 101 at 10 s).
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 10_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 10_000);
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

#[test]
fn toggle_pause_clears_paused_flag_when_starting_from_silence() {
    let dir = TestDir::new("toggle-unpause");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    e.playlists[0].paused = true;
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(audio_kinds(&w).is_empty());

    e.handle_command(Command::TogglePause);
    assert!(!e.playlist(1).unwrap().paused);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

#[test]
fn next_unpauses_and_moves_on_from_a_paused_voice() {
    let dir = TestDir::new("next-paused");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let _ = audio_kinds(&w);
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert!(e.playlist(1).unwrap().paused);
    let _ = audio_kinds(&w);

    e.handle_command(Command::Next);
    assert!(
        !e.playlist(1).unwrap().paused,
        "explicit Next clears paused"
    );
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    // Unpausing + Next: the new Play clears the pause gate and replaces the voice.
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

#[test]
fn stop_then_scene_change_and_back_starts_again() {
    let dir = TestDir::new("stop-scene");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S1"),
        PlaybackMode::Ordered,
        OnEnter::Restart,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S1");
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    e.handle_command(Command::Stop);
    assert_eq!(e.playback.state, PlayState::Stopped);
    let _ = audio_kinds(&w);
    stale_end(&mut e); // stale

    // Same scene notification doesn't restart.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "S1".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);

    // Entering another scene and coming back restarts per on_enter.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "S2".into(),
    }));
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "S1".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(
        e.playback.track_id,
        Some(101),
        "Restart restarts from the top"
    );
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
}

#[test]
fn seek_restarts_current_track_and_preserves_paused_state() {
    let dir = TestDir::new("seek");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let gen0 = e.current.as_ref().unwrap().generation;
    let _ = audio_kinds(&w);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5);
    e.handle_command(Command::Seek {
        position_ms: 30_000,
    });
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101), "same track");
    assert_eq!(e.playback.position_ms, 30_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 30_000);
    assert!(
        e.current.as_ref().unwrap().generation > gen0,
        "new source generation"
    );
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);

    // Seek while paused: the pause gate is set BEFORE Play so the new source
    // starts frozen without sounding even for a moment.
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    let _ = audio_kinds(&w);
    e.handle_command(Command::Seek {
        position_ms: 45_000,
    });
    assert_eq!(
        e.playback.state,
        PlayState::Paused,
        "paused state preserved"
    );
    assert_eq!(e.playback.position_ms, 45_000);
    assert!(e.playlist(1).unwrap().paused);
    assert_eq!(audio_kinds(&w), vec!["pause", "play"]);

    // Seek clamps to the known duration.
    e.handle_command(Command::Seek {
        position_ms: 999_999,
    });
    assert_eq!(e.playback.position_ms, 180_000);
    assert_eq!(audio_kinds(&w), vec!["pause", "play"]);

    // Seek with no loaded track does nothing.
    e.handle_command(Command::Stop);
    let _ = audio_kinds(&w);
    e.handle_command(Command::Seek { position_ms: 1000 });
    assert!(audio_kinds(&w).is_empty());
    assert_eq!(e.playback.state, PlayState::Stopped);
}

// ------------------------------------------------------------------ shuffle / mode toggle

#[test]
fn shuffle_next_cycles_through_all_items_without_boundary_repeat() {
    let dir = TestDir::new("shuffle-next");
    let lib = fixture(dir.path(), 4);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Shuffle,
        OnEnter::Fresh,
        &[101, 102, 103, 104],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let mut seq = vec![e.playback.track_id.unwrap()];
    for _ in 0..15 {
        e.handle_command(Command::Next);
        seq.push(e.playback.track_id.unwrap());
    }
    // Every 4 picks are a full permutation starting from the first pick.
    assert_eq!(seq.len(), 16);
    for cycle in seq.chunks(4) {
        let mut v = cycle.to_vec();
        v.sort_unstable();
        assert_eq!(
            v,
            vec![101, 102, 103, 104],
            "each cycle plays every track once: {seq:?}"
        );
    }
    // No immediate repeat, including across cycle boundaries.
    for w in seq.windows(2) {
        assert_ne!(w[0], w[1], "no immediate repeat: {seq:?}");
    }
}

#[test]
fn shuffle_skips_missing_files_and_removed_tracks() {
    let dir = TestDir::new("shuffle-skip");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Shuffle,
        OnEnter::Fresh,
        &[101, 102, 103, 104],
    )];
    // 104 is not in the library at all (stale item), and remove 102's file.
    std::fs::remove_file(dir.path().join("track2.mp3")).unwrap();
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let mut seen = std::collections::HashSet::new();
    for _ in 0..20 {
        let id = e.playback.track_id.unwrap();
        assert!(
            id == 101 || id == 103,
            "only playable tracks (101, 103), got {id}"
        );
        seen.insert(id);
        e.handle_command(Command::Next);
    }
    assert_eq!(seen.len(), 2, "both playable items are played");

    // Partial skip logs a clear warning without a toast.
    assert!(logs_contain(
        &e,
        "Skipped 1 unavailable file in playlist \"P\""
    ));
    assert!(e.notice.is_none(), "partial skip does not toast on advance");

    // With nothing playable → silent, not stuck, and a warning notice names the
    // missing local files (101, 102 and 103; unknown 104 is ignored).
    std::fs::remove_file(dir.path().join("track1.mp3")).unwrap();
    std::fs::remove_file(dir.path().join("track3.mp3")).unwrap();
    e.handle_command(Command::Next);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(logs_contain(&e, "nothing playable"));
    let notice = e.notice.as_ref().expect("unavailable-files notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert!(
        notice
            .message
            .contains("Playlist \"P\" has nothing playable: 3 local files not found on disk"),
        "{}",
        notice.message
    );
}

#[test]
fn shuffle_prev_uses_history_and_restarts_current_when_empty() {
    let dir = TestDir::new("shuffle-prev");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Shuffle,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let a = e.playback.track_id.unwrap();
    e.handle_command(Command::Next);
    let b = e.playback.track_id.unwrap();
    e.handle_command(Command::Next);
    let c = e.playback.track_id.unwrap();
    assert_eq!(c, e.runtimes.get(&1).unwrap().last_played.unwrap());
    let _ = audio_kinds(&w);

    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(b), "back to previous via history");
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(a));
    let _ = audio_kinds(&w);

    // History exhausted → restart the current track from 0.
    set_frames(&mut e, audio::SAMPLE_RATE as u64);
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(a));
    assert_eq!(e.playback.position_ms, 0);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 0);
    let _ = audio_kinds(&w);

    // Single item playlist: Prev always restarts the same item.
    let (mut e2, _w2) = {
        let pls2 = vec![playlist(
            1,
            "One",
            Some("S"),
            PlaybackMode::Shuffle,
            OnEnter::Fresh,
            &[101],
        )];
        Engine::for_test(
            dir.path().to_path_buf(),
            fixture(dir.path(), 1),
            pls2,
            cable_settings(),
        )
    };
    obs_scene(&mut e2, "S");
    assert_eq!(e2.playback.track_id, Some(101));
    e2.handle_command(Command::Next);
    assert_eq!(e2.playback.track_id, Some(101));
    e2.handle_command(Command::Prev);
    assert_eq!(e2.playback.track_id, Some(101));
}

#[test]
fn live_mode_toggle_keeps_current_track_and_rebuilds_next() {
    let dir = TestDir::new("mode-toggle");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let gen_before = e.current.as_ref().unwrap().generation;
    let _ = audio_kinds(&w);

    // Ordered → Shuffle: current voice untouched, bag rebuilt without 101 first.
    e.handle_command(Command::SetPlaylistMode {
        id: 1,
        mode: PlaybackMode::Shuffle,
    });
    assert!(
        audio_kinds(&w).is_empty(),
        "mode toggle never interrupts the voice"
    );
    assert_eq!(e.current.as_ref().unwrap().generation, gen_before);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert!(e.dirty.playlists);
    let rt = e.runtimes.get(&1).unwrap();
    assert_eq!(rt.bag.len(), 3);
    assert_ne!(
        rt.bag.front().copied(),
        Some(101),
        "current track not first in new bag"
    );
    let expected_next = rt.bag.front().copied().unwrap();

    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(expected_next));

    // Shuffle → Ordered: cursor is set to the current track, next is the item after it.
    let cur_id = expected_next;
    let cur_idx = e
        .playlist(1)
        .unwrap()
        .items
        .iter()
        .position(|&t| t == cur_id)
        .unwrap();
    e.handle_command(Command::SetPlaylistMode {
        id: 1,
        mode: PlaybackMode::Ordered,
    });
    assert_eq!(e.runtimes.get(&1).unwrap().cursor, Some(cur_idx));
    assert!(e.runtimes.get(&1).unwrap().bag.is_empty());
    e.handle_command(Command::Next);
    let after = e.playlist(1).unwrap().items[(cur_idx + 1) % 3];
    assert_eq!(e.playback.track_id, Some(after));

    // Setting the same mode again is a no-op.
    let dirties_before = e.dirty.playlists;
    e.handle_command(Command::SetPlaylistMode {
        id: 1,
        mode: PlaybackMode::Ordered,
    });
    assert_eq!(e.dirty.playlists, dirties_before);
}

// ------------------------------------------------------------------ natural end & failures

#[test]
fn natural_track_end_advances_and_stale_source_failure_is_ignored() {
    let dir = TestDir::new("natural-end");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // A source failure tagged with an old generation is ignored.
    let gen = e.current.as_ref().unwrap().generation;
    e.handle_internal(InternalEvent::Source {
        generation: gen + 100,
        event: SourceEvent::Failed {
            message: "stale".into(),
        },
    });
    assert!(e.pending_source_error.is_none());

    // TrackEnded with no failure → natural end → next track.
    end_voice(&mut e);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert!(e.playback.last_error.is_none());
    assert_eq!(
        audio_kinds(&w),
        vec!["resume", "transition"],
        "natural advance fades the next track in (no Stop needed)"
    );

    // Natural end keeps wrapping.
    end_voice(&mut e);
    assert_eq!(e.playback.track_id, Some(103));
    end_voice(&mut e);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.consecutive_failures, 0);
}

#[test]
fn failure_skips_to_next_then_stops_after_all_failed() {
    let dir = TestDir::new("failures");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // Track 101 fails at the source, then its stream ends.
    let gen = e.current.as_ref().unwrap().generation;
    e.handle_internal(InternalEvent::Source {
        generation: gen,
        event: SourceEvent::Failed {
            message: "yt-dlp exploded".into(),
        },
    });
    assert_eq!(e.pending_source_error.as_ref().map(|(g, _)| *g), Some(gen));
    end_voice(&mut e);
    assert_eq!(e.consecutive_failures, 1);
    assert_eq!(e.playback.last_error.as_deref(), Some("yt-dlp exploded"));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102), "skipped to next");
    assert!(logs_contain(
        &e,
        "Playback failed: \"Track 101\": yt-dlp exploded"
    ));
    let notice = e.notice.as_ref().expect("per-track failure notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(
        notice.message,
        "Playback failed: \"Track 101\": yt-dlp exploded"
    );
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);

    // Track 102 fails as well → limit (2 playable) reached → stop + Error notice.
    let gen2 = e.current.as_ref().unwrap().generation;
    e.handle_internal(InternalEvent::Source {
        generation: gen2,
        event: SourceEvent::Failed {
            message: "decode error".into(),
        },
    });
    end_voice(&mut e);
    assert_eq!(e.consecutive_failures, 2);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(e.playback.last_error.as_deref(), Some("decode error"));
    assert!(logs_contain(&e, "All tracks failed"));
    let notice = e.notice.as_ref().expect("all-failed notice");
    assert_eq!(notice.level, NoticeLevel::Error);
    assert_eq!(
        notice.message,
        "All tracks failed in playlist \"P\" (2 consecutive failures)"
    );
    assert!(
        !audio_kinds(&w).contains(&"play"),
        "no further voice started"
    );

    // A manual command resets the failure counter and tries again.
    e.handle_command(Command::Next);
    assert_eq!(e.consecutive_failures, 0);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert!(e.playback.last_error.is_none());
}

#[test]
fn failure_counter_resets_on_natural_end_and_scene_change() {
    let dir = TestDir::new("failure-reset");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");

    // Fail 101 → moves to 102 (failures = 1).
    let gen = e.current.as_ref().unwrap().generation;
    e.handle_internal(InternalEvent::Source {
        generation: gen,
        event: SourceEvent::Failed {
            message: "boom".into(),
        },
    });
    end_voice(&mut e);
    assert_eq!(e.consecutive_failures, 1);
    assert_eq!(e.playback.track_id, Some(102));

    // 102 ends naturally → counter resets.
    end_voice(&mut e);
    assert_eq!(e.consecutive_failures, 0);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(
        e.playback.last_error.as_deref(),
        Some("boom"),
        "error stays until next user action / scene change"
    );

    // Failure again, then scene switch resets the counter and error.
    let gen = e.current.as_ref().unwrap().generation;
    e.handle_internal(InternalEvent::Source {
        generation: gen,
        event: SourceEvent::Failed {
            message: "boom2".into(),
        },
    });
    end_voice(&mut e);
    assert_eq!(e.consecutive_failures, 1);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Other".into(),
    }));
    assert_eq!(e.consecutive_failures, 0);
    assert!(e.playback.last_error.is_none());
    // And switching back retries from the start of the playlist's on_enter rule.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "S".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
}

#[test]
fn failure_on_last_remaining_track_stops_when_nothing_playable() {
    let dir = TestDir::new("failure-none");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Shuffle,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let gen = e.current.as_ref().unwrap().generation;
    // Delete the file before the failure is processed: nothing playable is left.
    std::fs::remove_file(dir.path().join("track1.mp3")).unwrap();
    e.handle_internal(InternalEvent::Source {
        generation: gen,
        event: SourceEvent::Failed {
            message: "gone".into(),
        },
    });
    end_voice(&mut e);
    // playable_count is now 0 → limit 1 → failure 1 stops with All tracks failed.
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(logs_contain(&e, "All tracks failed"));
    let notice = e.notice.as_ref().expect("all-failed notice");
    assert_eq!(notice.level, NoticeLevel::Error);
    assert!(
        notice
            .message
            .contains("All tracks failed in playlist \"P\""),
        "{}",
        notice.message
    );
}

// ------------------------------------------------------------------ audio device events

#[test]
fn stale_device_error_and_track_ended_do_not_stop_a_newer_voice() {
    let dir = TestDir::new("device-race");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let old_token = e.current.as_ref().unwrap().voice_token;
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // Engine issues a new Play (Next) before it drains the old voice's device
    // failure: `current` moves to the new voice with a fresh token.
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    let new_token = e.current.as_ref().unwrap().voice_token;
    assert_ne!(
        new_token, old_token,
        "every Play/Transition takes a new token"
    );
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // The queued old DeviceError carries the OLD voice token: audio status is
    // updated/logged, but the new current voice keeps playing in the UI.
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
        message: "endpoint lost".into(),
        voice_token: Some(old_token),
    }));
    assert!(!e.audio.device_ok);
    assert_eq!(e.audio.message.as_deref(), Some("endpoint lost"));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.current.as_ref().map(|c| c.voice_token), Some(new_token));
    assert!(logs_contain(&e, "Audio device error: endpoint lost"));
    assert!(!logs_contain(
        &e,
        "Playback stopped because the audio device failed"
    ));

    // A `None` token (no voice ever requested) is stale as well.
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
        message: "no voice".into(),
        voice_token: None,
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.current.as_ref().map(|c| c.voice_token), Some(new_token));

    // The old voice's TrackEnded is ignored as stale too.
    e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: old_token,
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.current.as_ref().map(|c| c.voice_token), Some(new_token));
    assert!(
        audio_kinds(&w).is_empty(),
        "no restart / advance triggered by the stale end"
    );

    // A DeviceError matching the new voice still stops playback as before.
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
        message: "new endpoint lost".into(),
        voice_token: Some(new_token),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(e.current.is_none());
    assert!(logs_contain(
        &e,
        "Playback stopped because the audio device failed"
    ));
    // Its TrackEnded (and the old one) are ignored once the voice is gone.
    e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: new_token,
    }));
    e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: old_token,
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(audio_kinds(&w).is_empty());
}

#[test]
fn device_started_and_error_update_audio_view() {
    let dir = TestDir::new("audio-events");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let _ = audio_kinds(&w);

    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceStarted {
        name: "CABLE Input (VB-Audio Virtual Cable)".into(),
    }));
    assert_eq!(e.audio.device_name, "CABLE Input (VB-Audio Virtual Cable)");
    assert!(e.audio.device_ok);
    assert_eq!(e.audio.message, None);
    assert!(logs_contain(&e, "Audio output started"));

    // Device loss while a voice is active: stop the voice, do NOT count a failure,
    // do NOT start the next track. The following TrackEnded is ignored by token.
    let active_token = e.current.as_ref().unwrap().voice_token;
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
        message: "device removed".into(),
        voice_token: Some(active_token),
    }));
    assert!(!e.audio.device_ok);
    assert_eq!(e.audio.message.as_deref(), Some("device removed"));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(e.consecutive_failures, 0);
    assert_eq!(e.playback.last_error, None);
    assert!(logs_contain(&e, "Audio device error: device removed"));

    stale_end(&mut e);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(
        audio_kinds(&w).is_empty(),
        "no restart / no spin after device loss"
    );

    // Recovery: DeviceStarted clears the message; user Next plays again.
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceStarted {
        name: "CABLE Input".into(),
    }));
    assert!(e.audio.device_ok);
    assert_eq!(e.audio.message, None);
    e.handle_command(Command::Next);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // DeviceError with no active voice: just updates the audio view.
    e.handle_command(Command::Stop);
    let _ = audio_kinds(&w);
    stale_end(&mut e); // stale stop end
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
        message: "gone".into(),
        voice_token: None,
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
}

// ------------------------------------------------------------------ stale ends

#[test]
fn replacing_a_voice_needs_no_stop_and_stale_ends_never_swallow_real_ends() {
    // Mixer semantics: Play replaces an active voice immediately and silently
    // (no TrackEnded). So switching tracks never sends Stop and never expects a
    // stale end; the next TrackEnded is always the new voice's own end.
    let dir = TestDir::new("stale-ends");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(
        audio_kinds(&w),
        vec!["resume", "transition"],
        "no Stop before replacement (track fade Transition)"
    );

    // The very next TrackEnded belongs to the new voice → advances to 103.
    end_voice(&mut e);
    assert_eq!(e.playback.track_id, Some(103));
    let _ = audio_kinds(&w);

    // Rapid Next presses: each Play replaces the previous voice silently.
    e.handle_command(Command::Next); // 101
    e.handle_command(Command::Next); // 102
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(
        audio_kinds(&w),
        vec!["resume", "transition", "resume", "transition"]
    );
    end_voice(&mut e);
    assert_eq!(
        e.playback.track_id,
        Some(103),
        "only one end was pending for 102"
    );
    let _ = audio_kinds(&w);

    // Stop: one Stop is sent and the engine forgets the voice. The fade-out
    // TrackEnded (and any other stray TrackEnded while idle) is ignored.
    e.handle_command(Command::Stop);
    assert!(e.current.is_none());
    assert_eq!(audio_kinds(&w), vec!["stop"]);
    stale_end(&mut e); // fade-out end
    stale_end(&mut e); // stray
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert!(!audio_kinds(&w).contains(&"play"), "nothing restarted");
}

// ------------------------------------------------------------------ library/playlist commands

#[test]
fn import_local_files_command_adds_dedupes_and_marks_dirty() {
    let dir = TestDir::new("import-cmd");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let a = touch(dir.path(), "New Song.MP3");
    let b = touch(dir.path(), "notes.txt");
    let c = dir.path().join("nope.wav");

    e.handle_command(Command::ImportLocalFiles(vec![a.clone(), b, c, a.clone()]));
    pump_until_local_scan(&mut e);
    assert_eq!(e.library.tracks.len(), 3, "2 fixture tracks + 1 imported");
    assert!(e.dirty.library);
    let added = e
        .library
        .tracks
        .iter()
        .find(|t| t.title == "New Song")
        .unwrap();
    assert_eq!(added.id, 201);
    assert!(logs_contain(
        &e,
        "Imported 1 track (skipped 1 duplicate, 1 unsupported file, 1 missing/unreadable)"
    ));
    let notice = e.notice.clone().expect("import success notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.seq, 1);
    assert!(
        notice.message.starts_with("Imported 1 track"),
        "{}",
        notice.message
    );
    assert!(notice.message.contains("3 skipped"), "{}", notice.message);

    // Importing the same file again: duplicate only, stays not-quite-dirty (already dirty here).
    e.dirty.library = false;
    e.handle_command(Command::ImportLocalFiles(vec![a]));
    pump_until_local_scan(&mut e);
    assert_eq!(e.library.tracks.len(), 3);
    assert!(!e.dirty.library, "no change → no save scheduled");
    assert!(logs_contain(&e, "Imported 0 tracks (skipped 1 duplicate)"));
    let notice = e.notice.clone().expect("duplicate-only info notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.seq, 2);
    assert_eq!(notice.message, "Already in library: 1 duplicate");
}

#[test]
fn import_zero_added_publishes_error_notice_and_empty_scan_is_info() {
    let dir = TestDir::new("import-notice");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let notes = touch(dir.path(), "notes.txt");
    let missing = dir.path().join("missing.wav");

    // Nothing added because everything was skipped → Error notice with counts and
    // readable examples (full text, not just the log).
    e.handle_command(Command::ImportLocalFiles(vec![notes, missing]));
    pump_until_local_scan(&mut e);
    assert_eq!(e.library.tracks.len(), 2, "only fixture tracks remain");
    assert!(!e.dirty.library);
    let notice = e.notice.clone().expect("error notice");
    assert_eq!(notice.level, NoticeLevel::Error);
    assert_eq!(notice.seq, 1);
    assert!(
        notice.message.contains(
            "Could not import local files: 2 skipped (1 unsupported file, 1 missing/unreadable)"
        ),
        "{}",
        notice.message
    );
    assert!(notice.message.contains("notes.txt"), "{}", notice.message);
    assert!(notice.message.contains("missing.wav"), "{}", notice.message);

    // An empty folder produces no files and no skips → Info notice, no error.
    e.handle_command(Command::ImportLocalFiles(vec![empty]));
    pump_until_local_scan(&mut e);
    let notice = e.notice.clone().expect("info notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.seq, 2);
    assert_eq!(notice.message, "No supported audio files found");

    // No paths is a pure no-op: no new notice, no event.
    e.handle_command(Command::ImportLocalFiles(Vec::new()));
    assert_eq!(e.notice.as_ref().unwrap().seq, 2);
    assert!(e.ev_rx.try_recv().is_err());
}

#[test]
fn duplicate_only_import_publishes_info_notice_and_logs() {
    let dir = TestDir::new("import-duplicate-only");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let first = touch(dir.path(), "first.mp3");
    let second = touch(dir.path(), "second.mp3");

    // Import both once: Success notice, plain plural skip-free log.
    e.handle_command(Command::ImportLocalFiles(vec![
        first.clone(),
        second.clone(),
    ]));
    pump_until_local_scan(&mut e);
    assert!(logs_contain(&e, "Imported 2 tracks"));
    let notice = e.notice.clone().expect("success notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, "Imported 2 tracks");
    assert_eq!(notice.seq, 1);

    // Re-import one: duplicate-only is Info, not an error.
    e.dirty.library = false;
    e.handle_command(Command::ImportLocalFiles(vec![first.clone()]));
    pump_until_local_scan(&mut e);
    assert!(logs_contain(&e, "Imported 0 tracks (skipped 1 duplicate)"));
    let notice = e.notice.clone().expect("duplicate-only info notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.seq, 2);
    assert_eq!(notice.message, "Already in library: 1 duplicate");
    assert!(!e.dirty.library);

    // Re-import both: plural duplicates, still Info and no Error text.
    e.handle_command(Command::ImportLocalFiles(vec![first, second]));
    pump_until_local_scan(&mut e);
    assert!(logs_contain(&e, "Imported 0 tracks (skipped 2 duplicates)"));
    let notice = e.notice.clone().expect("duplicate-only info notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.seq, 3);
    assert_eq!(notice.message, "Already in library: 2 duplicates");
    assert!(!notice.message.contains("Could not import"));
    assert!(!logs_contain(&e, "Could not import"));
}

#[test]
fn local_scan_ready_applies_durations_and_marks_dirty() {
    let dir = TestDir::new("import-scan-event");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.dirty.library = false;
    let scan = lib_logic::LocalScan {
        files: vec![
            lib_logic::ScannedLocalFile {
                path: dir.path().join("probed.wav"),
                duration_ms: Some(1_234),
            },
            lib_logic::ScannedLocalFile {
                path: dir.path().join("unprobed.wav"),
                duration_ms: None,
            },
        ],
        unsupported: 0,
        not_files: 0,
        skipped_examples: Vec::new(),
    };
    e.handle_internal(InternalEvent::LocalScanReady { scan });
    assert!(e.dirty.library);
    let probed = e
        .library
        .tracks
        .iter()
        .find(|t| t.title == "probed")
        .expect("probed track added");
    assert_eq!(probed.duration_ms, Some(1_234));
    let unprobed = e
        .library
        .tracks
        .iter()
        .find(|t| t.title == "unprobed")
        .expect("unprobed track added");
    assert_eq!(unprobed.duration_ms, None);
    let notice = e.notice.clone().expect("success notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert!(
        notice.message.starts_with("Imported 2 tracks"),
        "{}",
        notice.message
    );
}

#[test]
fn local_durations_event_updates_library_and_current_playback() {
    let dir = TestDir::new("durations-event");
    let mut lib = fixture(dir.path(), 2);
    // Local fixture tracks have Some(180_000); make both missing durations.
    for t in &mut lib.tracks {
        if t.local_path().is_some() {
            t.duration_ms = None;
        }
    }
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.duration_ms, None);
    e.dirty.library = false;

    // Unknown ids and zero durations are ignored; the playing track's playback
    // view is updated along with the library.
    e.handle_internal(InternalEvent::LocalDurations {
        updates: vec![(101, 12_345), (102, 67_890), (999, 1_000), (101, 0)],
    });
    assert_eq!(e.library.track(101).unwrap().duration_ms, Some(12_345));
    assert_eq!(e.library.track(102).unwrap().duration_ms, Some(67_890));
    assert_eq!(e.playback.duration_ms, Some(12_345));
    assert!(e.dirty.library);
    assert!(logs_contain(&e, "Updated durations for 2 local tracks"));

    // A follow-up update never overwrites an existing duration.
    e.dirty.library = false;
    e.handle_internal(InternalEvent::LocalDurations {
        updates: vec![(101, 99_999)],
    });
    assert_eq!(e.library.track(101).unwrap().duration_ms, Some(12_345));
    assert_eq!(e.playback.duration_ms, Some(12_345));
    assert!(!e.dirty.library);
}

#[test]
fn remove_track_command_cleans_playlists_and_advances_if_playing() {
    let dir = TestDir::new("remove-track");
    let lib = fixture(dir.path(), 3);
    let pls = vec![
        playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102, 103],
        ),
        playlist(
            2,
            "Q",
            Some("S2"),
            PlaybackMode::Shuffle,
            OnEnter::Fresh,
            &[102, 103],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // Remove the playing track 101.
    e.handle_command(Command::RemoveTrack(101));
    assert!(e.library.track(101).is_none());
    assert_eq!(e.playlist(1).unwrap().items, vec![102, 103]);
    assert!(e.dirty.library && e.dirty.playlists);
    // The next track's Play replaces the old voice silently.
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // Remove a non-playing track that is in playlist 2 as well.
    let _ = audio_kinds(&w);
    e.handle_command(Command::RemoveTrack(103));
    assert_eq!(e.playlist(1).unwrap().items, vec![102]);
    assert_eq!(e.playlist(2).unwrap().items, vec![102]);
    assert!(e
        .runtimes
        .get(&2)
        .is_none_or(|r| !r.bag.contains(&103) && !r.history.contains(&103)));
    assert_eq!(e.playback.track_id, Some(102), "playback untouched");
    assert!(audio_kinds(&w).is_empty());
    assert!(logs_contain(
        &e,
        "Removed track \"Track 103\" and from 2 playlists"
    ));

    // Unknown id is a no-op.
    e.dirty.library = false;
    e.handle_command(Command::RemoveTrack(999));
    assert!(!e.dirty.library);
}

#[test]
fn remove_track_of_paused_live_playlist_stays_silent() {
    let dir = TestDir::new("remove-paused");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    let _ = audio_kinds(&w);
    e.handle_command(Command::RemoveTrack(101));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(e.playlist(1).unwrap().paused, "pause flag persists");
    assert_eq!(audio_kinds(&w), vec!["stop"]);
    // Unpausing now starts the remaining track.
    stale_end(&mut e); // stale from stop
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
}

#[test]
fn scenes_events_create_one_playlist_per_scene_and_keep_missing_ones() {
    let dir = TestDir::new("scene-playlists");
    let lib = fixture(dir.path(), 2);
    let settings = Settings {
        default_on_enter: OnEnter::Restart,
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["A".into(), "B".into()],
        current: Some("B".into()),
    }));
    assert_eq!(e.playlists.len(), 2, "one playlist per scene");
    let a = e
        .playlists
        .iter()
        .find(|p| p.scene.as_deref() == Some("A"))
        .cloned()
        .unwrap();
    let b = e
        .playlists
        .iter()
        .find(|p| p.scene.as_deref() == Some("B"))
        .cloned()
        .unwrap();
    assert_eq!(a.name, "A");
    assert_eq!(a.mode, PlaybackMode::Shuffle);
    assert_eq!(a.on_enter, OnEnter::Restart);
    assert!(a.items.is_empty());
    assert!(!a.paused);
    assert_eq!(b.scene.as_deref(), Some("B"));
    assert!(e.dirty.playlists);
    // B is the program scene: live but empty → silent with its playlist id.
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(b.id));
    assert_eq!(e.playback.scene.as_deref(), Some("B"));
    assert!(audio_kinds(&w).is_empty());

    // Put an item in B, then OBS drops B from its scene list: B keeps its
    // playlist and items (never unassigned or deleted), C gets a new one.
    e.handle_command(Command::AddToPlaylist {
        playlist_id: b.id,
        track_ids: vec![101],
    });
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["A".into(), "C".into()],
        current: Some("A".into()),
    }));
    assert!(
        e.playlist(b.id).is_some(),
        "missing scene keeps its playlist"
    );
    assert_eq!(e.playlist(b.id).unwrap().items, vec![101]);
    assert_eq!(e.playlists.len(), 3, "C added, A/B kept");
    let c = e
        .playlists
        .iter()
        .find(|p| p.scene.as_deref() == Some("C"))
        .cloned()
        .unwrap();
    assert_eq!(c.name, "C");
    assert_eq!(e.obs.current_scene.as_deref(), Some("A"));
    assert_eq!(e.playback.playlist_id, Some(a.id));
    assert_eq!(e.playback.state, PlayState::Stopped);

    // A current scene not in the reported list also gets its playlist.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["A".into(), "C".into()],
        current: Some("Hidden".into()),
    }));
    let hidden = e
        .playlists
        .iter()
        .find(|p| p.scene.as_deref() == Some("Hidden"))
        .cloned()
        .expect("current scene outside the list gets a playlist");
    assert_eq!(hidden.name, "Hidden");
    assert_eq!(e.playback.playlist_id, Some(hidden.id));
    assert_eq!(e.obs.scenes, vec!["A".to_string(), "C".to_string()]);

    // A scene first seen only through CurrentScene gets its playlist too.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Z".into(),
    }));
    let z = e
        .playlists
        .iter()
        .find(|p| p.scene.as_deref() == Some("Z"))
        .cloned()
        .expect("CurrentScene creates the scene playlist");
    assert_eq!(z.name, "Z");
    assert_eq!(e.playback.playlist_id, Some(z.id));
    assert_eq!(e.playback.scene.as_deref(), Some("Z"));
    assert_eq!(e.playlists.len(), 5);

    // Re-reporting the same scenes creates nothing new.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec![
            "A".into(),
            "C".into(),
            "Z".into(),
            "Hidden".into(),
            "B".into(),
        ],
        current: Some("Z".into()),
    }));
    assert_eq!(e.playlists.len(), 5);
}

#[test]
fn add_remove_move_playlist_items() {
    let dir = TestDir::new("items");
    let lib = fixture(dir.path(), 4); // ids 101..104 + 200
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    let _ = audio_kinds(&w);

    // Add: duplicates and unknown ids ignored.
    e.dirty.playlists = false;
    e.handle_command(Command::AddToPlaylist {
        playlist_id: 1,
        track_ids: vec![101, 104, 999, 104],
    });
    assert_eq!(e.playlist(1).unwrap().items, vec![101, 102, 103, 104]);
    assert!(e.dirty.playlists);
    e.handle_command(Command::AddToPlaylist {
        playlist_id: 1,
        track_ids: vec![101],
    });
    assert_eq!(e.playlist(1).unwrap().items.len(), 4);
    assert!(
        audio_kinds(&w).is_empty(),
        "adding items never interrupts playback"
    );

    // Move while playing: current track uninterrupted, cursor follows track 102.
    e.dirty.playlists = false;
    e.handle_command(Command::MovePlaylistItem {
        playlist_id: 1,
        from: 0,
        to: 3,
    });
    assert!(
        audio_kinds(&w).is_empty(),
        "moving items never interrupts playback"
    );
    assert_eq!(e.playlist(1).unwrap().items, vec![102, 103, 104, 101]);
    assert_eq!(
        e.runtimes.get(&1).unwrap().cursor,
        Some(0),
        "cursor still on 102"
    );
    assert!(e.dirty.playlists);
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(103));

    // Invalid move (from out of range) → no dirty, no change.
    e.dirty.playlists = false;
    e.handle_command(Command::MovePlaylistItem {
        playlist_id: 1,
        from: 9,
        to: 0,
    });
    assert!(!e.dirty.playlists);
    e.handle_command(Command::MovePlaylistItem {
        playlist_id: 1,
        from: 1,
        to: 1,
    });
    assert!(!e.dirty.playlists, "no-op move is not dirty");

    // Remove the currently playing item (103 at index 1 now): next track's Play
    // replaces the voice silently and continues from the adjusted cursor.
    let _ = audio_kinds(&w);
    e.handle_command(Command::RemoveFromPlaylist {
        playlist_id: 1,
        index: 1,
    });
    assert_eq!(e.playlist(1).unwrap().items, vec![102, 104, 101]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(104), "next after removed");
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // Remove a non-playing item: playback untouched.
    e.dirty.playlists = false;
    let _ = audio_kinds(&w);
    e.handle_command(Command::RemoveFromPlaylist {
        playlist_id: 1,
        index: 2,
    }); // 101
    assert_eq!(e.playlist(1).unwrap().items, vec![102, 104]);
    assert!(e.dirty.playlists);
    assert_eq!(e.playback.track_id, Some(104));
    assert!(audio_kinds(&w).is_empty());

    // Out-of-bounds remove → no-op.
    e.dirty.playlists = false;
    e.handle_command(Command::RemoveFromPlaylist {
        playlist_id: 1,
        index: 9,
    });
    assert!(!e.dirty.playlists);
}

#[test]
fn removing_the_current_track_from_a_paused_playlist_stays_silent() {
    let dir = TestDir::new("items-paused");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    e.handle_command(Command::TogglePause);
    let _ = audio_kinds(&w);
    e.handle_command(Command::RemoveFromPlaylist {
        playlist_id: 1,
        index: 0,
    });
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(e.playlist(1).unwrap().paused);
    assert_eq!(audio_kinds(&w), vec!["stop"]);
}

#[test]
fn group_commands() {
    let dir = TestDir::new("groups");
    let lib = fixture(dir.path(), 3);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::CreateGroup {
        name: "Lo-fi".into(),
        track_ids: vec![101, 102, 999],
    });
    assert_eq!(e.library.groups.len(), 1);
    let gid = e.library.groups[0].id;
    assert_eq!(e.library.track(101).unwrap().group_id, Some(gid));
    assert_eq!(e.library.track(102).unwrap().group_id, Some(gid));
    assert!(e.dirty.library);
    let notice = e.notice.clone().expect("group created notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, "Created group \"Lo-fi\" with 2 tracks");
    assert!(logs_contain(&e, "Created group \"Lo-fi\" with 2 tracks"));

    e.dirty.library = false;
    e.handle_command(Command::RenameGroup {
        id: gid,
        name: "Chill".into(),
    });
    assert_eq!(e.library.group(gid).unwrap().name, "Chill");
    assert!(e.dirty.library);

    e.dirty.library = false;
    e.handle_command(Command::SetGroupCollapsed {
        id: gid,
        collapsed: true,
    });
    assert!(e.library.group(gid).unwrap().collapsed);
    assert!(e.dirty.library);
    e.dirty.library = false;
    e.handle_command(Command::SetGroupCollapsed {
        id: gid,
        collapsed: true,
    });
    assert!(!e.dirty.library, "same value is a no-op");

    e.dirty.library = false;
    e.handle_command(Command::SetTracksGroup {
        track_ids: vec![103],
        group_id: Some(gid),
    });
    assert_eq!(e.library.track(103).unwrap().group_id, Some(gid));
    assert!(e.dirty.library);
    e.handle_command(Command::SetTracksGroup {
        track_ids: vec![101],
        group_id: None,
    });
    assert_eq!(e.library.track(101).unwrap().group_id, None);
    // Unknown group → no change, not dirty.
    e.dirty.library = false;
    e.handle_command(Command::SetTracksGroup {
        track_ids: vec![101],
        group_id: Some(999),
    });
    assert_eq!(e.library.track(101).unwrap().group_id, None);
    assert!(!e.dirty.library);

    e.handle_command(Command::DeleteGroup(gid));
    assert!(e.library.groups.is_empty());
    assert!(e.library.tracks.iter().all(|t| t.group_id.is_none()));
    // Unknown group rename/delete are no-ops.
    e.dirty.library = false;
    e.handle_command(Command::RenameGroup {
        id: 77,
        name: "X".into(),
    });
    e.handle_command(Command::DeleteGroup(77));
    assert!(!e.dirty.library);
}

#[test]
fn create_group_notice_uses_deduplicated_name_and_plural() {
    let dir = TestDir::new("group-notice");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::CreateGroup {
        name: "Chill".into(),
        track_ids: vec![101],
    });
    let notice = e.notice.clone().expect("first group notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, "Created group \"Chill\" with 1 track");

    // Same requested name again: the notice names the stored deduplicated group.
    e.handle_command(Command::CreateGroup {
        name: "Chill".into(),
        track_ids: Vec::new(),
    });
    let notice = e.notice.clone().expect("deduplicated group notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, "Created group \"Chill 2\" with 0 tracks");
    assert_eq!(e.library.groups[1].name, "Chill 2");
}

// ------------------------------------------------------------------ settings & OBS commands

#[test]
fn set_volume_clamps_and_sends_to_audio() {
    let dir = TestDir::new("volume");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::SetVolume(2.5));
    assert_eq!(e.settings.volume, 1.0);
    assert!(e.dirty.settings);
    assert_eq!(audio_kinds(&w), vec!["volume"]);
    e.dirty.settings = false;
    e.handle_command(Command::SetVolume(1.0));
    assert!(!e.dirty.settings, "same volume → not dirty");
    e.handle_command(Command::SetVolume(-1.0));
    assert_eq!(e.settings.volume, 0.0);
    assert!(e.dirty.settings);
    e.handle_command(Command::SetVolume(f32::NAN));
    assert_eq!(e.settings.volume, 0.0, "non-finite value ignored");
}

#[test]
fn update_settings_diffs_obs_device_and_volume() {
    let dir = TestDir::new("update-settings");
    let lib = fixture(dir.path(), 1);
    let initial = Settings {
        output_device: Some("dev-old".into()),
        output_device_name: "Old Device".into(),
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), initial.clone());

    // Unchanged settings (e.g. UI echoes snapshot back) → nothing sent, not dirty.
    e.handle_command(Command::UpdateSettings(Box::new(initial.clone())));
    assert!(w.audio_cmds().is_empty());
    assert!(w.obs_cmds().is_empty());
    assert!(!e.dirty.settings);

    // Volume only.
    let mut s = initial.clone();
    s.volume = 0.25;
    e.handle_command(Command::UpdateSettings(Box::new(s.clone())));
    assert_eq!(e.settings.volume, 0.25);
    assert!(e.dirty.settings);
    assert_eq!(audio_kinds(&w), vec!["volume"]);
    assert!(w.obs_cmds().is_empty());

    // OBS fields → Connect with new config.
    e.dirty.settings = false;
    let mut s = s.clone();
    s.obs_host = " 10.0.0.5 ".into();
    s.obs_port = 4466;
    s.obs_password = "pw".into();
    s.obs_source_name = "Music".into();
    e.handle_command(Command::UpdateSettings(Box::new(s.clone())));
    assert_eq!(e.settings.obs_host, "10.0.0.5", "normalized (trimmed)");
    assert!(e.dirty.settings);
    let obs_cmds = w.obs_cmds();
    assert_eq!(obs_cmds.len(), 1);
    match &obs_cmds[0] {
        ObsCommand::Connect(cfg) => {
            assert_eq!(cfg.host, "10.0.0.5");
            assert_eq!(cfg.port, 4466);
            assert_eq!(cfg.password, "pw");
            assert_eq!(cfg.source_name, "Music");
        }
        other => panic!("expected Connect, got {other:?}"),
    }

    // Output device → SetDevice (and the friendly name is refreshed when the
    // device list can resolve it; here the list is unavailable so we keep what
    // the UI sent for the new device).
    let mut s = s.clone();
    s.output_device = Some("dev-new".into());
    s.output_device_name = "New Device".into();
    e.handle_command(Command::UpdateSettings(Box::new(s.clone())));
    // The friendly name is resolved asynchronously by an `omm-devices` worker;
    // until `OutputDeviceResolved` arrives the UI-sent name is kept.
    assert_eq!(e.settings.output_device.as_deref(), Some("dev-new"));
    assert_eq!(e.settings.output_device_name, "New Device");
    match audio_kinds(&w).as_slice() {
        ["device"] => {}
        other => panic!("expected one device command, got {other:?}"),
    }
    assert!(
        w.obs_cmds().is_empty(),
        "no OBS reconnect when OBS fields unchanged"
    );

    // Changing a non-device field keeps the engine-derived device name even if
    // the UI sent a stale one.
    let mut s = s.clone();
    s.output_device_name = "stale".into();
    s.default_on_enter = OnEnter::Restart;
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.output_device_name, "New Device");
    assert_eq!(e.settings.default_on_enter, OnEnter::Restart);
}

#[test]
fn update_settings_output_device_selection_flag() {
    let dir = TestDir::new("device-selected-flag");
    let lib = fixture(dir.path(), 1);
    let initial = Settings {
        output_device: Some("cable-id".into()),
        output_device_name: "CABLE Input".into(),
        ..cable_settings()
    };
    assert!(!initial.output_device_selected);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), initial);
    let _ = audio_kinds(&w);

    // Explicitly choosing Windows default (None) marks the choice and sends
    // SetDevice(None).
    let mut next = e.settings.clone();
    next.output_device = None;
    next.output_device_name = String::new();
    e.handle_command(Command::UpdateSettings(Box::new(next)));
    assert_eq!(e.settings.output_device, None);
    assert!(e.settings.output_device_selected);
    assert!(e.dirty.settings);
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        AudioCommand::SetDevice(dev) => assert_eq!(*dev, None),
        other => panic!("expected SetDevice(None), got {other:?}"),
    }

    // Volume-only update keeps the explicit Windows-default selection and flag.
    e.dirty.settings = false;
    let mut next = e.settings.clone();
    next.volume = 0.25;
    e.handle_command(Command::UpdateSettings(Box::new(next)));
    assert_eq!(e.settings.volume, 0.25);
    assert_eq!(e.settings.output_device, None);
    assert!(e.settings.output_device_selected);
    assert!(e.dirty.settings);
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(cmds[0], AudioCommand::SetVolume(_)));

    // Unchanged settings echo leaves the flag and audio commands untouched.
    e.dirty.settings = false;
    let echo = e.settings.clone();
    e.handle_command(Command::UpdateSettings(Box::new(echo)));
    assert!(e.settings.output_device_selected);
    assert_eq!(e.settings.output_device, None);
    assert!(!e.dirty.settings);
    assert!(w.audio_cmds().is_empty());

    // Even a stale echo with `output_device_selected = false` and the same
    // output_device must not clear the persisted explicit flag.
    let mut stale_echo = e.settings.clone();
    stale_echo.output_device_selected = false;
    e.handle_command(Command::UpdateSettings(Box::new(stale_echo)));
    assert!(e.settings.output_device_selected);
    assert_eq!(e.settings.output_device, None);
    assert!(!e.dirty.settings);
    assert!(w.audio_cmds().is_empty());

    // Picking a concrete endpoint also sets and keeps the flag.
    let mut next = e.settings.clone();
    next.output_device = Some("other".into());
    next.output_device_name = "Other".into();
    e.handle_command(Command::UpdateSettings(Box::new(next)));
    assert_eq!(e.settings.output_device.as_deref(), Some("other"));
    assert!(e.settings.output_device_selected);
    assert!(e.dirty.settings);
    assert_eq!(audio_kinds(&w), vec!["device"]);
}

#[test]
fn output_device_resolution_event_updates_name_for_current_device_only() {
    let dir = TestDir::new("device-resolve");
    let lib = fixture(dir.path(), 1);
    let initial = Settings {
        output_device: Some("dev-a".into()),
        output_device_name: String::new(),
        ..cable_settings()
    };
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), initial);
    e.dirty.settings = false;

    // Result for an older device selection is stale and ignored.
    e.handle_internal(InternalEvent::OutputDeviceResolved {
        device_id: Some("dev-old".into()),
        name: Some("Old Device".into()),
    });
    assert_eq!(e.settings.output_device_name, "");
    assert!(!e.dirty.settings);

    // Failed enumeration (name None) changes nothing.
    e.handle_internal(InternalEvent::OutputDeviceResolved {
        device_id: Some("dev-a".into()),
        name: None,
    });
    assert_eq!(e.settings.output_device_name, "");
    assert!(!e.dirty.settings);

    // Matching device applies the friendly name, marks settings dirty and logs.
    e.handle_internal(InternalEvent::OutputDeviceResolved {
        device_id: Some("dev-a".into()),
        name: Some("CABLE Input (VB-Audio Virtual Cable)".into()),
    });
    assert_eq!(
        e.settings.output_device_name,
        "CABLE Input (VB-Audio Virtual Cable)"
    );
    assert!(e.dirty.settings);
    assert!(logs_contain(
        &e,
        "Audio output device: CABLE Input (VB-Audio Virtual Cable)"
    ));

    // Same resolved name again is a no-op.
    e.dirty.settings = false;
    let logs_before = e.logs.len();
    e.handle_internal(InternalEvent::OutputDeviceResolved {
        device_id: Some("dev-a".into()),
        name: Some("CABLE Input (VB-Audio Virtual Cable)".into()),
    });
    assert!(!e.dirty.settings);
    assert_eq!(e.logs.len(), logs_before);
}

#[test]
fn changing_output_device_while_playing_resumes_on_new_endpoint() {
    let dir = TestDir::new("device-switch-playing");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let initial = Settings {
        output_device: Some("old".into()),
        output_device_name: "Old".into(),
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, initial);
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);
    let gen_before = e.current.as_ref().unwrap().generation;

    // 12 s of audio played.
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 12);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 12_000);

    // Change output device while playing: SetDevice (the mixer drops the voice
    // silently, no TrackEnded), then the same track restarts at the same offset.
    let mut s = e.settings.clone();
    s.output_device = Some("new".into());
    s.output_device_name = "New".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(audio_kinds(&w), vec!["device", "resume", "play"]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(e.playback.position_ms, 12_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 12_000);
    assert!(
        e.current.as_ref().unwrap().generation > gen_before,
        "fresh source"
    );
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 101,
            position_ms: 12_000
        }),
        "a failed reopen can still resume from here"
    );

    // The next TrackEnded is the restarted voice's own end → advances normally.
    set_frames(&mut e, 0); // mixer resets frames_played on Play
    end_voice(&mut e);
    assert_eq!(e.playback.track_id, Some(102));
    mark_mixer_on_current(&mut e);
    let _ = audio_kinds(&w);

    // Pause, play 3 s, then switch device again: stays paused, gate set BEFORE
    // Play, position preserved.
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 3);
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.position_ms, 3_000);
    let _ = audio_kinds(&w);
    let mut s = e.settings.clone();
    s.output_device = None; // back to the system default device
    s.output_device_name = String::new();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(audio_kinds(&w), vec!["device", "pause", "play"]);
    assert_eq!(
        e.playback.state,
        PlayState::Paused,
        "pause preserved across device change"
    );
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 3_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 3_000);
    assert!(
        e.playlist(1).unwrap().paused,
        "playlist pause flag untouched"
    );
    assert_eq!(e.settings.output_device, None);

    // Changing the device while nothing is loaded just sends SetDevice.
    e.handle_command(Command::Stop);
    let _ = audio_kinds(&w);
    stale_end(&mut e); // Stop fade end: ignored
    let mut s = e.settings.clone();
    s.output_device = Some("third".into());
    s.output_device_name = "Third".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(audio_kinds(&w), vec!["device"]);
    assert_eq!(e.playback.state, PlayState::Stopped);
}

#[test]
fn voice_replace_stop_end_and_device_change_cancel_sources() {
    let dir = TestDir::new("cancel-main");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let initial = Settings {
        output_device: Some("old".into()),
        output_device_name: "Old".into(),
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, initial);
    obs_scene(&mut e, "S");
    let first = Arc::clone(&e.current.as_ref().unwrap().cancel);
    assert!(!first.load(Ordering::Acquire), "active voice not cancelled");
    let _ = audio_kinds(&w);

    // Next with the default 500 ms track crossfade: the outgoing source keeps
    // decoding for the fade and is cancelled only once the fade deadline passes.
    e.handle_command(Command::Next);
    assert!(
        !first.load(Ordering::Acquire),
        "fade-out voice source stays alive during the crossfade"
    );
    let second = Arc::clone(&e.current.as_ref().unwrap().cancel);
    assert!(!second.load(Ordering::Acquire), "new voice not cancelled");
    assert_eq!(e.deferred_cancels.len(), 1);
    e.process_deferred_cancels(Instant::now());
    assert!(
        !first.load(Ordering::Acquire),
        "not cancelled before the fade deadline"
    );
    e.process_deferred_cancels(Instant::now() + Duration::from_secs(2));
    assert!(
        first.load(Ordering::Acquire),
        "fade-out voice source is cancelled after the fade deadline"
    );
    assert!(e.deferred_cancels.is_empty());
    let _ = audio_kinds(&w);

    // Device change cancels the old voice before restarting the same track.
    let mut s = e.settings.clone();
    s.output_device = Some("new".into());
    s.output_device_name = "New".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert!(
        second.load(Ordering::Acquire),
        "device-change voice source is cancelled"
    );
    let third = Arc::clone(&e.current.as_ref().unwrap().cancel);
    assert!(
        !third.load(Ordering::Acquire),
        "restarted voice not cancelled"
    );
    let _ = audio_kinds(&w);

    // Stop cancels the active voice source.
    e.handle_command(Command::Stop);
    assert!(
        third.load(Ordering::Acquire),
        "stopped voice source is cancelled"
    );
    assert!(e.current.is_none());
    let _ = audio_kinds(&w);

    // Natural end (handle_track_ended taking `current`) cancels that source.
    e.start_track(1, 101, 0, false, None);
    let fourth = Arc::clone(&e.current.as_ref().unwrap().cancel);
    assert!(!fourth.load(Ordering::Acquire));
    end_voice(&mut e);
    assert!(
        fourth.load(Ordering::Acquire),
        "ended voice source is cancelled"
    );

    // DeviceError for the active voice cancels its source and clears playback.
    assert!(
        e.current.is_some(),
        "natural end advanced to the next track"
    );
    let active = e.current.as_ref().unwrap();
    let voice_token = active.voice_token;
    let fifth = Arc::clone(&active.cancel);
    assert!(!fifth.load(Ordering::Acquire));
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceError {
        message: "device lost".into(),
        voice_token: Some(voice_token),
    }));
    assert!(
        fifth.load(Ordering::Acquire),
        "device-error voice source is cancelled"
    );
    assert!(e.current.is_none());
}

#[test]
fn track_crossfade_next_defers_source_cancel_and_tick_drains_expired() {
    let dir = TestDir::new("cancel-deferred-tick");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let old = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let before = Instant::now();
    let _ = audio_kinds(&w);

    // Next uses the default 500 ms track fade: Transition, old source still alive.
    e.handle_command(Command::Next);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert!(!old.load(Ordering::Acquire));
    assert_eq!(e.deferred_cancels.len(), 1);
    e.process_deferred_cancels(before);
    assert!(
        !old.load(Ordering::Acquire),
        "the fade deadline is in the future"
    );
    e.process_deferred_cancels(before + Duration::from_millis(500));
    assert!(
        !old.load(Ordering::Acquire),
        "cancellation waits past the fade plus guard"
    );
    e.process_deferred_cancels(before + Duration::from_millis(600));
    assert!(old.load(Ordering::Acquire), "cancelled after the deadline");
    assert!(e.deferred_cancels.is_empty());

    // `on_tick` drains entries whose deadline has passed and keeps future ones.
    let expired = Arc::new(AtomicBool::new(false));
    let pending = Arc::new(AtomicBool::new(false));
    e.deferred_cancels
        .push((Instant::now(), Arc::clone(&expired)));
    e.deferred_cancels.push((
        Instant::now() + Duration::from_secs(60),
        Arc::clone(&pending),
    ));
    e.on_tick();
    assert!(expired.load(Ordering::Acquire));
    assert!(!pending.load(Ordering::Acquire));
    assert_eq!(e.deferred_cancels.len(), 1);
}

#[test]
fn immediate_replacements_and_cut_cancel_sources_immediately() {
    let dir = TestDir::new("cancel-immediate");
    let variants = [
        (
            "no-track-fade",
            Settings {
                track_crossfade: false,
                ..cable_settings()
            },
        ),
        (
            "zero-ms",
            Settings {
                scene_transition_ms: 0,
                ..cable_settings()
            },
        ),
    ];
    for (tag, settings) in variants {
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
        obs_scene(&mut e, "S");
        let old = Arc::clone(&e.current.as_ref().unwrap().cancel);
        let _ = audio_kinds(&w);

        e.handle_command(Command::Next);
        assert!(
            old.load(Ordering::Acquire),
            "{tag}: immediate replacement cancels the old source"
        );
        assert!(e.deferred_cancels.is_empty(), "{tag}: nothing deferred");
        assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag}");
    }

    // Seek always replaces immediately, even with the track fade enabled.
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let old = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let _ = audio_kinds(&w);
    e.handle_command(Command::Seek { position_ms: 5000 });
    assert!(old.load(Ordering::Acquire), "seek cancels the old source");
    assert!(e.deferred_cancels.is_empty());
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);

    // Scene switch with the Cut transition replaces immediately.
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Two",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
    ];
    let settings = Settings {
        scene_transition: SceneTransition::Cut,
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
    obs_scene(&mut e, "Scene 1");
    let old = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let _ = audio_kinds(&w);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert!(
        old.load(Ordering::Acquire),
        "Cut scene switch cancels the old source"
    );
    assert!(e.deferred_cancels.is_empty());
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

#[test]
fn scene_switch_to_silent_scene_defers_fade_out_source_cancel() {
    let dir = TestDir::new("cancel-scene-fade");
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Empty",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    let old = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let _ = audio_kinds(&w);

    // Crossfade to an empty scene: FadeOut, old source stays alive during the fade.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(audio_kinds(&w), vec!["fade_out"]);
    assert!(
        !old.load(Ordering::Acquire),
        "fading-out source stays alive"
    );
    e.process_deferred_cancels(Instant::now());
    assert!(
        !old.load(Ordering::Acquire),
        "still alive before the fade deadline"
    );
    e.process_deferred_cancels(Instant::now() + Duration::from_secs(1));
    assert!(
        old.load(Ordering::Acquire),
        "cancelled after the fade deadline"
    );
    assert!(e.deferred_cancels.is_empty());

    // Cut to the empty scene: immediate Stop and cancel.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    let before = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let _ = audio_kinds(&w);
    let mut s = e.settings.clone();
    s.scene_transition = SceneTransition::Cut;
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    let _ = audio_kinds(&w);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(audio_kinds(&w), vec!["stop"]);
    assert!(
        before.load(Ordering::Acquire),
        "Cut cancels the source immediately"
    );
    assert!(e.deferred_cancels.is_empty());
}

#[test]
fn shutdown_and_drop_cancel_deferred_sources() {
    let dir = TestDir::new("cancel-deferred-shutdown");
    let pls = || {
        vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )]
    };

    let lib = fixture(dir.path(), 2);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls(), cable_settings());
    obs_scene(&mut e, "S");
    let old = Arc::clone(&e.current.as_ref().unwrap().cancel);
    e.handle_command(Command::Next);
    assert!(!old.load(Ordering::Acquire));
    assert_eq!(e.deferred_cancels.len(), 1);
    e.shutdown();
    assert!(
        old.load(Ordering::Acquire),
        "shutdown cancels deferred sources immediately"
    );
    assert!(e.deferred_cancels.is_empty());
    assert!(w
        .audio_cmds()
        .iter()
        .any(|c| matches!(c, AudioCommand::Shutdown)));

    // Dropping the engine also cancels any deferred source.
    let lib = fixture(dir.path(), 2);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls(), cable_settings());
    obs_scene(&mut e, "S");
    let dropped = Arc::clone(&e.current.as_ref().unwrap().cancel);
    e.handle_command(Command::Next);
    assert!(!dropped.load(Ordering::Acquire));
    assert_eq!(e.deferred_cancels.len(), 1);
    drop(e);
    assert!(
        dropped.load(Ordering::Acquire),
        "dropping the engine cancels deferred sources"
    );
}

#[test]
fn obs_request_commands_forward_to_worker() {
    let dir = TestDir::new("obs-cmds");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::RefreshObsScenes);
    e.handle_command(Command::SetupObsSource);
    e.handle_command(Command::ReconnectObs);
    let cmds = w.obs_cmds();
    assert_eq!(cmds.len(), 3);
    assert!(matches!(cmds[0], ObsCommand::RefreshScenes));
    assert!(matches!(
        &cmds[1],
        ObsCommand::SetupSource {
            route: crate::api::AudioRoute::Cable,
        }
    ));
    match &cmds[2] {
        ObsCommand::Connect(cfg) => {
            assert_eq!(cfg.host, "127.0.0.1");
            assert_eq!(cfg.port, 4455);
        }
        other => panic!("expected Connect, got {other:?}"),
    }
}

// ------------------------------------------------------------------ OBS events

#[test]
fn obs_disconnect_keeps_playing_and_reconnect_resyncs() {
    let dir = TestDir::new("obs-events");
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Two",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());

    // Scenes before Connected is ignored for playback (worker always connects first).
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["Scene 1".into(), "Scene 2".into()],
        current: Some("Scene 1".into()),
    }));
    assert!(!e.obs.connected);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.obs.current_scene.as_deref(), Some("Scene 1"));
    assert!(audio_kinds(&w).is_empty());

    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert!(e.obs.connected);
    assert_eq!(e.obs.version, "5.5.0");
    assert!(e.obs.error.is_none());
    assert!(logs_contain(&e, "Connected to OBS (WebSocket 5.5.0)"));
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["Scene 1".into(), "Scene 2".into()],
        current: Some("Scene 1".into()),
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // Disconnect: keep playing, keep live_scene, record the error.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "connection reset".into(),
    }));
    assert!(!e.obs.connected);
    assert_eq!(e.obs.error.as_deref(), Some("connection reset"));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
    assert!(audio_kinds(&w).is_empty());

    // Reconnect on the same scene: nothing restarts.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert!(e.obs.error.is_none());
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["Scene 1".into(), "Scene 2".into()],
        current: Some("Scene 1".into()),
    }));
    assert!(
        audio_kinds(&w).is_empty(),
        "same scene after reconnect: no restart"
    );
    assert_eq!(e.playback.track_id, Some(101));

    // Reconnect reporting a different scene: switch.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.obs.current_scene.as_deref(), Some("Scene 2"));
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // SetupResult and Log.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: true,
        message: "source ready".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("source ready"));
    assert!(e.obs.setup_ok);
    assert!(logs_contain(&e, "OBS setup: source ready"));
    let notice = e.notice.as_ref().expect("setup success notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, "source ready");
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: false,
        message: "no scenes".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("no scenes"));
    assert!(!e.obs.setup_ok, "failed setup marks setup_ok false");
    assert!(logs_contain(&e, "OBS setup failed: no scenes"));
    let notice = e.notice.as_ref().expect("setup failure notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(notice.message, "no scenes");
    e.handle_internal(InternalEvent::Obs(ObsEvent::Log {
        message: "worker says hi".into(),
    }));
    assert!(logs_contain(&e, "worker says hi"));
}

#[test]
fn obs_disconnect_clears_stale_scene_view_but_keeps_playback() {
    let dir = TestDir::new("obs-disconnect-view");
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Two",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    assert_eq!(
        e.obs.scenes,
        vec!["Scene 1".to_string(), "Other".to_string()]
    );
    assert_eq!(e.obs.current_scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    let current_generation = e.current.as_ref().unwrap().generation;
    let live_scene = e.live_scene.clone();
    let _ = audio_kinds(&w);

    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "connection reset".into(),
    }));
    assert!(!e.obs.connected);
    assert_eq!(e.obs.error.as_deref(), Some("connection reset"));
    assert!(
        e.obs.scenes.is_empty(),
        "stale scene cards are cleared on disconnect"
    );
    assert_eq!(
        e.obs.current_scene, None,
        "no false LIVE scene while disconnected"
    );
    // Playback, the active voice and the live scene stay intact.
    assert_eq!(e.live_scene, live_scene);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.current.as_ref().unwrap().generation, current_generation);
    assert!(!e.current.as_ref().unwrap().cancel.load(Ordering::Acquire));
    assert!(audio_kinds(&w).is_empty());

    // Reconnect repopulates the scene view without disturbing playback.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["Scene 1".into(), "Scene 2".into()],
        current: Some("Scene 1".into()),
    }));
    assert_eq!(
        e.obs.scenes,
        vec!["Scene 1".to_string(), "Scene 2".to_string()]
    );
    assert_eq!(e.obs.current_scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.obs.error, None);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.current.as_ref().unwrap().generation, current_generation);
    assert!(
        audio_kinds(&w).is_empty(),
        "same scene after reconnect does not restart playback"
    );
}

#[test]
fn repeated_disconnect_retries_do_not_spam_logs() {
    // While OBS is closed the worker retries with backoff and emits one
    // Disconnected per failed attempt with the same reason. Only the first one
    // (and any change of reason) should be logged / surfaced.
    let dir = TestDir::new("obs-retry-spam");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let disconnect_logs = |e: &Engine| {
        e.logs
            .iter()
            .filter(|l| l.text.starts_with("OBS disconnected"))
            .count()
    };

    // First retry while never connected: logged once, error surfaced.
    for _ in 0..10 {
        e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
            reason: "connection refused".into(),
        }));
    }
    assert!(!e.obs.connected);
    assert_eq!(e.obs.error.as_deref(), Some("connection refused"));
    assert_eq!(
        disconnect_logs(&e),
        1,
        "same failed attempt reported repeatedly"
    );

    // A different reason (e.g. auth failure after the port opens) is surfaced.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "authentication failed".into(),
    }));
    assert_eq!(e.obs.error.as_deref(), Some("authentication failed"));
    assert_eq!(disconnect_logs(&e), 2);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "authentication failed".into(),
    }));
    assert_eq!(disconnect_logs(&e), 2);

    // Connected → error cleared; a later disconnect is a real transition and logs.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert!(e.obs.error.is_none());
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "connection refused".into(),
    }));
    assert!(!e.obs.connected);
    assert_eq!(e.obs.error.as_deref(), Some("connection refused"));
    assert_eq!(disconnect_logs(&e), 3);

    // Config-driven reconnect while connected looks like Disconnected → Connected
    // and never stops playback or clears the live scene.
    let dir2 = TestDir::new("obs-reconnect");
    let lib2 = fixture(dir2.path(), 1);
    let pls = vec![playlist(
        1,
        "One",
        Some("Scene 1"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e2, w2) = Engine::for_test(dir2.path().to_path_buf(), lib2, pls, cable_settings());
    obs_scene(&mut e2, "Scene 1");
    let _ = audio_kinds(&w2);
    e2.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "Reconnecting to OBS with new settings".into(),
    }));
    assert_eq!(e2.playback.state, PlayState::Playing);
    assert_eq!(e2.live_scene.as_deref(), Some("Scene 1"));
    assert!(
        audio_kinds(&w2).is_empty(),
        "config reconnect must not disturb playback"
    );
    e2.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    e2.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec!["Scene 1".into()],
        current: Some("Scene 1".into()),
    }));
    assert!(
        audio_kinds(&w2).is_empty(),
        "same scene after reconnect: no restart"
    );
    assert_eq!(e2.playback.state, PlayState::Playing);
}

#[test]
fn scenes_event_with_no_current_scene_keeps_playing() {
    let dir = TestDir::new("obs-none");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "One",
        Some("Scene 1"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    let _ = audio_kinds(&w);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: vec![],
        current: None,
    }));
    assert_eq!(e.obs.current_scene, None);
    assert!(e.obs.scenes.is_empty());
    assert_eq!(
        e.playback.state,
        PlayState::Playing,
        "unknown scene doesn't stop music"
    );
    assert!(audio_kinds(&w).is_empty());
}

// ------------------------------------------------------------------ YouTube resolution

#[test]
fn youtube_video_resolution_adds_track_and_removes_job() {
    let dir = TestDir::new("yt-video");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    // Simulate a pending job created by AddYoutubeUrl.
    e.pending_jobs
        .insert(7, "https://www.youtube.com/watch?v=v1".into());
    e.jobs.push(JobView {
        id: 7,
        label: "Resolving YouTube: v1".into(),
    });
    e.dirty.library = false;

    e.handle_internal(InternalEvent::YoutubeResolved {
        url: "https://www.youtube.com/watch?v=v1".into(),
        result: Ok(YoutubeInfo::Video {
            title: "My Video".into(),
            channel: Some("Chan".into()),
            duration_ms: Some(180_000),
            url: "https://www.youtube.com/watch?v=v1".into(),
        }),
    });
    assert!(e.jobs.is_empty(), "job removed");
    assert!(e.pending_jobs.is_empty());
    assert!(e.dirty.library);
    let t = e
        .library
        .tracks
        .iter()
        .find(|t| t.youtube_url() == Some("https://www.youtube.com/watch?v=v1"))
        .unwrap();
    assert_eq!(t.title, "My Video");
    assert_eq!(t.channel.as_deref(), Some("Chan"));
    assert_eq!(t.duration_ms, Some(180_000));
    assert!(logs_contain(&e, "Added YouTube track \"My Video\""));
    let notice = e.notice.clone().expect("added video notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, "Added YouTube track \"My Video\"");

    // Resolving the same URL again (still present) → no duplicate, Info notice.
    e.dirty.library = false;
    e.handle_internal(InternalEvent::YoutubeResolved {
        url: "https://www.youtube.com/watch?v=v1".into(),
        result: Ok(YoutubeInfo::Video {
            title: "My Video".into(),
            channel: None,
            duration_ms: None,
            url: "https://www.youtube.com/watch?v=v1".into(),
        }),
    });
    assert!(!e.dirty.library);
    assert!(logs_contain(&e, "Already in library"));
    let notice = e.notice.clone().expect("duplicate resolved notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(
        notice.message,
        "Already in library: https://www.youtube.com/watch?v=v1"
    );
}

#[test]
fn youtube_duplicate_and_pending_urls_publish_info_notices() {
    let dir = TestDir::new("yt-duplicate-url");
    let lib = fixture(dir.path(), 1); // includes YouTube track 200 (https://youtu.be/test200)
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    // URL already in the library → Info notice, no resolve job.
    let existing = "https://youtu.be/test200";
    e.handle_command(Command::AddYoutubeUrl(existing.into()));
    assert!(e.jobs.is_empty());
    let notice = e.notice.clone().expect("duplicate URL notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.message, format!("Already in library: {existing}"));

    // URL already being resolved → Info notice, no second job.
    let pending = "https://youtu.be/pending1";
    e.pending_jobs.insert(9, pending.into());
    e.handle_command(Command::AddYoutubeUrl(pending.into()));
    assert_eq!(e.pending_jobs.len(), 1);
    assert!(e.jobs.is_empty());
    let notice = e.notice.clone().expect("pending URL notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.message, format!("Already resolving: {pending}"));

    // Empty URL warns via a notice.
    e.handle_command(Command::AddYoutubeUrl("   ".into()));
    let notice = e.notice.clone().expect("empty URL notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(notice.message, "YouTube URL is empty");
}

#[test]
fn youtube_playlist_resolution_caps_and_skips_duplicates() {
    let dir = TestDir::new("yt-playlist");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.pending_jobs
        .insert(1, "https://www.youtube.com/playlist?list=PL1".into());
    e.jobs.push(JobView {
        id: 1,
        label: "Resolving YouTube: playlist".into(),
    });
    e.dirty.library = false;

    let mut entries: Vec<source::YoutubeEntry> = (0..320)
        .map(|i| source::YoutubeEntry {
            url: format!("https://youtu.be/v{i}"),
            title: format!("Song {i}"),
            channel: None,
            duration_ms: Some(1000),
        })
        .collect();
    // Duplicate inside the considered range.
    entries[5].url = entries[4].url.clone();
    e.handle_internal(InternalEvent::YoutubeResolved {
        url: "https://www.youtube.com/playlist?list=PL1".into(),
        result: Ok(YoutubeInfo::Playlist {
            title: "My Mix".into(),
            entries,
        }),
    });
    assert!(e.jobs.is_empty());
    let added = e
        .library
        .tracks
        .iter()
        .filter(|t| t.is_youtube() && t.id != 200)
        .count();
    assert_eq!(added, 299, "300 entries considered, one duplicate skipped");
    assert!(e.dirty.library);
    assert!(logs_contain(
        &e,
        "Added 299 tracks from YouTube playlist \"My Mix\""
    ));
    assert!(logs_contain(&e, "320 entries, capped at 300"));
    let notice = e.notice.clone().expect("playlist success notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert!(
        notice
            .message
            .starts_with("Added 299 tracks from YouTube playlist \"My Mix\""),
        "{}",
        notice.message
    );
}

#[test]
fn youtube_playlist_notice_pluralizes_one_track_and_reports_zero_new_as_info() {
    let dir = TestDir::new("yt-playlist-copy");
    let lib = fixture(dir.path(), 1); // includes YouTube track 200 (https://youtu.be/test200)
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    // One-entry playlist → singular "1 track", Success notice.
    e.handle_internal(InternalEvent::YoutubeResolved {
        url: "https://www.youtube.com/playlist?list=SOLO".into(),
        result: Ok(YoutubeInfo::Playlist {
            title: "Solo".into(),
            entries: vec![source::YoutubeEntry {
                url: "https://youtu.be/solo1".into(),
                title: "Solo One".into(),
                channel: None,
                duration_ms: Some(1000),
            }],
        }),
    });
    let notice = e.notice.clone().expect("one-track playlist notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(
        notice.message,
        "Added 1 track from YouTube playlist \"Solo\""
    );
    assert!(logs_contain(
        &e,
        "Added 1 track from YouTube playlist \"Solo\""
    ));
    assert!(!logs_contain(&e, "Added 1 tracks"));

    // Playlist whose single entry is already in the library → Info, 0 new.
    e.dirty.library = false;
    e.handle_internal(InternalEvent::YoutubeResolved {
        url: "https://www.youtube.com/playlist?list=DUP".into(),
        result: Ok(YoutubeInfo::Playlist {
            title: "Dupes".into(),
            entries: vec![source::YoutubeEntry {
                url: "https://youtu.be/test200".into(),
                title: "Track 200".into(),
                channel: None,
                duration_ms: None,
            }],
        }),
    });
    assert!(!e.dirty.library);
    let notice = e.notice.clone().expect("zero-new playlist notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(
        notice.message,
        "No new tracks added from YouTube playlist \"Dupes\" (1 entries, 1 skipped)"
    );

    // Empty playlist → Info with no suffix.
    e.handle_internal(InternalEvent::YoutubeResolved {
        url: "https://www.youtube.com/playlist?list=EMPTY".into(),
        result: Ok(YoutubeInfo::Playlist {
            title: "Empty".into(),
            entries: Vec::new(),
        }),
    });
    let notice = e.notice.clone().expect("empty playlist notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(
        notice.message,
        "No new tracks added from YouTube playlist \"Empty\""
    );
}

#[test]
fn youtube_resolution_failure_sets_error_notice_and_clears_job() {
    let dir = TestDir::new("yt-fail");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.pending_jobs.insert(3, "https://youtu.be/bad".into());
    e.jobs.push(JobView {
        id: 3,
        label: "Resolving YouTube: bad".into(),
    });
    e.dirty.library = false;
    e.handle_internal(InternalEvent::YoutubeResolved {
        url: "https://youtu.be/bad".into(),
        result: Err("yt-dlp not found".into()),
    });
    assert!(e.jobs.is_empty());
    assert!(e.pending_jobs.is_empty());
    assert!(!e.dirty.library);
    assert_eq!(
        e.playback.last_error, None,
        "resolver errors don't pollute playback.last_error"
    );
    let expected = "YouTube resolve failed for https://youtu.be/bad: yt-dlp not found";
    assert!(logs_contain(&e, expected));
    let notice = e.notice.clone().expect("YouTube failure notice");
    assert_eq!(notice.seq, 1);
    assert_eq!(notice.level, NoticeLevel::Error);
    assert_eq!(notice.message, expected);
}

#[test]
fn youtube_tracks_are_always_considered_playable() {
    let dir = TestDir::new("yt-playable");
    let lib = fixture(dir.path(), 1);
    // Playlist of only the YouTube track (id 200).
    let pls = vec![playlist(
        1,
        "YT",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[200],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(200));
    assert_eq!(e.current.as_ref().unwrap().track_id, 200);
}

// ------------------------------------------------------------------ persistence / tick / snapshot

#[test]
fn tick_flushes_dirty_state_after_debounce() {
    let dir = TestDir::new("tick-save");
    let sub = dir.path().join("config");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, _w) = Engine::for_test(sub.clone(), lib, pls, cable_settings());

    // Not dirty → tick writes nothing.
    e.on_tick();
    assert!(!sub.join("library.json").exists());

    e.handle_command(Command::ImportLocalFiles(vec![touch(
        dir.path(),
        "extra.flac",
    )]));
    pump_until_local_scan(&mut e);
    assert!(e.dirty.library);
    // Too early: debounce not elapsed.
    e.last_save = Instant::now();
    e.on_tick();
    assert!(!sub.exists(), "no write before the debounce window");
    assert!(e.dirty.library);

    // Backdate the last save and tick → flushed.
    e.last_save = Instant::now() - Duration::from_secs(2);
    e.on_tick();
    assert!(!e.dirty.any());
    assert!(sub.join("library.json").is_file());
    let loaded = storage::load_library(&sub);
    assert_eq!(loaded.tracks.len(), 3, "2 fixture tracks + imported extra");
    assert!(loaded.tracks.iter().any(|t| t.title == "extra"));
    assert!(!sub.join("library.json.tmp").exists());
}

#[test]
fn tick_updates_position_and_publishes_only_while_playing() {
    let dir = TestDir::new("tick-publish");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    e.publish();
    let snap1 = e.snap_slot.lock().unwrap().clone();

    // Stopped: tick neither updates position nor publishes.
    e.on_tick();
    assert!(Arc::ptr_eq(&snap1, &e.snap_slot.lock().unwrap().clone()));

    obs_scene(&mut e, "S");
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 7);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 7_000);
    let snap2 = e.snap_slot.lock().unwrap().clone();
    assert!(!Arc::ptr_eq(&snap1, &snap2), "published while playing");
    assert_eq!(snap2.playback.position_ms, 7_000);
    assert_eq!(snap2.playback.state, PlayState::Playing);
    assert_eq!(snap2.playback.title, "Track 101");

    // Pause: position frozen, no re-publish on tick.
    e.handle_command(Command::TogglePause);
    e.publish();
    let snap3 = e.snap_slot.lock().unwrap().clone();
    e.on_tick();
    assert_eq!(e.playback.position_ms, 7_000, "paused position stays fixed");
    assert!(Arc::ptr_eq(&snap3, &e.snap_slot.lock().unwrap().clone()));
    // First snapshot after inline commands: publish() must be called explicitly in tests.
    assert_eq!(snap3.playback.state, PlayState::Paused);
}

#[test]
fn snapshot_reflects_full_state() {
    let dir = TestDir::new("snapshot");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    e.publish();
    let snap = e.snap_slot.lock().unwrap().clone();
    assert_eq!(snap.library.tracks.len(), 3);
    assert_eq!(
        snap.playlists.len(),
        2,
        "S plus the auto-created playlist for the other reported scene"
    );
    assert!(snap
        .playlists
        .iter()
        .any(|p| p.scene.as_deref() == Some("Other")));
    assert_eq!(snap.playback.track_id, Some(101));
    assert_eq!(snap.obs.scenes, vec!["S".to_string(), "Other".to_string()]);
    assert!(snap.covers.is_empty());
    assert_eq!(snap.ytdlp_install, None);
    assert!(snap.custom_themes.is_empty());
    assert_eq!(snap.preview, PreviewView::default());
    assert_eq!(snap.notice, None);
    assert!(snap.recent_notices.is_empty());
    assert!(!snap.logs.is_empty());
    assert!(snap.logs.len() <= MAX_LOGS);
}

#[test]
fn recent_notices_history_keeps_a_burst_in_order_with_latest_notice() {
    let dir = TestDir::new("notice-history");
    let lib = fixture(dir.path(), 0);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.set_notice(NoticeLevel::Info, "first burst notice");
    e.set_notice(NoticeLevel::Success, "second burst notice");
    assert_eq!(e.notice.as_ref().unwrap().message, "second burst notice");

    let snap = e.snapshot();
    assert_eq!(snap.recent_notices.len(), 2, "both burst notices retained");
    assert_eq!(snap.recent_notices[0].seq, 1);
    assert_eq!(snap.recent_notices[0].level, NoticeLevel::Info);
    assert_eq!(snap.recent_notices[0].message, "first burst notice");
    assert_eq!(snap.recent_notices[1].seq, 2);
    assert_eq!(snap.recent_notices[1].level, NoticeLevel::Success);
    assert_eq!(snap.recent_notices[1].message, "second burst notice");
    assert_eq!(snap.notice, Some(snap.recent_notices[1].clone()));

    // Bounded history: only the latest MAX_RECENT_NOTICES remain, oldest first.
    for i in 2..12 {
        e.set_notice(NoticeLevel::Info, format!("burst notice {i}"));
    }
    let snap = e.snapshot();
    assert_eq!(snap.recent_notices.len(), MAX_RECENT_NOTICES);
    assert_eq!(snap.recent_notices.first().unwrap().seq, 5);
    assert_eq!(snap.recent_notices.last().unwrap().seq, 12);
    assert!(snap.recent_notices.windows(2).all(|w| w[0].seq < w[1].seq));
    assert_eq!(
        snap.notice,
        Some(snap.recent_notices.last().unwrap().clone())
    );
}

#[test]
fn log_ring_is_capped_at_200() {
    let dir = TestDir::new("log-cap");
    let lib = fixture(dir.path(), 0);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    for i in 0..500 {
        e.log("info", format!("line {i}"));
    }
    assert_eq!(e.logs.len(), MAX_LOGS);
    assert_eq!(e.logs.first().unwrap().text, "line 300");
    assert_eq!(e.logs.last().unwrap().text, "line 499");
}

#[test]
fn drop_flushes_dirty_state() {
    let dir = TestDir::new("drop-save");
    let sub = dir.path().join("config");
    {
        let lib = fixture(dir.path(), 1);
        let (mut e, _w) = Engine::for_test(sub.clone(), lib, Vec::new(), cable_settings());
        e.handle_command(Command::SetVolume(0.5));
        assert!(e.dirty.settings);
        // Engine dropped here without shutdown(): Drop must persist.
    }
    assert!(sub.join("settings.json").is_file());
    let s = storage::load_settings(&sub);
    assert_eq!(s.volume, 0.5);
}

#[test]
fn spawn_core_in_end_to_end_import_playlist_and_persist() {
    // Drives the real `spawn_core_in`: bootstrap (storage load, audio/OBS worker
    // spawn, device selection), the select! loop, snapshot publishing, debounced
    // saves and shutdown. Settings point the OBS worker at a closed local port so
    // no real OBS instance (even one running on this machine) is ever contacted
    // and no auto-created scene playlists appear.
    let dir = TestDir::new("e2e");
    let cfg = dir.path().join("config");
    let audio_file = dir.path().join("Hello E2E.wav");
    write_pcm_wav(&audio_file, 2);
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let settings = Settings {
        obs_port: closed_port,
        ..cable_settings()
    };
    storage::save_settings(&cfg, &settings).expect("write test settings");
    // A playlist bound to a scene no real OBS instance uses. Playlist names follow
    // their scene, so it is stored as `Scene E2E`.
    let preloaded = vec![playlist(
        1,
        "Scene E2E",
        Some("Scene E2E"),
        PlaybackMode::Shuffle,
        OnEnter::Fresh,
        &[],
    )];
    storage::save_playlists(&cfg, &preloaded).expect("write test playlists");
    let handle = crate::core::spawn_core_in(cfg.clone());

    let wait_for = |pred: &dyn Fn(&Snapshot) -> bool| -> Option<Arc<Snapshot>> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            let s = handle.snapshot();
            if pred(&s) {
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    };

    // The engine publishes a real snapshot once bootstrap has finished.
    let first = wait_for(&|s| s.logs.iter().any(|l| l.text.starts_with("Loaded ")))
        .expect("engine should publish its first snapshot");
    assert_eq!(first.playlists.len(), 1);
    assert_eq!(first.playlists[0].name, "Scene E2E");
    assert!(first.library.tracks.is_empty());
    assert!(cfg.is_dir(), "bootstrap creates the config dir");

    // Import local files (scanned on the import worker): one supported file
    // passed twice + one missing path.
    handle.send(Command::ImportLocalFiles(vec![
        audio_file.clone(),
        audio_file.clone(),
        dir.path().join("missing.mp3"),
    ]));
    let snap = wait_for(&|s| s.library.tracks.iter().any(|t| t.title == "Hello E2E"))
        .expect("imported track appears in a published snapshot");
    assert_eq!(
        snap.library.tracks.len(),
        1,
        "duplicate path is not added twice"
    );
    let duration = snap.library.tracks[0]
        .duration_ms
        .expect("import worker probed the WAV duration");
    assert!(
        (1_900..=2_100).contains(&duration),
        "expected ~2000 ms, got {duration}"
    );
    let notice = snap.notice.as_ref().expect("import completion notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert!(
        notice.message.starts_with("Imported 1 track"),
        "{}",
        notice.message
    );
    assert!(notice.message.contains("2 skipped"), "{}", notice.message);
    let track_id = snap.library.tracks[0].id;
    let pid = snap.playlists[0].id;

    handle.send(Command::AddToPlaylist {
        playlist_id: pid,
        track_ids: vec![track_id, track_id, 424242],
    });
    let snap = wait_for(&|s| {
        s.playlists
            .iter()
            .any(|p| p.id == pid && p.items == vec![track_id])
    })
    .expect("playlist item appears in a published snapshot");
    let pl = snap.playlists.iter().find(|p| p.id == pid).unwrap();
    assert_eq!(
        pl.items,
        vec![track_id],
        "duplicates and unknown ids ignored"
    );
    assert_eq!(pl.scene.as_deref(), Some("Scene E2E"));
    assert_eq!(
        snap.playback.state,
        PlayState::Stopped,
        "no matching OBS scene → nothing plays"
    );

    // Debounced saves: wait until the persisted files contain the imported track
    // (probed duration included) and the playlist item.
    let start = Instant::now();
    let mut persisted = false;
    while start.elapsed() < Duration::from_secs(8) {
        let lib = storage::load_library(&cfg);
        let pls = storage::load_playlists(&cfg);
        if lib.tracks.iter().any(|t| {
            t.id == track_id && t.title == "Hello E2E" && t.duration_ms.is_some_and(|d| d > 0)
        }) && pls.iter().any(|p| p.id == pid && p.items == vec![track_id])
        {
            persisted = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(persisted, "library and playlist changes persisted");
    assert!(cfg.join("library.json").is_file(), "library.json persisted");
    assert!(
        cfg.join("playlists.json").is_file(),
        "playlists.json persisted"
    );

    // Dropping the handle disconnects the command channel → the engine exits its
    // loop and shuts down its workers (flush included).
    drop(handle);

    let lib = storage::load_library(&cfg);
    assert_eq!(lib.tracks.len(), 1);
    assert_eq!(lib.tracks[0].title, "Hello E2E");
    assert!(
        lib.tracks[0].duration_ms.is_some_and(|d| d > 0),
        "probed duration persisted"
    );
    assert_eq!(
        lib.tracks[0].source,
        TrackSource::Local { path: audio_file }
    );
    let pls = storage::load_playlists(&cfg);
    assert_eq!(pls.len(), 1);
    assert_eq!(pls[0].name, "Scene E2E");
    assert_eq!(pls[0].scene.as_deref(), Some("Scene E2E"));
    assert_eq!(pls[0].items, vec![track_id]);
    assert!(!cfg.join("library.json.tmp").exists());
}

#[test]
fn spawn_core_in_backfills_missing_local_durations() {
    // Existing libraries saved before imports recorded durations: bootstrap starts
    // the `omm-durations` worker, which probes local files off the engine thread
    // and updates the library (and persisted file) through `LocalDurations`.
    let dir = TestDir::new("e2e-durations");
    let cfg = dir.path().join("config");
    let audio_file = dir.path().join("Old Song.wav");
    write_pcm_wav(&audio_file, 2);
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let settings = Settings {
        obs_port: closed_port,
        ..cable_settings()
    };
    storage::save_settings(&cfg, &settings).expect("write test settings");
    let library = Library {
        tracks: vec![local_track(7, &audio_file, None)],
        groups: Vec::new(),
    };
    storage::save_library(&cfg, &library).expect("write library");
    let handle = crate::core::spawn_core_in(cfg.clone());

    let start = Instant::now();
    let mut probed = None;
    while start.elapsed() < Duration::from_secs(15) {
        let snap = handle.snapshot();
        if let Some(ms) = snap
            .library
            .tracks
            .iter()
            .find(|t| t.id == 7)
            .and_then(|t| t.duration_ms)
        {
            probed = Some(ms);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let ms = probed.expect("bootstrap duration worker backfills missing local duration");
    assert!((1_900..=2_100).contains(&ms), "expected ~2000 ms, got {ms}");
    let snap = handle.snapshot();
    assert!(snap
        .logs
        .iter()
        .any(|l| l.text.contains("Updated durations for 1 local track")));

    // Debounced save persists the enriched library.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        let lib = storage::load_library(&cfg);
        if lib
            .tracks
            .iter()
            .any(|t| t.id == 7 && t.duration_ms.is_some())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let saved = storage::load_library(&cfg);
    assert_eq!(saved.tracks.len(), 1);
    assert!(saved.tracks[0].duration_ms.is_some());
    drop(handle);
}

#[test]
fn next_and_prev_without_live_scene_are_harmless() {
    let dir = TestDir::new("no-scene");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    e.handle_command(Command::Next);
    e.handle_command(Command::Prev);
    e.handle_command(Command::TogglePause);
    e.handle_command(Command::Stop);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(audio_kinds(&w).is_empty());
    assert!(logs_contain(&e, "Next: no live scene playlist"));
}

// ------------------------------------------------------------------ scene transitions

#[test]
fn scene_switch_with_cut_or_zero_ms_uses_immediate_play_and_stop() {
    for (tag, settings) in [
        (
            "cut",
            Settings {
                scene_transition: SceneTransition::Cut,
                ..cable_settings()
            },
        ),
        (
            "zero",
            Settings {
                scene_transition: SceneTransition::Crossfade,
                scene_transition_ms: 0,
                ..cable_settings()
            },
        ),
    ] {
        let dir = TestDir::new(tag);
        let lib = fixture(dir.path(), 2);
        let pls = vec![
            playlist(
                1,
                "One",
                Some("Scene 1"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[101],
            ),
            playlist(
                2,
                "Two",
                Some("Scene 2"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[102],
            ),
            playlist(
                3,
                "Empty",
                Some("Scene 3"),
                PlaybackMode::Ordered,
                OnEnter::Fresh,
                &[],
            ),
        ];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
        obs_scene(&mut e, "Scene 1");
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag}");

        // Scene switch to a playing scene: immediate Play, no Transition.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 2".into(),
        }));
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag}");

        // Scene switch to an empty scene: Stop, not FadeOut.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 3".into(),
        }));
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(audio_kinds(&w), vec!["stop"], "{tag}");

        // From silence into a playing scene: plain Play.
        e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
            scene: "Scene 1".into(),
        }));
        assert_eq!(e.playback.track_id, Some(101));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag}");
    }
}

#[test]
fn scene_switch_crossfade_uses_transition_and_fade_out() {
    let dir = TestDir::new("transition-cross");
    let lib = fixture(dir.path(), 2);
    let mut pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Two",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
        playlist(
            3,
            "Empty",
            Some("Scene 3"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[],
        ),
        playlist(
            4,
            "Paused",
            Some("Scene 4"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
    ];
    pls[3].paused = true;
    let settings = cable_settings();
    assert_eq!(settings.scene_transition, SceneTransition::Crossfade);
    assert_eq!(settings.scene_transition_ms, 500);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);

    // Initial scene activation also crossfades in.
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.track_id, Some(101));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 2);
    assert!(matches!(cmds[0], AudioCommand::SetPaused(false)));
    match &cmds[1] {
        AudioCommand::Transition {
            fade_out_ms,
            fade_in_ms,
            ..
        } => {
            assert_eq!((*fade_out_ms, *fade_in_ms), (500, 500));
        }
        other => panic!("expected Transition, got {other:?}"),
    }

    // Next inside the same scene uses the track fade (not the scene switch), with
    // the same shared duration.
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    // Natural track end also uses the track fade.
    end_voice(&mut e);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);

    // Switch to another playing scene: Transition replaces the old voice.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.playback.track_id, Some(102));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 2);
    assert!(matches!(cmds[0], AudioCommand::SetPaused(false)));
    match &cmds[1] {
        AudioCommand::Transition {
            fade_out_ms,
            fade_in_ms,
            ..
        } => assert_eq!((*fade_out_ms, *fade_in_ms), (500, 500)),
        other => panic!("expected Transition, got {other:?}"),
    }

    // Switch to an empty scene: FadeOut of the active voice (no Stop).
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 3".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        cmds[0],
        AudioCommand::FadeOut { duration_ms: 500 }
    ));
    // Its TrackEnded arrives while no voice is loaded → ignored.
    stale_end(&mut e);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);

    // From silence straight into a playing scene: Transition (fade-in only).
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    assert_eq!(e.playback.track_id, Some(101));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 2);
    assert!(matches!(
        cmds[1],
        AudioCommand::Transition {
            fade_out_ms: 500,
            fade_in_ms: 500,
            ..
        }
    ));

    // Into a paused playlist from a playing scene: FadeOut, never Transition.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(4));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        cmds[0],
        AudioCommand::FadeOut { duration_ms: 500 }
    ));

    // Between silent scenes (empty → paused) there is no voice to fade.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 3".into(),
    }));
    assert!(w.audio_cmds().is_empty());
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    assert!(w.audio_cmds().is_empty());
}

#[test]
fn obs_switching_to_excluded_scene_silences_and_does_not_start_playlist() {
    let dir = TestDir::new("excluded-scene-switch");
    let lib = fixture(dir.path(), 3);
    let pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Blocked",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
        playlist(
            3,
            "Three",
            Some("Scene 3"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[103],
        ),
    ];
    let settings = Settings {
        source_excluded_scenes: vec!["Scene 2".into()],
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    let old_cancel = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let _ = w.audio_cmds();
    let _ = w.obs_cmds();

    // Switching to an excluded scene crossfades the old voice out and never starts
    // the excluded scene's playlist.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.live_scene.as_deref(), Some("Scene 2"));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.scene, None);
    assert_eq!(e.playback.playlist_id, None);
    assert_eq!(e.playback.track_id, None);
    assert!(e.current.is_none());
    assert!(e.runtimes.values().all(|rt| !rt.active));
    assert!(
        logs_contain(
            &e,
            "OBS scene: \"Scene 2\" (excluded from music, staying silent)"
        ),
        "excluded scene logs the silent transition"
    );
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        cmds[0],
        AudioCommand::FadeOut { duration_ms: 500 }
    ));
    assert_eq!(e.deferred_cancels.len(), 1);
    assert!(!old_cancel.load(Ordering::Acquire));

    // Repeated scene reports for the excluded scene are ignored.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert!(w.audio_cmds().is_empty());
    assert!(w.obs_cmds().is_empty());

    // Switching to a normal scene afterwards plays its playlist normally.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 3".into(),
    }));
    assert_eq!(e.live_scene.as_deref(), Some("Scene 3"));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.scene.as_deref(), Some("Scene 3"));
    assert_eq!(e.playback.playlist_id, Some(3));
    assert_eq!(e.playback.track_id, Some(103));
    assert!(logs_contain(
        &e,
        "OBS scene: \"Scene 3\" → playlist \"Three\""
    ));
    let _ = w.audio_cmds();

    // From a paused voice the excluded scene stops immediately (no fade/wake) and
    // the old playlist's paused state/position remain saved.
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    let _ = w.audio_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.scene, None);
    assert_eq!(e.playback.playlist_id, None);
    assert!(e.current.is_none());
    assert!(e.playlist(3).is_some_and(|p| p.paused));
    assert!(e.runtimes.get(&3).and_then(|rt| rt.saved.clone()).is_some());
    assert_eq!(audio_kinds(&w), vec!["stop"]);
}

#[test]
fn excluding_and_unexcluding_live_scene_silences_and_reactivates() {
    let dir = TestDir::new("exclude-live-scene");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "One",
        Some("Scene 1"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    let old_cancel = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let _ = w.audio_cmds();
    let _ = w.obs_cmds();

    // Excluding the live scene silences it with the scene transition and clears the
    // playback bindings while keeping `live_scene`.
    let mut excluded = e.settings.clone();
    excluded.source_excluded_scenes = vec!["Scene 1".into()];
    e.handle_command(Command::UpdateSettings(Box::new(excluded)));
    assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.scene, None);
    assert_eq!(e.playback.playlist_id, None);
    assert_eq!(e.playback.track_id, None);
    assert!(e.current.is_none());
    assert!(e.runtimes.values().all(|rt| !rt.active));
    assert!(e.runtimes.get(&1).and_then(|rt| rt.saved.clone()).is_some());
    assert!(logs_contain(&e, "excluded from music, staying silent"));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        cmds[0],
        AudioCommand::FadeOut { duration_ms: 500 }
    ));
    assert_eq!(e.deferred_cancels.len(), 1);
    assert!(!old_cancel.load(Ordering::Acquire));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].excluded_scenes, auto_scene_names(&["Scene 1"]));
    assert!(syncs[0].targets.is_empty());

    // An unrelated settings edit while excluded changes nothing.
    let mut unrelated = e.settings.clone();
    unrelated.minimize_to_tray = !unrelated.minimize_to_tray;
    e.handle_command(Command::UpdateSettings(Box::new(unrelated)));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.scene, None);
    assert!(w.audio_cmds().is_empty());
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // Unexcluding the live scene reactivates it per its on_enter rule.
    let mut unexcluded = e.settings.clone();
    unexcluded.source_excluded_scenes.clear();
    e.handle_command(Command::UpdateSettings(Box::new(unexcluded)));
    assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.playlist_id, Some(1));
    // `OnEnter::Fresh` starts a fresh track when the live scene becomes eligible again.
    assert_eq!(e.playback.track_id, Some(102));
    assert!(e.current.is_some());
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1"]));
    assert!(syncs[0].excluded_scenes.is_empty());
}

#[test]
fn transport_commands_on_excluded_live_scene_stay_silent_until_unexcluded() {
    let dir = TestDir::new("exclude-live-transport");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "One",
        Some("Scene 1"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.playlist_id, Some(1));
    let _ = w.audio_cmds();
    let _ = w.obs_cmds();

    let mut excluded = e.settings.clone();
    excluded.source_excluded_scenes = vec!["Scene 1".into()];
    e.handle_command(Command::UpdateSettings(Box::new(excluded)));
    assert_eq!(e.live_scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, None);
    assert_eq!(e.playback.scene, None);
    let _ = w.audio_cmds(); // exclusion fade-out
    let _ = w.obs_cmds(); // cleanup sync

    for cmd in [
        Command::Next,
        Command::Prev,
        Command::TogglePause,
        Command::Stop,
    ] {
        e.handle_command(cmd);
        assert_eq!(e.playback.state, PlayState::Stopped);
        assert_eq!(e.playback.playlist_id, None);
        assert_eq!(e.playback.scene, None);
        assert_eq!(e.playback.track_id, None);
        assert!(e.current.is_none());
        assert!(
            audio_kinds(&w).is_empty(),
            "excluded live scene transport must not send audio commands"
        );
    }

    // Pausing/unpausing the excluded live scene's playlist only changes its flag.
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: true,
    });
    assert!(audio_kinds(&w).is_empty());
    assert!(e.current.is_none());
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: false,
    });
    assert!(audio_kinds(&w).is_empty());
    assert!(e.current.is_none());
    let _ = w.obs_cmds();

    // Unexcluding the live scene still activates it normally.
    let mut included = e.settings.clone();
    included.source_excluded_scenes.clear();
    e.handle_command(Command::UpdateSettings(Box::new(included)));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.scene.as_deref(), Some("Scene 1"));
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(e.current.is_some());
    assert!(!audio_kinds(&w).is_empty());
}

#[test]
fn scene_transition_setting_changes_apply_to_next_scene_switch() {
    let dir = TestDir::new("transition-settings");
    let lib = fixture(dir.path(), 2);
    let pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Two",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
    ];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    let _ = audio_kinds(&w);

    // Change the crossfade duration via UpdateSettings.
    let mut s = e.settings.clone();
    s.scene_transition_ms = 250;
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert!(w.audio_cmds().is_empty(), "settings-only change");
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    let cmds = w.audio_cmds();
    assert!(matches!(
        cmds.last(),
        Some(AudioCommand::Transition {
            fade_out_ms: 250,
            fade_in_ms: 250,
            ..
        })
    ));

    // Switch to Cut: immediate Play on the next scene switch.
    let mut s = e.settings.clone();
    s.scene_transition = SceneTransition::Cut;
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

// ------------------------------------------------------------------ yt-dlp install / covers

#[test]
fn ytdlp_installed_updates_state_settings_and_snapshot() {
    let dir = TestDir::new("ytdlp-install");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    // Simulate the Running state + job created by Command::InstallYtdlp.
    e.ytdlp_install = Some(YtdlpInstallView {
        state: YtdlpInstallState::Downloading,
        message: "Downloading yt-dlp…".into(),
    });
    e.jobs.push(JobView {
        id: 7,
        label: "Downloading yt-dlp…".into(),
    });
    e.ytdlp_job = Some(7);
    e.dirty.settings = false;

    let installed = dir.path().join("tools").join("yt-dlp.exe");
    e.handle_internal(InternalEvent::YtdlpInstalled {
        result: Ok(installed.clone()),
    });
    assert!(e.jobs.is_empty(), "install job removed");
    assert_eq!(e.settings.ytdlp_path, installed.display().to_string());
    assert!(e.dirty.settings, "new yt-dlp path persists");
    let view = e.ytdlp_install.clone().expect("install view");
    assert_eq!(view.state, YtdlpInstallState::Done);
    assert!(view.message.contains("yt-dlp installed at"));
    assert!(view.message.contains("yt-dlp.exe"));
    assert!(logs_contain(&e, "yt-dlp installed at"));
    let snap = e.snapshot();
    assert_eq!(snap.ytdlp_install, Some(view));

    // Same path reported again does not dirty settings.
    e.dirty.settings = false;
    e.handle_internal(InternalEvent::YtdlpInstalled {
        result: Ok(installed.clone()),
    });
    assert!(!e.dirty.settings);
    assert_eq!(
        e.ytdlp_install.as_ref().unwrap().state,
        YtdlpInstallState::Done
    );

    // Failure: Failed state with the message, job removed, settings unchanged.
    e.jobs.push(JobView {
        id: 8,
        label: "Downloading yt-dlp…".into(),
    });
    e.ytdlp_job = Some(8);
    e.handle_internal(InternalEvent::YtdlpInstalled {
        result: Err("network down".into()),
    });
    assert!(e.jobs.is_empty());
    let view = e.ytdlp_install.clone().unwrap();
    assert_eq!(view.state, YtdlpInstallState::Failed);
    assert_eq!(view.message, "network down");
    assert_eq!(
        e.settings.ytdlp_path,
        installed.display().to_string(),
        "a failed install leaves settings unchanged"
    );
    assert!(!e.dirty.settings);
    assert!(logs_contain(&e, "yt-dlp install failed: network down"));
}

#[test]
fn install_ytdlp_is_ignored_while_already_downloading() {
    let dir = TestDir::new("ytdlp-busy");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let busy = YtdlpInstallView {
        state: YtdlpInstallState::Downloading,
        message: "Downloading yt-dlp…".into(),
    };
    e.ytdlp_install = Some(busy.clone());
    e.handle_command(Command::InstallYtdlp);
    assert!(e.jobs.is_empty(), "no second job");
    assert!(e.ytdlp_job.is_none());
    assert_eq!(e.ytdlp_install, Some(busy));
}

fn rgba_cover(r: u8) -> Arc<CoverImage> {
    Arc::new(CoverImage {
        width: 1,
        height: 1,
        rgba: Arc::from(vec![r, 0, 0, 255].into_boxed_slice()),
    })
}

#[test]
fn cover_loaded_is_cached_published_and_unknown_dropped() {
    let dir = TestDir::new("covers");
    let lib = fixture(dir.path(), 2);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    e.handle_internal(InternalEvent::CoverLoaded {
        track_id: 101,
        cover: Some(rgba_cover(10)),
    });
    assert!(e.covers.contains_key(&101));
    assert!(e.cover_inflight.is_empty());
    e.publish();
    let snap = e.snap_slot.lock().unwrap().clone();
    let c = snap.covers.get(&101).expect("cover in published snapshot");
    assert_eq!(c.width, 1);
    assert_eq!(c.rgba.as_ref(), &[10, 0, 0, 255]);

    // Requesting an already cached track re-emits CoverLoaded without spawning a
    // loader, so the UI can re-acquire it after evicting its own bounded cache.
    e.handle_command(Command::RequestCover(101));
    assert!(e.cover_inflight.is_empty());
    match next_internal(&mut e) {
        InternalEvent::CoverLoaded { track_id, cover } => {
            assert_eq!(track_id, 101);
            let cover = cover.expect("cached cover re-emitted");
            assert_eq!(cover.rgba.as_ref(), &[10, 0, 0, 255]);
            e.handle_internal(InternalEvent::CoverLoaded {
                track_id,
                cover: Some(cover),
            });
        }
        other => panic!("expected CoverLoaded, got {other:?}"),
    }
    e.publish();
    let snap = e.snap_slot.lock().unwrap().clone();
    assert!(snap.covers.contains_key(&101));
    assert_eq!(
        e.cover_order.len(),
        1,
        "re-emit does not duplicate cache order"
    );

    // Requesting an unknown track spawns no loader and emits nothing.
    e.handle_command(Command::RequestCover(999));
    assert!(e.cover_inflight.is_empty());
    assert!(e.ev_rx.try_recv().is_err());

    // A load in flight is not requested twice.
    e.cover_inflight.insert(102);
    e.handle_command(Command::RequestCover(102));
    assert_eq!(e.cover_inflight.len(), 1, "duplicate request ignored");
    e.cover_inflight.remove(&102);

    // A cover arriving for a track no longer in the library is dropped.
    e.handle_internal(InternalEvent::CoverLoaded {
        track_id: 999,
        cover: Some(rgba_cover(1)),
    });
    assert!(!e.covers.contains_key(&999));
    assert!(!e.cover_missing.contains(&999));
}

#[test]
fn request_cover_falls_back_to_showcase_when_real_cover_is_missing() {
    let dir = TestDir::new("covers-fallback");
    let lib = fixture(dir.path(), 1); // 101 points at an empty local file
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    e.handle_command(Command::RequestCover(101));
    assert!(e.cover_inflight.contains(&101));
    let ev = next_internal(&mut e);
    match ev {
        InternalEvent::CoverLoaded { track_id, cover } => {
            assert_eq!(track_id, 101);
            let cover = cover.expect("missing art falls back to showcase cover");
            e.handle_internal(InternalEvent::CoverLoaded {
                track_id,
                cover: Some(cover),
            });
        }
        other => panic!("expected CoverLoaded, got {other:?}"),
    }
    let cover = e.covers.get(&101).expect("fallback cover cached in memory");
    assert_eq!(cover.width, 96);
    assert_eq!(cover.height, 96);
    assert_eq!(cover.rgba.len(), 96 * 96 * 4);
    assert!(
        cover
            .rgba
            .iter()
            .skip(3)
            .step_by(4)
            .all(|&alpha| alpha == 255),
        "fallback cover is opaque"
    );
    assert!(e.cover_inflight.is_empty());
    assert!(!e.cover_missing.contains(&101));
    // The generated fallback is never written to the disk cache.
    let covers_dir = dir.path().join("covers");
    let cached = std::fs::read_dir(&covers_dir)
        .map(|entries| entries.flatten().collect::<Vec<_>>())
        .unwrap_or_default();
    assert!(
        cached.is_empty(),
        "fallback cover not written to disk cache"
    );
}

#[test]
fn cover_cache_is_capped_and_ejects_oldest() {
    let dir = TestDir::new("covers-cap");
    let lib = fixture(dir.path(), 70); // local ids 101..=170
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    for id in 101..=170u64 {
        e.handle_internal(InternalEvent::CoverLoaded {
            track_id: id,
            cover: Some(rgba_cover((id % 251) as u8)),
        });
    }
    assert_eq!(e.covers.len(), COVER_CACHE_CAP);
    assert_eq!(e.cover_order.len(), COVER_CACHE_CAP);
    for id in 101..=106u64 {
        assert!(!e.covers.contains_key(&id), "track {id} evicted");
    }
    assert!(e.covers.contains_key(&170));
    assert_eq!(e.cover_order.front().copied(), Some(107));
    assert_eq!(e.cover_order.back().copied(), Some(170));
}

#[test]
fn remove_track_clears_cover_caches() {
    let dir = TestDir::new("covers-remove");
    let lib = fixture(dir.path(), 2);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_internal(InternalEvent::CoverLoaded {
        track_id: 101,
        cover: Some(rgba_cover(5)),
    });
    e.cover_inflight.insert(101);
    e.cover_missing.insert(102); // loader spawn-failure safety state
    assert!(e.covers.contains_key(&101));
    assert!(e.cover_missing.contains(&102));

    e.handle_command(Command::RemoveTrack(101));
    assert!(!e.covers.contains_key(&101));
    assert!(!e.cover_order.contains(&101));
    assert!(!e.cover_inflight.contains(&101));
    e.handle_command(Command::RemoveTrack(102));
    assert!(!e.cover_missing.contains(&102));

    // A late CoverLoaded for a removed track never re-populates the cache.
    e.handle_internal(InternalEvent::CoverLoaded {
        track_id: 101,
        cover: Some(rgba_cover(9)),
    });
    assert!(!e.covers.contains_key(&101));
}

#[test]
fn remove_track_removes_cover_disk_cache_unless_shared() {
    let dir = TestDir::new("covers-remove-disk");
    let lib = fixture(dir.path(), 2); // 101, 102 local + 200 yt
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let covers_dir = dir.path().join("covers");
    std::fs::create_dir_all(&covers_dir).unwrap();
    let t101 = e.library.track(101).unwrap().clone();
    let t102 = e.library.track(102).unwrap().clone();
    let p101 = crate::covers::cache_prefix(&t101);
    let p102 = crate::covers::cache_prefix(&t102);
    for size in [32u32, 96, 128] {
        std::fs::write(covers_dir.join(format!("{p101}-{size}.rgba")), b"cache").unwrap();
    }
    std::fs::write(covers_dir.join(format!("{p102}-96.rgba")), b"cache").unwrap();

    // Removing 101 deletes all its cached sizes, leaves 102's cache alone.
    e.handle_command(Command::RemoveTrack(101));
    assert!(!covers_dir.join(format!("{p101}-32.rgba")).exists());
    assert!(!covers_dir.join(format!("{p101}-96.rgba")).exists());
    assert!(!covers_dir.join(format!("{p101}-128.rgba")).exists());
    assert!(covers_dir.join(format!("{p102}-96.rgba")).exists());
    assert!(logs_contain(&e, "Removed 3 cached cover files"));

    // In-memory cleanup still works alongside disk cleanup.
    e.handle_internal(InternalEvent::CoverLoaded {
        track_id: 102,
        cover: Some(rgba_cover(7)),
    });
    assert!(e.covers.contains_key(&102));
    e.handle_command(Command::RemoveTrack(102));
    assert!(!e.covers.contains_key(&102));
    assert!(!covers_dir.join(format!("{p102}-96.rgba")).exists());

    // Two library tracks sharing a cache prefix (the same YouTube video in two
    // URL forms): removing one keeps the cache until the last owner is gone.
    let shared_lib = Library {
        tracks: vec![
            yt_track(1, "https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            yt_track(2, "https://youtu.be/dQw4w9WgXcQ"),
        ],
        groups: Vec::new(),
    };
    let (mut e2, _w2) = Engine::for_test(
        dir.path().to_path_buf(),
        shared_lib,
        Vec::new(),
        cable_settings(),
    );
    let t1 = e2.library.track(1).unwrap().clone();
    let prefix = crate::covers::cache_prefix(&t1);
    let shared_file = covers_dir.join(format!("{prefix}-96.rgba"));
    std::fs::write(&shared_file, b"shared").unwrap();
    e2.handle_command(Command::RemoveTrack(1));
    assert!(
        shared_file.exists(),
        "other track still shares the cache prefix"
    );
    e2.handle_command(Command::RemoveTrack(2));
    assert!(!shared_file.exists(), "last owner removed the cache");
}

// ------------------------------------------------------------------ directory import

#[test]
fn import_local_files_scans_directories_recursively() {
    let dir = TestDir::new("import-dir");
    let lib = fixture(dir.path(), 1); // 101 + yt 200
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let album = dir.path().join("album");
    let disc = album.join("disc1");
    std::fs::create_dir_all(&disc).unwrap();
    std::fs::write(album.join("root song.mp3"), b"").unwrap();
    std::fs::write(disc.join("nested.wav"), b"").unwrap();
    std::fs::write(disc.join("notes.txt"), b"").unwrap();

    e.handle_command(Command::ImportLocalFiles(vec![album]));
    pump_until_local_scan(&mut e);
    assert_eq!(
        e.library.tracks.len(),
        4,
        "2 fixture tracks + 2 directory files"
    );
    assert!(e.dirty.library);
    let titles: Vec<String> = e.library.tracks.iter().map(|t| t.title.clone()).collect();
    assert!(titles.contains(&"root song".to_string()), "{titles:?}");
    assert!(titles.contains(&"nested".to_string()), "{titles:?}");
    assert!(logs_contain(
        &e,
        "Imported 2 tracks (skipped 1 unsupported file)"
    ));

    // Importing the directory again adds nothing (all duplicates plus notes.txt).
    e.dirty.library = false;
    e.handle_command(Command::ImportLocalFiles(vec![dir.path().join("album")]));
    pump_until_local_scan(&mut e);
    assert_eq!(e.library.tracks.len(), 4);
    assert!(!e.dirty.library);
    assert!(logs_contain(
        &e,
        "Imported 0 tracks (skipped 2 duplicates, 1 unsupported file)"
    ));
    let notice = e.notice.clone().expect("zero-added error notice");
    assert_eq!(notice.level, NoticeLevel::Error);
    assert!(notice.message.contains("3 skipped"), "{}", notice.message);
    assert!(notice.message.contains("notes.txt"), "{}", notice.message);
}

// ------------------------------------------------------------------ pause/resume fades

#[test]
fn pause_and_resume_use_fade_commands_when_enabled_and_cut_when_disabled() {
    for (tag, settings, pause_kind, resume_kind) in [
        ("default", cable_settings(), "fade_pause", "fade_resume"),
        (
            "toggle-off",
            Settings {
                pause_crossfade: false,
                ..cable_settings()
            },
            "pause",
            "resume",
        ),
        (
            "zero-ms",
            Settings {
                pause_crossfade: true,
                scene_transition_ms: 0,
                ..cable_settings()
            },
            "pause",
            "resume",
        ),
    ] {
        let dir = TestDir::new(&format!("pause-fade-{tag}"));
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
        obs_scene(&mut e, "S");
        let _ = audio_kinds(&w);

        // TogglePause
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Paused, "{tag}");
        assert!(e.playlist(1).unwrap().paused, "{tag}");
        assert_eq!(audio_kinds(&w), vec![pause_kind], "{tag} toggle pause");
        e.handle_command(Command::TogglePause);
        assert_eq!(e.playback.state, PlayState::Playing, "{tag}");
        assert!(!e.playlist(1).unwrap().paused, "{tag}");
        assert_eq!(audio_kinds(&w), vec![resume_kind], "{tag} toggle resume");

        // SetPlaylistPaused
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: true,
        });
        assert_eq!(e.playback.state, PlayState::Paused, "{tag}");
        assert_eq!(audio_kinds(&w), vec![pause_kind], "{tag} playlist pause");
        e.handle_command(Command::SetPlaylistPaused {
            id: 1,
            paused: false,
        });
        assert_eq!(e.playback.state, PlayState::Playing, "{tag}");
        assert_eq!(audio_kinds(&w), vec![resume_kind], "{tag} playlist resume");
    }

    // Default pause/resume fades use the shared transition duration (500 ms).
    let dir = TestDir::new("pause-fade-duration");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let _ = audio_kinds(&w);
    e.handle_command(Command::TogglePause);
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [AudioCommand::FadePause { duration_ms: 500 }]
        ),
        "{cmds:?}"
    );
    e.handle_command(Command::TogglePause);
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [AudioCommand::FadeResume { duration_ms: 500 }]
        ),
        "{cmds:?}"
    );
}

#[test]
fn paused_playlist_track_ended_during_pause_fade_does_not_advance() {
    let dir = TestDir::new("paused-track-ended");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

    // A pending source error + TrackEnded during the pause fade: never advance,
    // never log a failure, clear the pending error and stay silent.
    let gen = e.current.as_ref().unwrap().generation;
    e.handle_internal(InternalEvent::Source {
        generation: gen,
        event: SourceEvent::Failed {
            message: "late error".into(),
        },
    });
    end_voice(&mut e);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert!(e.playlist(1).unwrap().paused, "pause flag persists");
    assert!(e.pending_source_error.is_none());
    assert_eq!(e.consecutive_failures, 0);
    assert!(!logs_contain(&e, "Playback failed"));
    assert!(audio_kinds(&w).is_empty(), "no next track started");

    // Unpausing the silent live playlist starts per on_enter.
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: false,
    });
    assert_eq!(e.playback.state, PlayState::Playing);
    assert!(e.playback.track_id.is_some());
    assert_eq!(audio_kinds(&w), vec!["resume", "play"]);
}

// ------------------------------------------------------------------ track-change fades

#[test]
fn track_fade_applies_to_next_prev_and_natural_advance() {
    let dir = TestDir::new("track-fade");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let _ = audio_kinds(&w);

    // Next: SetPaused(false) then Transition with fade_out/fade_in = 500.
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 2);
    assert!(matches!(cmds[0], AudioCommand::SetPaused(false)));
    assert!(matches!(
        cmds[1],
        AudioCommand::Transition {
            fade_out_ms: 500,
            fade_in_ms: 500,
            ..
        }
    ));

    // Prev: same.
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.track_id, Some(101));
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [
                AudioCommand::SetPaused(false),
                AudioCommand::Transition {
                    fade_out_ms: 500,
                    fade_in_ms: 500,
                    ..
                }
            ]
        ),
        "{cmds:?}"
    );

    // Natural advance: fades the next track in.
    end_voice(&mut e);
    assert_eq!(e.playback.track_id, Some(102));
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [
                AudioCommand::SetPaused(false),
                AudioCommand::Transition {
                    fade_out_ms: 500,
                    fade_in_ms: 500,
                    ..
                }
            ]
        ),
        "{cmds:?}"
    );

    // Seek stays immediate (no Transition).
    e.handle_command(Command::Seek { position_ms: 1000 });
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
        ),
        "{cmds:?}"
    );

    // Next from stopped uses the track fade too (fade-in of the new voice).
    e.handle_command(Command::Stop);
    let _ = audio_kinds(&w);
    stale_end(&mut e); // stale stop end
    e.handle_command(Command::Next);
    assert_eq!(e.playback.state, PlayState::Playing);
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [
                AudioCommand::SetPaused(false),
                AudioCommand::Transition {
                    fade_out_ms: 500,
                    fade_in_ms: 500,
                    ..
                }
            ]
        ),
        "{cmds:?}"
    );

    // Disabled track fade (toggle off or 0 ms): Next and natural advance use Play.
    for (tag, settings) in [
        (
            "off",
            Settings {
                track_crossfade: false,
                ..cable_settings()
            },
        ),
        (
            "zero",
            Settings {
                track_crossfade: true,
                scene_transition_ms: 0,
                ..cable_settings()
            },
        ),
    ] {
        let dir = TestDir::new(&format!("track-fade-{tag}"));
        let lib = fixture(dir.path(), 2);
        let pls = vec![playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        )];
        let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
        obs_scene(&mut e, "S");
        let _ = audio_kinds(&w);
        e.handle_command(Command::Next);
        assert_eq!(e.playback.track_id, Some(102));
        assert_eq!(audio_kinds(&w), vec!["resume", "play"], "{tag} Next");
        end_voice(&mut e);
        assert_eq!(
            audio_kinds(&w),
            vec!["resume", "play"],
            "{tag} natural advance"
        );
    }
}

#[test]
fn next_while_paused_replaces_held_voice_without_transition() {
    let dir = TestDir::new("next-paused-no-transition");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let _ = audio_kinds(&w);
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

    // Next from a held paused voice: immediate replacement, no Transition.
    e.handle_command(Command::Next);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert!(!e.playlist(1).unwrap().paused);
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
        ),
        "{cmds:?}"
    );

    // Prev while paused replaces immediately too.
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    let _ = audio_kinds(&w);
    e.handle_command(Command::Prev);
    assert_eq!(e.playback.state, PlayState::Playing);
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
        ),
        "{cmds:?}"
    );
}

#[test]
fn scene_switch_from_paused_voice_does_not_wake_it() {
    let dir = TestDir::new("scene-from-paused");
    let lib = fixture(dir.path(), 2);
    let mut pls = vec![
        playlist(
            1,
            "One",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
        playlist(
            2,
            "Two",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[102],
        ),
        playlist(
            3,
            "Silent",
            Some("Scene 3"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[],
        ),
        playlist(
            4,
            "Paused",
            Some("Scene 4"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
    ];
    pls[3].paused = true;
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "Scene 1");
    assert_eq!(e.playback.track_id, Some(101));
    let _ = audio_kinds(&w);

    // Pause (held voice).
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(audio_kinds(&w), vec!["fade_pause"]);

    // Switch to a playing scene: the held paused voice is not woken by a
    // Transition; the new scene's track starts with an immediate Play.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    let cmds = w.audio_cmds();
    assert!(
        matches!(
            cmds.as_slice(),
            [AudioCommand::SetPaused(false), AudioCommand::Play { .. }]
        ),
        "{cmds:?}"
    );

    // Pause again, then switch to a paused scene: Stop, not FadeOut/Transition.
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    let _ = audio_kinds(&w);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(4));
    let cmds = w.audio_cmds();
    assert!(matches!(cmds.as_slice(), [AudioCommand::Stop]), "{cmds:?}");

    // Same with an empty scene (after resuming Scene 1 and pausing it again).
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 1".into(),
    }));
    assert!(e.playlist(1).unwrap().paused);
    assert_eq!(e.playback.state, PlayState::Stopped);
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: false,
    });
    assert_eq!(e.playback.state, PlayState::Playing);
    let _ = audio_kinds(&w);
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    let _ = audio_kinds(&w);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 3".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    let cmds = w.audio_cmds();
    assert!(matches!(cmds.as_slice(), [AudioCommand::Stop]), "{cmds:?}");
}

// ------------------------------------------------------------------ custom themes

fn theme_json(name: &str, accent: &str) -> String {
    format!(
        r##"{{
                "name": "{name}",
                "light": false,
                "bg": "#101010",
                "panel": "#202020",
                "panel_deep": "#303030",
                "card": "#404040",
                "card_hover": "#505050",
                "field": "#606060",
                "border": "#707070",
                "border_soft": "#808080",
                "text": "#e0e0e0",
                "muted": "#b0b0b0",
                "faint": "#909090",
                "accent": "{accent}",
                "accent_soft": "#123456",
                "purple": "#aabbcc",
                "amber": "#ddeeff",
                "red": "#ff0000"
            }}"##
    )
}

#[test]
fn theme_initial_load_loads_custom_themes_and_skips_corrupt_files() {
    let dir = TestDir::new("theme-load");
    let themes_dir = storage::themes_dir(dir.path());
    std::fs::create_dir_all(&themes_dir).unwrap();
    std::fs::write(
        themes_dir.join("ocean.json"),
        theme_json("Ocean", "#0097ff"),
    )
    .unwrap();
    std::fs::write(themes_dir.join("broken.json"), "{ not json").unwrap();

    let lib = fixture(dir.path(), 1);
    let settings = Settings {
        theme: "ocean".into(),
        ..cable_settings()
    };
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
    e.dirty.settings = false;
    let (warnings, reset) = e.load_themes_into_state();
    assert_eq!(warnings, 1, "corrupt theme file warned once");
    assert_eq!(reset, None, "selected custom theme exists");
    assert_eq!(e.settings.theme, "ocean");
    assert!(!e.dirty.settings);
    assert_eq!(e.custom_themes.len(), 1);
    assert_eq!(e.custom_themes[0].id, "ocean");
    assert_eq!(e.custom_themes[0].palette.name, "Ocean");
    assert!(logs_contain(&e, "Skipped theme file 'broken.json'"));
    let snap = e.snapshot();
    assert_eq!(snap.custom_themes, e.custom_themes);
    assert_eq!(snap.notice, None);

    // Built-in selections are kept without dirtying settings.
    e.settings.theme = "mocha".into();
    let (_, reset) = e.load_themes_into_state();
    assert_eq!(reset, None);
    assert_eq!(e.settings.theme, "mocha");
    assert!(!e.dirty.settings);

    // Custom ids match case-insensitively.
    e.settings.theme = "Ocean".into();
    let (_, reset) = e.load_themes_into_state();
    assert_eq!(reset, None);
    assert_eq!(e.settings.theme, "Ocean");
}

#[test]
fn theme_missing_selected_theme_falls_back_to_graphite() {
    let dir = TestDir::new("theme-missing");
    let lib = fixture(dir.path(), 1);
    let settings = Settings {
        theme: "ghost".into(),
        ..cable_settings()
    };
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
    e.dirty.settings = false;
    let (warnings, reset) = e.load_themes_into_state();
    assert_eq!(warnings, 0);
    assert_eq!(reset.as_deref(), Some("ghost"));
    assert_eq!(e.settings.theme, "graphite");
    assert!(e.dirty.settings, "fallback must persist");
    assert!(logs_contain(
        &e,
        "Theme \"ghost\" not found; using Graphite"
    ));
}

#[test]
fn theme_import_reload_template_delete_commands_publish_notices() {
    let dir = TestDir::new("theme-cmds");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let incoming = dir.path().join("incoming");
    std::fs::create_dir_all(&incoming).unwrap();

    // Invalid JSON import: error notice seq 1, themes untouched.
    let bad = incoming.join("broken.json");
    std::fs::write(&bad, "{ nope").unwrap();
    e.handle_command(Command::ImportCustomTheme { path: bad });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 1);
    assert_eq!(n.level, NoticeLevel::Error);
    assert!(
        n.message.contains("Could not import theme"),
        "{}",
        n.message
    );
    assert!(e.custom_themes.is_empty());
    assert!(!storage::themes_dir(dir.path()).join("broken.json").exists());

    // Built-in id import: error notice seq 2.
    let builtin = incoming.join("Graphite.json");
    std::fs::write(&builtin, theme_json("Graphite", "#0097ff")).unwrap();
    e.handle_command(Command::ImportCustomTheme { path: builtin });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 2);
    assert_eq!(n.level, NoticeLevel::Error);
    assert!(n.message.contains("built-in"), "{}", n.message);
    assert!(e.custom_themes.is_empty());

    // Valid import: copied under themes/, loaded, success notice seq 3.
    let good = incoming.join("Ocean-Blue.json");
    std::fs::write(&good, theme_json("  Ocean Blue  ", "#0097FF")).unwrap();
    e.handle_command(Command::ImportCustomTheme { path: good });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 3);
    assert_eq!(n.level, NoticeLevel::Success);
    assert!(n.message.contains("Ocean Blue"), "{}", n.message);
    assert!(n.message.contains("ocean-blue"), "{}", n.message);
    assert!(storage::themes_dir(dir.path())
        .join("ocean-blue.json")
        .is_file());
    assert_eq!(e.custom_themes.len(), 1);
    assert_eq!(e.custom_themes[0].id, "ocean-blue");
    e.publish();
    let snap = e.snap_slot.lock().unwrap().clone();
    assert_eq!(snap.custom_themes, e.custom_themes);
    assert_eq!(snap.notice.as_ref(), Some(&n));

    // Select the custom theme, then delete it: resets selection to Graphite.
    let mut s = e.settings.clone();
    s.theme = "ocean-blue".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.theme, "ocean-blue");
    e.handle_command(Command::DeleteCustomTheme {
        id: "Ocean-Blue".into(),
    });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 4);
    assert_eq!(n.level, NoticeLevel::Success);
    assert!(n.message.contains("Deleted custom theme"), "{}", n.message);
    assert!(n.message.contains("reset to Graphite"), "{}", n.message);
    assert_eq!(e.settings.theme, "graphite");
    assert!(e.dirty.settings);
    assert!(e.custom_themes.is_empty());
    assert!(!storage::themes_dir(dir.path())
        .join("ocean-blue.json")
        .exists());

    // Deleting the same (missing) theme again is an error notice.
    e.handle_command(Command::DeleteCustomTheme {
        id: "ocean-blue".into(),
    });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 5);
    assert_eq!(n.level, NoticeLevel::Error);
    assert!(
        n.message.contains("Could not delete theme"),
        "{}",
        n.message
    );

    // Deleting a built-in id is an error notice too.
    e.handle_command(Command::DeleteCustomTheme {
        id: "graphite".into(),
    });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 6);
    assert_eq!(n.level, NoticeLevel::Error);
    assert!(n.message.contains("built-in"), "{}", n.message);

    // Template: creates themes/custom-theme.json, loads it, notice has the path.
    e.handle_command(Command::CreateCustomThemeTemplate);
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 7);
    assert_eq!(n.level, NoticeLevel::Success);
    let template_path = storage::themes_dir(dir.path()).join("custom-theme.json");
    assert!(template_path.is_file());
    assert!(
        n.message.contains(&template_path.display().to_string()),
        "{}",
        n.message
    );
    assert_eq!(e.custom_themes.len(), 1);
    assert_eq!(e.custom_themes[0].id, "custom-theme");

    // Creating the template again fails (already exists).
    e.handle_command(Command::CreateCustomThemeTemplate);
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 8);
    assert_eq!(n.level, NoticeLevel::Error);
    assert!(
        n.message.contains("Could not create theme template"),
        "{}",
        n.message
    );

    // Reload picks up a newly added file and skips a corrupt one with a warning.
    std::fs::write(
        storage::themes_dir(dir.path()).join("lagoon.json"),
        theme_json("Lagoon", "#00ffaa"),
    )
    .unwrap();
    std::fs::write(storage::themes_dir(dir.path()).join("bad.json"), "{oops").unwrap();
    e.handle_command(Command::ReloadCustomThemes);
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 9);
    assert_eq!(n.level, NoticeLevel::Success);
    assert!(
        n.message.contains("Reloaded 2 custom themes"),
        "{}",
        n.message
    );
    assert!(n.message.contains("1 warning"), "{}", n.message);
    let ids: Vec<&str> = e.custom_themes.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["custom-theme", "lagoon"]);
    assert!(logs_contain(&e, "Skipped theme file 'bad.json'"));
}

#[test]
fn theme_save_command_writes_loads_selects_and_persists() {
    let dir = TestDir::new("theme-save-cmd");
    let cfg = dir.path().join("config");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(cfg.clone(), lib, Vec::new(), cable_settings());
    assert_eq!(e.settings.theme, "graphite");

    // New theme: id/name trimmed and lowercased, file written under config/themes/,
    // loaded into the snapshot and selected.
    let palette: ThemePalette = serde_json::from_str(&theme_json("  Aurora  ", "#00ffaa")).unwrap();
    e.handle_command(Command::SaveCustomTheme {
        id: "  Aurora  ".into(),
        palette: palette.clone(),
    });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 1);
    assert_eq!(n.level, NoticeLevel::Success);
    assert_eq!(n.message, "Saved custom theme \"Aurora\"");
    let saved_palette = ThemePalette {
        name: "Aurora".into(),
        ..palette
    };
    let theme_path = storage::themes_dir(&cfg).join("aurora.json");
    assert!(theme_path.is_file());
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&theme_path).unwrap()).unwrap();
    assert_eq!(written["id"], "aurora");
    assert_eq!(written["name"], "Aurora");
    assert_eq!(written["accent"], "#00ffaa");
    assert_eq!(
        e.custom_themes,
        vec![CustomTheme {
            id: "aurora".into(),
            palette: saved_palette.clone(),
        }]
    );
    assert_eq!(e.settings.theme, "aurora");
    assert!(e.dirty.settings, "selection must persist");

    e.publish();
    let snap = e.snap_slot.lock().unwrap().clone();
    assert_eq!(snap.settings.theme, "aurora");
    assert_eq!(snap.custom_themes, e.custom_themes);
    assert_eq!(snap.notice.as_ref(), Some(&n));

    // Persisted to settings.json after the debounce window.
    e.last_save = Instant::now() - Duration::from_secs(2);
    e.on_tick();
    assert!(!e.dirty.settings);
    assert_eq!(storage::load_settings(&cfg).theme, "aurora");

    // Overwriting the same id (case-insensitive id) updates the palette and keeps it selected.
    let mut edited: ThemePalette =
        serde_json::from_str(&theme_json("Aurora Night", "#ff8800")).unwrap();
    edited.light = true;
    e.handle_command(Command::SaveCustomTheme {
        id: "AURORA".into(),
        palette: edited.clone(),
    });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 2);
    assert_eq!(n.level, NoticeLevel::Success);
    assert_eq!(n.message, "Saved custom theme \"Aurora Night\"");
    assert_eq!(e.custom_themes.len(), 1);
    assert_eq!(e.custom_themes[0].id, "aurora");
    assert_eq!(e.custom_themes[0].palette, edited);
    assert_eq!(e.settings.theme, "aurora");
    let (loaded, warnings) = storage::load_custom_themes(&cfg);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].palette, edited);

    // A second theme with a blank name falls back to its id in the notice and is selected.
    let quiet: ThemePalette = serde_json::from_str(&theme_json("   ", "#336699")).unwrap();
    e.handle_command(Command::SaveCustomTheme {
        id: "Breeze".into(),
        palette: quiet,
    });
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 3);
    assert_eq!(n.level, NoticeLevel::Success);
    assert_eq!(n.message, "Saved custom theme \"breeze\"");
    let ids: Vec<&str> = e.custom_themes.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["aurora", "breeze"]);
    assert_eq!(e.custom_themes[1].palette.name, "");
    assert_eq!(e.settings.theme, "breeze");
    e.last_save = Instant::now() - Duration::from_secs(2);
    e.on_tick();
    assert_eq!(storage::load_settings(&cfg).theme, "breeze");
}

#[test]
fn theme_save_command_avoids_redundant_settings_and_theme_writes() {
    let dir = TestDir::new("theme-save-writes");
    let cfg = dir.path().join("config");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(cfg.clone(), lib, Vec::new(), cable_settings());
    assert_eq!(e.settings.theme, "graphite");
    e.dirty.settings = false;

    let palette: ThemePalette = serde_json::from_str(&theme_json("Cozy", "#00aa88")).unwrap();
    // Saving a new theme selects it and dirties settings so the new selection persists.
    e.handle_command(Command::SaveCustomTheme {
        id: "cozy".into(),
        palette: palette.clone(),
    });
    assert_eq!(e.settings.theme, "cozy");
    assert!(e.dirty.settings, "new selection must persist");
    assert_eq!(e.notice.as_ref().unwrap().seq, 1);
    assert_eq!(
        e.notice.as_ref().unwrap().message,
        "Saved custom theme \"Cozy\""
    );

    // Flush settings.json once, then record bytes + mtimes of settings.json and the theme file.
    e.last_save = Instant::now() - Duration::from_secs(2);
    e.on_tick();
    assert!(!e.dirty.settings);
    let settings_path = cfg.join("settings.json");
    let theme_path = storage::themes_dir(&cfg).join("cozy.json");
    assert!(settings_path.is_file());
    assert!(theme_path.is_file());
    let settings_bytes = std::fs::read(&settings_path).unwrap();
    let settings_mtime = std::fs::metadata(&settings_path)
        .unwrap()
        .modified()
        .unwrap();
    let theme_bytes = std::fs::read(&theme_path).unwrap();
    let theme_mtime = std::fs::metadata(&theme_path).unwrap().modified().unwrap();
    assert_eq!(storage::load_settings(&cfg).theme, "cozy");

    // Repeat-saving the identical selected theme: no theme file write, no settings dirty.
    e.handle_command(Command::SaveCustomTheme {
        id: "cozy".into(),
        palette: palette.clone(),
    });
    assert_eq!(e.notice.as_ref().unwrap().seq, 2);
    assert_eq!(
        e.notice.as_ref().unwrap().message,
        "Saved custom theme \"Cozy\""
    );
    assert!(
        !e.dirty.settings,
        "repeat save of the selected theme must not dirty settings"
    );
    assert_eq!(
        std::fs::read(&theme_path).unwrap(),
        theme_bytes,
        "repeat identical save leaves the theme file unchanged"
    );
    assert_eq!(
        std::fs::metadata(&theme_path).unwrap().modified().unwrap(),
        theme_mtime,
        "repeat identical save skips the theme file write entirely"
    );
    // Force a flush window: because settings are not dirty, settings.json is not rewritten.
    e.last_save = Instant::now() - Duration::from_secs(2);
    e.on_tick();
    assert!(!e.dirty.settings);
    assert_eq!(std::fs::read(&settings_path).unwrap(), settings_bytes);
    assert_eq!(
        std::fs::metadata(&settings_path)
            .unwrap()
            .modified()
            .unwrap(),
        settings_mtime
    );

    // Overwriting the already-selected custom theme with a new palette/name: the theme
    // file is updated and the notice reports it, but settings stay clean and
    // settings.json stays byte-identical.
    let mut edited: ThemePalette =
        serde_json::from_str(&theme_json("Cozy Night", "#ff8800")).unwrap();
    edited.light = true;
    e.handle_command(Command::SaveCustomTheme {
        id: "COZY".into(),
        palette: edited.clone(),
    });
    assert_eq!(e.notice.as_ref().unwrap().seq, 3);
    assert_eq!(
        e.notice.as_ref().unwrap().message,
        "Saved custom theme \"Cozy Night\""
    );
    assert_eq!(e.settings.theme, "cozy");
    assert!(
        !e.dirty.settings,
        "editing the selected custom theme must not dirty settings"
    );
    assert_ne!(
        std::fs::read(&theme_path).unwrap(),
        theme_bytes,
        "palette edit updates the theme file"
    );
    assert_eq!(e.custom_themes.len(), 1);
    assert_eq!(e.custom_themes[0].id, "cozy");
    assert_eq!(e.custom_themes[0].palette, edited);
    e.last_save = Instant::now() - Duration::from_secs(2);
    e.on_tick();
    assert!(!e.dirty.settings);
    assert_eq!(
        std::fs::read(&settings_path).unwrap(),
        settings_bytes,
        "settings.json bytes stay unchanged while only the theme file changed"
    );
    assert_eq!(
        std::fs::metadata(&settings_path)
            .unwrap()
            .modified()
            .unwrap(),
        settings_mtime
    );
    assert_eq!(storage::load_settings(&cfg).theme, "cozy");

    // Saving a different new theme changes the selection again => settings dirty once more.
    let second: ThemePalette = serde_json::from_str(&theme_json("Harbor", "#3366ff")).unwrap();
    e.handle_command(Command::SaveCustomTheme {
        id: "harbor".into(),
        palette: second,
    });
    assert_eq!(e.settings.theme, "harbor");
    assert!(
        e.dirty.settings,
        "switching to another theme persists the selection"
    );
}

#[test]
fn theme_save_command_errors_leave_themes_and_selection_unchanged() {
    let dir = TestDir::new("theme-save-cmd-err");
    let cfg = dir.path().join("config");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(cfg.clone(), lib, Vec::new(), cable_settings());
    let ocean: ThemePalette = serde_json::from_str(&theme_json("Ocean", "#0097ff")).unwrap();
    e.handle_command(Command::SaveCustomTheme {
        id: "ocean".into(),
        palette: ocean.clone(),
    });
    assert_eq!(e.settings.theme, "ocean");
    assert_eq!(e.notice.as_ref().unwrap().seq, 1);
    let themes_before = e.custom_themes.clone();
    let ocean_path = storage::themes_dir(&cfg).join("ocean.json");
    let bytes_before = std::fs::read(&ocean_path).unwrap();
    e.dirty.settings = false;

    let check = |e: &mut Engine, id: &str, palette: &ThemePalette, needle: &str, seq: u64| {
        e.handle_command(Command::SaveCustomTheme {
            id: id.into(),
            palette: palette.clone(),
        });
        let n = e.notice.clone().expect("error notice");
        assert_eq!(n.seq, seq);
        assert_eq!(n.level, NoticeLevel::Error);
        assert!(
            n.message.starts_with("Could not save theme: "),
            "{}",
            n.message
        );
        assert!(n.message.contains(needle), "{}", n.message);
        assert_eq!(e.custom_themes, themes_before);
        assert_eq!(e.settings.theme, "ocean");
        assert!(!e.dirty.settings, "failed save must not dirty settings");
        assert_eq!(
            std::fs::read(&ocean_path).unwrap(),
            bytes_before,
            "existing theme file untouched"
        );
    };

    check(&mut e, "Graphite", &ocean, "built-in", 2);
    check(&mut e, "bad id!", &ocean, "Theme id", 3);
    check(&mut e, "   ", &ocean, "Theme id is required", 4);
    check(&mut e, &"a".repeat(65), &ocean, "too long", 5);
    let mut bad_color = ocean.clone();
    bad_color.accent = "not-a-color".into();
    check(&mut e, "ocean", &bad_color, "accent", 6);
    check(&mut e, "fresh", &bad_color, "accent", 7);

    let entries: Vec<String> = std::fs::read_dir(storage::themes_dir(&cfg))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["ocean.json"], "failed saves wrote no file");
}

#[test]
fn theme_reload_missing_selection_and_update_settings_validation() {
    let dir = TestDir::new("theme-reload-reset");
    let lib = fixture(dir.path(), 1);
    let themes_dir = storage::themes_dir(dir.path());
    std::fs::create_dir_all(&themes_dir).unwrap();
    std::fs::write(
        themes_dir.join("ocean.json"),
        theme_json("Ocean", "#0097ff"),
    )
    .unwrap();
    let settings = Settings {
        theme: "goner".into(),
        ..cable_settings()
    };
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
    e.dirty.settings = false;

    e.handle_command(Command::ReloadCustomThemes);
    let n = e.notice.clone().unwrap();
    assert_eq!(n.seq, 1);
    assert_eq!(n.level, NoticeLevel::Success);
    assert!(
        n.message.contains("Reloaded 1 custom theme"),
        "{}",
        n.message
    );
    assert!(n.message.contains("goner"), "{}", n.message);
    assert!(n.message.contains("reset to Graphite"), "{}", n.message);
    assert_eq!(e.settings.theme, "graphite");
    assert!(e.dirty.settings);
    assert!(logs_contain(
        &e,
        "Theme \"goner\" not found; using Graphite"
    ));

    // UpdateSettings: unknown themes fall back to Graphite; custom/built-in kept.
    let mut s = e.settings.clone();
    s.theme = "does-not-exist".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.theme, "graphite");
    assert!(logs_contain(
        &e,
        "Theme \"does-not-exist\" not found; using Graphite"
    ));

    let mut s = e.settings.clone();
    s.theme = "ocean".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.theme, "ocean");

    let mut s = e.settings.clone();
    s.theme = "mocha".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.theme, "mocha");
}

// ------------------------------------------------------------------ Library preview

#[test]
fn preview_track_starts_on_injected_channel_independently_of_main_playback() {
    let dir = TestDir::new("preview-start");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    let _ = w.audio_cmds(); // drain main playback start commands
    let main_playback = e.playback.clone();
    let main_current = e.current.clone();
    let main_generation = main_current.as_ref().unwrap().generation;

    assert!(w.preview_cmds().is_empty(), "no preview audio at bootstrap");
    assert_eq!(e.snapshot().preview, PreviewView::default());

    e.handle_command(Command::PreviewTrack(101));
    let cmds = w.preview_cmds();
    match cmds.as_slice() {
        [AudioCommand::SetDevice(dev), AudioCommand::SetVolume(v), AudioCommand::SetPaused(false), AudioCommand::Play { .. }] =>
        {
            assert_eq!(*dev, None, "default preview device is the Windows default");
            assert!(
                (*v - 0.5).abs() < f32::EPSILON,
                "default preview volume 0.5"
            );
        }
        other => panic!("unexpected preview commands: {other:?}"),
    }
    assert!(
        w.audio_cmds().is_empty(),
        "preview never touches the main mixer"
    );
    assert_eq!(e.playback, main_playback);
    assert_eq!(e.current.as_ref().unwrap().generation, main_generation);
    assert_eq!(e.current.as_ref().unwrap().track_id, 101);
    assert_eq!(e.settings.volume, 0.8, "main volume untouched");

    let snap = e.snapshot();
    assert_eq!(snap.preview.state, PlayState::Playing);
    assert_eq!(snap.preview.track_id, Some(101));
    assert_eq!(snap.preview.title, "Track 101");
    assert!(logs_contain(&e, "Previewing: \"Track 101\""));
    let cur = e.preview_current.as_ref().expect("preview current");
    assert_eq!(cur.track_id, 101);
    assert_eq!(cur.voice_token, 1);
}

#[test]
fn preview_restart_reuses_channel_and_stop_preview_shuts_down() {
    let dir = TestDir::new("preview-restart");
    let lib = fixture(dir.path(), 2);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let first_gen = e.preview_current.as_ref().unwrap().generation;
    let first_token = e.preview_current.as_ref().unwrap().voice_token;
    assert_eq!(first_token, 1);

    // A second PreviewTrack while active reuses the preview mixer (no Shutdown)
    // and replaces the old voice via a fresh Play/token.
    e.handle_command(Command::PreviewTrack(102));
    assert_eq!(
        preview_kinds(&w),
        vec!["device", "volume", "resume", "play"],
        "restart sends updated device/volume/Play on the existing sender"
    );
    let cur = e.preview_current.as_ref().unwrap();
    assert_eq!(cur.track_id, 102);
    assert_eq!(cur.voice_token, 2);
    assert!(cur.generation > first_gen);
    assert_eq!(e.preview.track_id, Some(102));
    assert_eq!(e.preview.title, "Track 102");
    assert_eq!(e.preview.state, PlayState::Playing);

    // StopPreview shuts the preview mixer down and clears the view.
    e.handle_command(Command::StopPreview);
    assert_eq!(preview_kinds(&w), vec!["shutdown"]);
    assert!(e.preview_current.is_none());
    assert_eq!(e.preview, PreviewView::default());
    assert_eq!(e.snapshot().preview, PreviewView::default());
    assert!(logs_contain(&e, "Preview stopped"));

    // Repeated StopPreview is a no-op (no second Shutdown/log).
    let logs_before = e.logs.len();
    e.handle_command(Command::StopPreview);
    assert!(w.preview_cmds().is_empty());
    assert_eq!(e.logs.len(), logs_before);
    assert!(w.audio_cmds().is_empty(), "main mixer untouched");
}

#[test]
fn preview_stop_replace_and_device_change_cancel_sources() {
    let dir = TestDir::new("cancel-preview");
    let lib = fixture(dir.path(), 2);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    e.handle_command(Command::PreviewTrack(101));
    let first = Arc::clone(&e.preview_current.as_ref().unwrap().cancel);
    assert!(
        !first.load(Ordering::Acquire),
        "active preview not cancelled"
    );
    let _ = w.preview_cmds();

    // A new preview replaces and cancels the old source.
    e.handle_command(Command::PreviewTrack(102));
    assert!(
        first.load(Ordering::Acquire),
        "replaced preview source is cancelled"
    );
    let second = Arc::clone(&e.preview_current.as_ref().unwrap().cancel);
    assert!(!second.load(Ordering::Acquire));
    let _ = w.preview_cmds();

    // StopPreview cancels the active source.
    e.handle_command(Command::StopPreview);
    assert!(
        second.load(Ordering::Acquire),
        "stopped preview source is cancelled"
    );
    assert!(e.preview_current.is_none());

    // Preview device change stops and cancels an active preview source.
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let third = Arc::clone(&e.preview_current.as_ref().unwrap().cancel);
    assert!(!third.load(Ordering::Acquire));
    let mut s = e.settings.clone();
    s.preview_device = Some("prev-new".into());
    s.preview_device_name = "New".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert!(
        third.load(Ordering::Acquire),
        "preview device change cancels the active source"
    );
    assert!(e.preview_current.is_none());
}

#[test]
fn preview_missing_local_file_warns_without_spawning_audio() {
    let dir = TestDir::new("preview-missing");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    let missing = dir.path().join("track1.mp3");
    // Start preview while the file exists, then remove it and preview again.
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    assert_eq!(e.preview.state, PlayState::Playing);
    std::fs::remove_file(&missing).unwrap();
    e.handle_command(Command::PreviewTrack(101));
    assert_eq!(
        preview_kinds(&w),
        vec!["shutdown"],
        "active preview stopped and no Play spawned"
    );
    assert_eq!(e.preview, PreviewView::default());
    assert!(e.preview_current.is_none());
    let notice = e.notice.as_ref().expect("missing-file notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    let expected = format!(
        "\"Track 101\" is unavailable: file not found on disk ({})",
        missing.display()
    );
    assert_eq!(notice.message, expected);
    assert!(w.audio_cmds().is_empty());

    // Already-idle preview with a missing file spawns no audio at all.
    e.notice = None;
    e.handle_command(Command::PreviewTrack(101));
    assert!(w.preview_cmds().is_empty());
    assert_eq!(e.preview, PreviewView::default());
    assert_eq!(e.notice.as_ref().unwrap().level, NoticeLevel::Warning);

    // Unknown track id.
    e.notice = None;
    e.handle_command(Command::PreviewTrack(999));
    assert!(w.preview_cmds().is_empty());
    assert_eq!(e.preview, PreviewView::default());
    let notice = e.notice.as_ref().unwrap();
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(notice.message, "Track is no longer in the library");
}

#[test]
fn remove_track_while_previewing_stops_preview() {
    let dir = TestDir::new("preview-remove");
    let lib = fixture(dir.path(), 2);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    e.handle_command(Command::RemoveTrack(101));
    assert_eq!(preview_kinds(&w), vec!["shutdown"]);
    assert!(e.preview_current.is_none());
    assert_eq!(e.preview, PreviewView::default());

    // Removing an unrelated track leaves an active preview alone.
    e.handle_command(Command::PreviewTrack(102));
    let _ = w.preview_cmds();
    e.handle_command(Command::RemoveTrack(101)); // already gone, harmless
    assert_eq!(e.preview.track_id, Some(102));
    assert_eq!(e.preview.state, PlayState::Playing);
    assert!(w.preview_cmds().is_empty());
}

#[test]
fn set_preview_volume_clamps_persists_and_updates_active_preview() {
    let dir = TestDir::new("preview-volume");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    assert_eq!(e.settings.preview_volume, 0.5);

    e.handle_command(Command::SetPreviewVolume(1.7));
    assert_eq!(e.settings.preview_volume, 1.0);
    assert!(e.dirty.settings);
    assert!(
        w.preview_cmds().is_empty(),
        "no preview audio yet → no mixer command"
    );
    e.dirty.settings = false;
    e.handle_command(Command::SetPreviewVolume(1.0));
    assert!(!e.dirty.settings, "unchanged value not dirty");

    e.handle_command(Command::SetPreviewVolume(f32::NAN));
    assert_eq!(e.settings.preview_volume, 1.0, "non-finite ignored");

    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let logs_before = e.logs.len();
    e.handle_command(Command::SetPreviewVolume(0.25));
    assert_eq!(e.settings.preview_volume, 0.25);
    assert!(e.dirty.settings);
    let cmds = w.preview_cmds();
    match cmds.as_slice() {
        [AudioCommand::SetVolume(v)] => assert!((*v - 0.25).abs() < f32::EPSILON),
        other => panic!("expected one preview SetVolume, got {other:?}"),
    }
    assert_eq!(e.logs.len(), logs_before, "no log spam on volume change");
    assert_eq!(e.preview.state, PlayState::Playing);
    assert!(w.audio_cmds().is_empty());
}

#[test]
fn update_settings_preview_device_and_volume() {
    let dir = TestDir::new("preview-settings");
    let lib = fixture(dir.path(), 2);
    let initial = Settings {
        preview_device: Some("prev-old".into()),
        preview_device_name: "Old Speakers".into(),
        preview_volume: 0.5,
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), initial.clone());
    e.handle_command(Command::PreviewTrack(101));
    let cmds = w.preview_cmds();
    match cmds.as_slice() {
        [AudioCommand::SetDevice(dev), AudioCommand::SetVolume(v), AudioCommand::SetPaused(false), AudioCommand::Play { .. }] =>
        {
            assert_eq!(dev.as_deref(), Some("prev-old"));
            assert!((*v - 0.5).abs() < f32::EPSILON);
        }
        other => panic!("unexpected preview commands: {other:?}"),
    }

    // Volume change through UpdateSettings updates an active preview; the
    // preview device name is engine-owned and preserved when the device is unchanged.
    e.dirty.settings = false;
    let mut s = e.settings.clone();
    s.preview_volume = 0.2;
    s.preview_device_name = "stale".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.preview_volume, 0.2);
    assert_eq!(e.settings.preview_device_name, "Old Speakers");
    assert!(e.dirty.settings);
    let cmds = w.preview_cmds();
    match cmds.as_slice() {
        [AudioCommand::SetVolume(v)] => assert!((*v - 0.2).abs() < f32::EPSILON),
        other => panic!("expected preview SetVolume, got {other:?}"),
    }
    assert_eq!(e.preview.state, PlayState::Playing);

    // Device change stops the active preview and logs the new display name.
    let mut s = e.settings.clone();
    s.preview_device = Some("prev-new".into());
    s.preview_device_name = "New Headphones".into();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.preview_device.as_deref(), Some("prev-new"));
    assert_eq!(e.settings.preview_device_name, "New Headphones");
    assert_eq!(preview_kinds(&w), vec!["shutdown"]);
    assert!(e.preview_current.is_none());
    assert_eq!(e.preview, PreviewView::default());
    assert!(logs_contain(&e, "Preview output device: New Headphones"));
    assert!(
        w.audio_cmds().is_empty(),
        "main output device handling untouched"
    );

    // Selecting the system default logs "system default".
    let mut s = e.settings.clone();
    s.preview_device = None;
    s.preview_device_name = String::new();
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.preview_device, None);
    assert!(logs_contain(&e, "Preview output device: system default"));
    assert!(
        w.preview_cmds().is_empty(),
        "no active preview → nothing to shut down"
    );

    // An unrelated field change keeps the engine's stored preview device name.
    let mut s = e.settings.clone();
    s.preview_device_name = "stale-name".into();
    s.default_on_enter = OnEnter::Restart;
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.settings.preview_device_name, "");
    assert_eq!(e.settings.default_on_enter, OnEnter::Restart);
}

#[test]
fn preview_audio_events_match_tokens_and_ignore_stale_or_none() {
    let dir = TestDir::new("preview-audio-ev");
    let lib = fixture(dir.path(), 2);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let token = e.preview_current.as_ref().unwrap().voice_token;

    // Initial default-device chatter and stale tokens are ignored.
    let session = e.preview_audio_session;
    e.handle_internal(InternalEvent::PreviewAudio {
        session,
        event: AudioEvent::DeviceStarted {
            name: "Speakers".into(),
        },
    });
    e.handle_internal(InternalEvent::PreviewAudio {
        session,
        event: AudioEvent::DeviceError {
            message: "old".into(),
            voice_token: None,
        },
    });
    e.handle_internal(InternalEvent::PreviewAudio {
        session,
        event: AudioEvent::DeviceError {
            message: "old".into(),
            voice_token: Some(token + 50),
        },
    });
    e.handle_internal(InternalEvent::PreviewAudio {
        session,
        event: AudioEvent::TrackEnded {
            voice_token: token + 50,
        },
    });
    assert_eq!(e.preview.state, PlayState::Playing);
    assert_eq!(e.preview.track_id, Some(101));
    assert!(w.preview_cmds().is_empty());
    assert_eq!(
        e.audio,
        AudioView::default(),
        "preview never changes the main audio view"
    );

    // Restart: the old voice's TrackEnded is stale and ignored.
    e.handle_command(Command::PreviewTrack(102));
    let _ = w.preview_cmds();
    let new_token = e.preview_current.as_ref().unwrap().voice_token;
    assert_eq!(new_token, token + 1);
    e.handle_internal(InternalEvent::PreviewAudio {
        session,
        event: AudioEvent::TrackEnded { voice_token: token },
    });
    assert_eq!(e.preview.track_id, Some(102));
    assert_eq!(e.preview.state, PlayState::Playing);

    // Matching TrackEnded logs "Preview finished" and stops/clears.
    end_preview_voice(&mut e);
    assert_eq!(preview_kinds(&w), vec!["shutdown"]);
    assert_eq!(e.preview, PreviewView::default());
    assert!(e.preview_current.is_none());
    assert!(logs_contain(&e, "Preview finished: \"Track 102\""));
    assert_eq!(e.audio, AudioView::default());

    // Matching DeviceError warns with "Preview unavailable" and clears.
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let token = e.preview_current.as_ref().unwrap().voice_token;
    let session = e.preview_audio_session;
    e.handle_internal(InternalEvent::PreviewAudio {
        session,
        event: AudioEvent::DeviceError {
            message: "device lost".into(),
            voice_token: Some(token),
        },
    });
    assert_eq!(preview_kinds(&w), vec!["shutdown"]);
    assert_eq!(e.preview, PreviewView::default());
    assert!(e.preview_current.is_none());
    let notice = e.notice.as_ref().expect("device failure notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(notice.message, "Preview unavailable: device lost");
    assert_eq!(e.audio, AudioView::default());
}

#[test]
fn preview_audio_events_from_stale_mixer_session_are_ignored() {
    let dir = TestDir::new("preview-session");
    let lib = fixture(dir.path(), 2);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let first_session = e.preview_audio_session;
    let first_token = e.preview_current.as_ref().unwrap().voice_token;

    // Replacing the preview reuses the live preview mixer: same session, new token.
    e.handle_command(Command::PreviewTrack(102));
    let _ = w.preview_cmds();
    assert_eq!(
        e.preview_audio_session, first_session,
        "reused preview mixer keeps its session"
    );

    // Stop tears the mixer down; a fresh preview mixer gets a new session and
    // restarts its voice-token counter at 1 again.
    e.handle_command(Command::StopPreview);
    let _ = w.preview_cmds();
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let second_session = e.preview_audio_session;
    let second_token = e.preview_current.as_ref().unwrap().voice_token;
    assert!(
        second_session > first_session,
        "fresh preview mixer gets a new session"
    );
    assert_eq!(
        second_token, first_token,
        "fresh preview mixer restarts voice tokens"
    );

    // A stale session's event that matches the current voice token is ignored.
    e.handle_internal(InternalEvent::PreviewAudio {
        session: first_session,
        event: AudioEvent::TrackEnded {
            voice_token: second_token,
        },
    });
    e.handle_internal(InternalEvent::PreviewAudio {
        session: first_session,
        event: AudioEvent::DeviceError {
            message: "old device".into(),
            voice_token: Some(second_token),
        },
    });
    assert_eq!(e.preview.state, PlayState::Playing);
    assert_eq!(e.preview.track_id, Some(101));
    assert!(e.notice.is_none());
    assert!(
        w.preview_cmds().is_empty(),
        "stale session events do not stop the new preview"
    );

    // The current session's matching event is handled.
    e.handle_internal(InternalEvent::PreviewAudio {
        session: second_session,
        event: AudioEvent::TrackEnded {
            voice_token: second_token,
        },
    });
    assert_eq!(preview_kinds(&w), vec!["shutdown"]);
    assert_eq!(e.preview, PreviewView::default());
    assert!(e.preview_current.is_none());
}

#[test]
fn preview_source_failure_warns_only_for_matching_generation() {
    let dir = TestDir::new("preview-source-fail");
    let lib = fixture(dir.path(), 2);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_command(Command::PreviewTrack(101));
    let _ = w.preview_cmds();
    let gen = e.preview_current.as_ref().unwrap().generation;

    // Stale generation ignored.
    e.handle_internal(InternalEvent::PreviewSource {
        generation: gen + 1,
        event: SourceEvent::Failed {
            message: "stale".into(),
        },
    });
    assert_eq!(e.preview.state, PlayState::Playing);
    assert_eq!(e.preview.track_id, Some(101));
    assert!(w.preview_cmds().is_empty());
    assert!(e.notice.is_none());

    // Matching generation stops the preview and warns with the title.
    e.handle_internal(InternalEvent::PreviewSource {
        generation: gen,
        event: SourceEvent::Failed {
            message: "decoder exploded".into(),
        },
    });
    assert_eq!(preview_kinds(&w), vec!["shutdown"]);
    assert_eq!(e.preview, PreviewView::default());
    assert!(e.preview_current.is_none());
    let notice = e.notice.as_ref().expect("preview source failure notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(
        notice.message,
        "Preview failed for \"Track 101\": decoder exploded"
    );

    // A late failure for the stopped preview is ignored.
    e.handle_internal(InternalEvent::PreviewSource {
        generation: gen,
        event: SourceEvent::Failed {
            message: "late".into(),
        },
    });
    assert!(w.preview_cmds().is_empty());
    assert_eq!(
        e.notice.as_ref().unwrap().message,
        "Preview failed for \"Track 101\": decoder exploded"
    );
}

#[test]
fn playlist_all_missing_local_files_warns_on_scene_start() {
    let dir = TestDir::new("missing-all-start");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    std::fs::remove_file(dir.path().join("track1.mp3")).unwrap();
    std::fs::remove_file(dir.path().join("track2.mp3")).unwrap();
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.playlist_id, Some(1));
    let notice = e.notice.as_ref().expect("nothing playable notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(
        notice.message,
        "Playlist \"P\" has nothing playable: 2 local files not found on disk"
    );
    assert!(logs_contain(
        &e,
        "Playlist \"P\" has nothing playable: 2 local files not found on disk"
    ));
}

// ------------------------------------------------------------------ F-01 route switching / plugin link / installer

fn connect_view() -> PluginLinkView {
    PluginLinkView {
        state: PluginLinkState::Connected,
        plugin_version: Some("0.1.0".into()),
        protocol: Some(1),
        obs_version: Some("33.0.3".into()),
        detail: None,
        stats: Some(crate::api::PluginStats::default()),
    }
}

#[test]
fn route_switch_while_playing_restarts_same_track_at_captured_position() {
    let dir = TestDir::new("route-playing");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(
        e.mixer_voice_token.load(Ordering::Relaxed),
        e.current.as_ref().unwrap().voice_token,
        "first voice active in the mixer"
    );
    let _ = audio_kinds(&w);

    let old_cancel = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let old_token = e.current.as_ref().unwrap().voice_token;
    let gen_before = e.current.as_ref().unwrap().generation;
    let mut rt_before = e.runtimes.get(&1).unwrap().clone();
    let pl_before = e.playlist(1).unwrap().clone();

    // 7 s of audio played.
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 7);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 7_000);
    assert!(!e.dirty.settings);

    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(e.settings.audio_route, AudioRoute::ObsPlugin);
    assert!(e.dirty.settings, "route change persists in settings.json");
    assert!(logs_contain(&e, "Audio route: OBS plugin (direct)"));

    // Only SetRoute + restart (apply pause gate + Play): no Stop/FadeOut/Transition.
    let cmds = w.audio_cmds();
    let kinds: Vec<&str> = cmds.iter().map(audio_cmd_kind).collect();
    assert_eq!(kinds, vec!["route", "resume", "play"]);
    assert!(matches!(
        cmds[0],
        AudioCommand::SetRoute(AudioRoute::ObsPlugin)
    ));

    assert!(old_cancel.load(Ordering::Acquire), "old source cancelled");
    let cur = e.current.as_ref().expect("restarted voice");
    assert_eq!(cur.track_id, 101);
    assert_eq!(cur.playlist_id, 1);
    assert_eq!(cur.base_offset_ms, 7_000, "restart at captured position");
    assert!(cur.generation > gen_before);
    assert_ne!(cur.voice_token, old_token);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(e.playback.scene.as_deref(), Some("S"));
    assert_eq!(e.playback.position_ms, 7_000);

    // Playlist cursor/mode/paused/on_enter untouched; only saved remembers the spot.
    assert_eq!(e.playlist(1).unwrap(), &pl_before);
    rt_before.saved = Some(ResumePoint {
        track_id: 101,
        position_ms: 7_000,
    });
    assert_eq!(e.runtimes.get(&1).unwrap(), &rt_before);

    // A stale TrackEnded from the old voice is ignored: no advance, no new commands.
    e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: old_token,
    }));
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.current.as_ref().unwrap().track_id, 101);
    assert!(w.audio_cmds().is_empty());

    // Position continues from the captured offset on the new voice once the
    // mixer has processed the restart Play (`frames_played` reset to 0).
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, 0);
    assert_eq!(e.playback.position_ms, 7_000);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 2);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 9_000);

    // Switching back to VB-Cable while playing does the same clean swap.
    let old_cancel_cable = Arc::clone(&e.current.as_ref().unwrap().cancel);
    e.handle_command(Command::SetAudioRoute(AudioRoute::Cable));
    assert_eq!(e.settings.audio_route, AudioRoute::Cable);
    assert!(logs_contain(&e, "Audio route: VB-Cable"));
    let kinds = audio_kinds(&w);
    assert_eq!(kinds, vec!["route", "resume", "play"]);
    assert!(old_cancel_cable.load(Ordering::Acquire));
    let cur = e.current.as_ref().expect("restarted on cable");
    assert_eq!(cur.track_id, 101);
    assert_eq!(cur.base_offset_ms, 9_000);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.position_ms, 9_000);
}

#[test]
fn route_switch_on_paused_voice_stays_paused_at_same_position() {
    let dir = TestDir::new("route-paused");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 4);
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.position_ms, 4_000);
    assert!(e.playlist(1).unwrap().paused);
    let _ = audio_kinds(&w);
    let old_token = e.current.as_ref().unwrap().voice_token;
    let old_cancel = Arc::clone(&e.current.as_ref().unwrap().cancel);

    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let cmds = w.audio_cmds();
    let kinds: Vec<&str> = cmds.iter().map(audio_cmd_kind).collect();
    assert_eq!(kinds, vec!["route", "pause", "play"]);
    assert!(matches!(
        cmds[0],
        AudioCommand::SetRoute(AudioRoute::ObsPlugin)
    ));
    assert!(old_cancel.load(Ordering::Acquire));
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 4_000);
    let cur = e.current.as_ref().expect("restarted paused voice");
    assert_eq!(cur.base_offset_ms, 4_000);
    assert_ne!(cur.voice_token, old_token);
    assert!(
        e.playlist(1).unwrap().paused,
        "playlist pause flag untouched"
    );
    // A paused `Play` is counted by the mixer on its own token with frames reset.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, 0);
    assert_eq!(e.current_position_ms(), 4_000);

    // A stale end from the old paused voice is also ignored.
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 9); // bogus clock change
    e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: old_token,
    }));
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 4_000);
    assert!(w.audio_cmds().is_empty());
}

#[test]
fn sink_switch_during_in_flight_crossfade_uses_new_tracks_base_offset() {
    let dir = TestDir::new("route-crossfade");
    let lib = fixture(dir.path(), 3);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102, 103],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(
        e.mixer_voice_token.load(Ordering::Relaxed),
        e.current.as_ref().unwrap().voice_token,
        "no outgoing voice: the mixer counts the first voice"
    );
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 10);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 10_000);
    let _ = audio_kinds(&w);

    // Crossfade Next: track 102 becomes current while the mixer still fades 101
    // out (mixer token stays on the outgoing voice), so frames_played still
    // belongs to the outgoing voice.
    e.handle_command(Command::Next);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert_eq!(e.playback.track_id, Some(102));
    let cur = e.current.as_ref().unwrap();
    assert_eq!(cur.track_id, 102);
    assert!(e.swap_pending_for(cur), "mixer still counts outgoing voice");
    assert_eq!(cur.base_offset_ms, 0);

    // While the mixer has not swapped, the old voice's frames (still in
    // frames_played) are ignored for the new track's position.
    e.on_tick();
    assert_eq!(
        e.playback.position_ms, 0,
        "outgoing voice frames must not count for track 102"
    );
    assert_eq!(e.current_position_ms(), 0);
    e.save_current_to_runtime();
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 102,
            position_ms: 0
        })
    );

    // Route switch inside the fade window restarts track 102 at its base offset (0),
    // not at the old voice's 10 s.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(audio_kinds(&w), vec!["route", "resume", "play"]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 0);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 0);
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 102,
            position_ms: 0
        })
    );

    // Crossfade Next to 103, then let the mixer swap and play 2 s of the new
    // voice: a sink switch (back to VB-Cable) now captures base + frames (2 s).
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 3);
    e.handle_command(Command::Next);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert_eq!(e.playback.track_id, Some(103));
    assert!(e.swap_pending_for(e.current.as_ref().unwrap()));
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 2);
    e.on_tick();
    assert_eq!(
        e.playback.position_ms, 2_000,
        "after the mixer swap, frames count for the new track"
    );
    assert_eq!(e.current_position_ms(), 2_000);
    e.handle_command(Command::SetAudioRoute(AudioRoute::Cable));
    assert_eq!(audio_kinds(&w), vec!["route", "resume", "play"]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(103));
    assert_eq!(e.playback.position_ms, 2_000);
    let cur = e.current.as_ref().unwrap();
    assert_eq!(cur.track_id, 103);
    assert_eq!(cur.base_offset_ms, 2_000);
}

#[test]
fn paused_mid_crossfade_keeps_new_track_base_position() {
    let dir = TestDir::new("paused-crossfade");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 8);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 8_000);
    let _ = audio_kinds(&w);

    // Crossfade Next, then pause while the outgoing voice is still fading out.
    e.handle_command(Command::Next);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert_eq!(e.playback.track_id, Some(102));
    let pending = e.current.as_ref().unwrap();
    let pending_token = pending.voice_token;
    let pending_cancel = Arc::clone(&pending.cancel);
    assert!(e.swap_pending_for(pending), "mixer still counts old voice");

    // Pausing mid-fade replaces the pending Transition with a fresh paused voice
    // for the incoming track at its base offset: no gate fade on the old voice,
    // old source cancelled, state paused.
    e.handle_command(Command::TogglePause);
    assert_eq!(audio_kinds(&w), vec!["pause", "play"]);
    assert!(pending_cancel.load(Ordering::Acquire));
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 0);
    assert!(e.playlist(1).unwrap().paused);
    let cur = e.current.as_ref().expect("fresh paused voice");
    assert_eq!(cur.track_id, 102);
    assert_eq!(cur.base_offset_ms, 0);
    assert_ne!(cur.voice_token, pending_token);
    assert!(logs_contain(&e, "Playing (paused)"));

    // The fresh `Play` (even paused) is counted by the mixer on its own token
    // with frames_played reset; a paused voice at base 0 reports 0.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, 0);
    assert_eq!(e.current_position_ms(), 0);
    e.refresh_position();
    assert_eq!(e.playback.position_ms, 0);
    e.save_current_to_runtime();
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 102,
            position_ms: 0
        })
    );

    // Unpausing continues from the base offset on the same voice; no stale
    // outgoing frames leak in.
    e.handle_command(Command::TogglePause);
    assert_eq!(audio_kinds(&w), vec!["fade_resume"]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 0);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 2);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 2_000);
    assert_eq!(e.current_position_ms(), 2_000);

    // A crossfade from a non-zero base offset (e.g. Resume): pausing while the
    // mixer still counts the outgoing voice keeps that offset as the fresh
    // paused voice's base.
    let _ = audio_kinds(&w);
    e.start_track(1, 102, 4_000, false, Some(500));
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 4_000);
    assert!(e.swap_pending_for(e.current.as_ref().unwrap()));
    e.handle_command(Command::TogglePause);
    assert_eq!(audio_kinds(&w), vec!["pause", "play"]);
    assert_eq!(e.playback.state, PlayState::Paused);
    let cur = e.current.as_ref().unwrap();
    assert_eq!(cur.track_id, 102);
    assert_eq!(cur.base_offset_ms, 4_000);
    assert_eq!(e.playback.position_ms, 4_000);

    // A normal paused voice (mixer token matches, frames frozen) still counts
    // its frozen frames: base + frames_ms().
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, 0);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 2);
    assert_eq!(e.current_position_ms(), 6_000);
}

#[test]
fn pause_after_crossfade_swap_keeps_new_voice_position() {
    let dir = TestDir::new("pause-after-swap");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 8);
    e.on_tick();
    let _ = audio_kinds(&w);

    e.handle_command(Command::Next);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert_eq!(e.playback.track_id, Some(102));
    assert!(e.swap_pending_for(e.current.as_ref().unwrap()));

    // Mixer has swapped to track 102 and played 500 ms: its token now matches
    // the loaded voice, so pausing uses the normal gate path at the real offset.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 / 2);
    e.handle_command(Command::TogglePause);
    assert_eq!(audio_kinds(&w), vec!["fade_pause"]);
    assert_eq!(e.playback.state, PlayState::Paused);
    let voice_token = e.current.as_ref().unwrap().voice_token;
    assert_eq!(
        e.mixer_voice_token.load(Ordering::Relaxed),
        voice_token,
        "paused loaded voice keeps its token"
    );
    assert_eq!(e.playback.position_ms, 500);
    assert_eq!(e.current_position_ms(), 500);
    e.refresh_position();
    assert_eq!(e.playback.position_ms, 500);
    e.save_current_to_runtime();
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 102,
            position_ms: 500
        })
    );

    // A sink switch while paused uses base + frozen frames (500 ms), not base 0,
    // and stays paused at that position.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(audio_kinds(&w), vec!["route", "pause", "play"]);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 500);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 500);
}

#[test]
fn set_playlist_paused_mid_crossfade_also_starts_fresh_paused_voice() {
    let dir = TestDir::new("set-paused-crossfade");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 6);
    e.on_tick();
    let _ = audio_kinds(&w);

    e.handle_command(Command::Next);
    assert_eq!(audio_kinds(&w), vec!["resume", "transition"]);
    assert_eq!(e.playback.track_id, Some(102));
    let pending_cancel = Arc::clone(&e.current.as_ref().unwrap().cancel);

    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: true,
    });
    assert_eq!(audio_kinds(&w), vec!["pause", "play"]);
    assert!(pending_cancel.load(Ordering::Acquire));
    assert!(e.playlist(1).unwrap().paused);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 0);
    let cur = e.current.as_ref().unwrap();
    assert_eq!(cur.base_offset_ms, 0);
    assert!(e.swap_pending_for(cur));

    // Unpausing the playlist resumes the fresh paused voice from its base.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, 0);
    e.handle_command(Command::SetPlaylistPaused {
        id: 1,
        paused: false,
    });
    assert_eq!(audio_kinds(&w), vec!["fade_resume"]);
    assert!(!e.playlist(1).unwrap().paused);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.position_ms, 0);
    set_frames(&mut e, audio::SAMPLE_RATE as u64);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 1_000);
}

#[test]
fn crossfade_save_and_scene_switch_use_new_tracks_base_position() {
    let dir = TestDir::new("scene-crossfade");
    let lib = fixture(dir.path(), 3);
    let pls = vec![
        playlist(
            1,
            "P",
            Some("S"),
            PlaybackMode::Ordered,
            OnEnter::Resume,
            &[101, 102],
        ),
        playlist(
            2,
            "Other",
            Some("Other"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[103],
        ),
    ];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.track_id, Some(101));
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 5_000);

    // Crossfade Next then immediately switch scene inside the fade window: the
    // outgoing playlist remembers the NEW track 102 at its base (0), not 101's 5 s.
    e.handle_command(Command::Next);
    assert_eq!(e.playback.track_id, Some(102));
    assert!(e.swap_pending_for(e.current.as_ref().unwrap()));
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5); // still old voice's frames
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Other".into(),
    }));
    assert_eq!(
        e.runtimes.get(&1).unwrap().saved,
        Some(ResumePoint {
            track_id: 102,
            position_ms: 0
        })
    );
    assert_eq!(e.playback.track_id, Some(103));
    assert_eq!(e.playback.playlist_id, Some(2));

    // Back to S (OnEnter::Resume): resumes track 102 at its base position 0.
    set_frames(&mut e, 0);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "S".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 0);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 0);
}

#[test]
fn route_switch_when_idle_only_swaps_sink_and_same_route_is_noop() {
    let dir = TestDir::new("route-idle");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    assert!(e.current.is_none());
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(!e.dirty.settings);

    // Same-route command is a no-op: no audio command, no dirty flag, no log.
    let logs_before = e.logs.len();
    e.handle_command(Command::SetAudioRoute(AudioRoute::Cable));
    assert!(w.audio_cmds().is_empty());
    assert!(!e.dirty.settings);
    assert_eq!(e.logs.len(), logs_before);

    // Idle switch only swaps the sink.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        cmds[0],
        AudioCommand::SetRoute(AudioRoute::ObsPlugin)
    ));
    assert_eq!(e.settings.audio_route, AudioRoute::ObsPlugin);
    assert!(e.dirty.settings);
    assert!(e.current.is_none());
    assert_eq!(e.playback.state, PlayState::Stopped);

    // Repeating the same route after it is active changes nothing.
    e.dirty.settings = false;
    let logs_before = e.logs.len();
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert!(w.audio_cmds().is_empty());
    assert!(!e.dirty.settings);
    assert_eq!(e.logs.len(), logs_before);
}

#[test]
fn route_switch_missing_track_or_playlist_falls_back_gracefully() {
    // Track removed from the library while its voice is loaded.
    let dir = TestDir::new("route-missing-track");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let old_cancel = Arc::clone(&e.current.as_ref().unwrap().cancel);
    let _ = audio_kinds(&w);
    e.library.tracks.retain(|t| t.id != 101);
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(audio_kinds(&w), vec!["route"]);
    assert!(old_cancel.load(Ordering::Acquire));
    assert!(e.current.is_none());
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert_eq!(e.playback.track_id, None);
    assert_eq!(e.playback.position_ms, 0);
    assert_eq!(e.playback.playlist_id, Some(1));
    assert_eq!(e.playback.scene.as_deref(), Some("S"));

    // Playlist removed while its voice is loaded.
    let dir2 = TestDir::new("route-missing-playlist");
    let lib2 = fixture(dir2.path(), 2);
    let pls2 = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e2, w2) = Engine::for_test(dir2.path().to_path_buf(), lib2, pls2, cable_settings());
    obs_scene(&mut e2, "S");
    let old_cancel2 = Arc::clone(&e2.current.as_ref().unwrap().cancel);
    let _ = audio_kinds(&w2);
    e2.playlists.clear();
    e2.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(audio_kinds(&w2), vec!["route"]);
    assert!(old_cancel2.load(Ordering::Acquire));
    assert!(e2.current.is_none());
    assert_eq!(e2.playback.state, PlayState::Stopped);
    assert_eq!(e2.playback.track_id, None);
    assert_eq!(e2.playback.playlist_id, None);
    assert_eq!(e2.playback.scene.as_deref(), Some("S"));
}

#[test]
fn update_settings_audio_route_switches_and_echo_does_nothing() {
    let dir = TestDir::new("update-route");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 3);
    e.on_tick();
    let _ = audio_kinds(&w);

    // Unchanged settings echo: no route switch, no dirty flag.
    e.handle_command(Command::UpdateSettings(Box::new(e.settings.clone())));
    assert!(w.audio_cmds().is_empty());
    assert!(!e.dirty.settings);

    // Route change via UpdateSettings applies the same switch-at-position.
    let mut changed = e.settings.clone();
    changed.audio_route = AudioRoute::ObsPlugin;
    e.handle_command(Command::UpdateSettings(Box::new(changed)));
    assert_eq!(e.settings.audio_route, AudioRoute::ObsPlugin);
    assert!(e.dirty.settings);
    assert!(logs_contain(&e, "Audio route: OBS plugin (direct)"));
    assert_eq!(audio_kinds(&w), vec!["route", "resume", "play"]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 3_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 3_000);

    // A follow-up SetAudioRoute with the same route (e.g. UI command + echo) is a no-op.
    e.dirty.settings = false;
    let logs_before = e.logs.len();
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert!(w.audio_cmds().is_empty());
    assert!(!e.dirty.settings);
    assert_eq!(e.logs.len(), logs_before);
}

#[test]
fn device_change_on_plugin_route_does_not_restart_voice() {
    let dir = TestDir::new("plugin-route-device");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let initial = Settings {
        audio_route: AudioRoute::ObsPlugin,
        output_device: Some("old".into()),
        output_device_name: "Old".into(),
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, initial);
    obs_scene(&mut e, "S");
    assert_eq!(e.settings.audio_route, AudioRoute::ObsPlugin);
    assert_eq!(e.playback.track_id, Some(101));
    let token = e.current.as_ref().unwrap().voice_token;
    let generation = e.current.as_ref().unwrap().generation;
    let cancel = Arc::clone(&e.current.as_ref().unwrap().cancel);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 5_000);
    let _ = audio_kinds(&w);

    // Device change while staying on the plugin route: SetDevice only (remembered
    // cable endpoint + friendly-name resolution); the active plugin voice is not
    // taken/cancelled/restarted.
    let mut changed = e.settings.clone();
    changed.output_device = Some("new".into());
    changed.output_device_name = "New".into();
    e.handle_command(Command::UpdateSettings(Box::new(changed)));
    let cmds = w.audio_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        AudioCommand::SetDevice(id) => assert_eq!(id.as_deref(), Some("new")),
        other => panic!("expected only SetDevice, got {other:?}"),
    }
    assert_eq!(e.settings.output_device.as_deref(), Some("new"));
    assert_eq!(e.settings.output_device_name, "New");
    assert!(e.dirty.settings);
    let cur = e.current.as_ref().expect("voice kept");
    assert_eq!(cur.track_id, 101);
    assert_eq!(cur.voice_token, token, "no new voice started");
    assert_eq!(cur.generation, generation, "same source kept");
    assert!(!cancel.load(Ordering::Acquire), "source not cancelled");
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 5_000);

    // The untouched voice keeps advancing from the same frames.
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 6);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 6_000);

    // Switching to Cable while changing the device still restarts the voice at
    // the captured position on the new route/endpoint.
    let mut switch = e.settings.clone();
    switch.audio_route = AudioRoute::Cable;
    switch.output_device = Some("cable".into());
    switch.output_device_name = "Cable".into();
    e.handle_command(Command::UpdateSettings(Box::new(switch)));
    assert_eq!(audio_kinds(&w), vec!["device", "route", "resume", "play"]);
    assert!(
        cancel.load(Ordering::Acquire),
        "route switch replaces voice"
    );
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.track_id, Some(101));
    assert_eq!(e.playback.position_ms, 6_000);
    assert_eq!(e.current.as_ref().unwrap().base_offset_ms, 6_000);
}

#[test]
fn update_settings_obs_install_path_forwards_candidate_until_accepted() {
    let dir = TestDir::new("install-path");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    // Candidate path via UpdateSettings: trimmed, forwarded, not persisted yet.
    let mut changed = e.settings.clone();
    changed.obs_install_path = Some("  D:/Portable OBS  ".into());
    e.handle_command(Command::UpdateSettings(Box::new(changed)));
    assert_eq!(e.settings.obs_install_path, None);
    assert!(!e.dirty.settings, "unvalidated path never persists");
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        InstallCommand::SetObsPath(path) => {
            assert_eq!(path.as_deref(), Some("D:/Portable OBS"));
        }
        other => panic!("expected SetObsPath, got {other:?}"),
    }
    assert!(logs_contain(&e, "Checking OBS folder"));

    // Echo of the (still old) settings does nothing.
    e.handle_command(Command::UpdateSettings(Box::new(e.settings.clone())));
    assert!(w.install_cmds().is_empty());

    // PathAccepted persists the validated value and saves.
    e.handle_internal(InternalEvent::PluginInstall(InstallEvent::PathAccepted(
        Some("D:/Portable OBS".into()),
    )));
    assert_eq!(
        e.settings.obs_install_path.as_deref(),
        Some("D:/Portable OBS")
    );
    assert!(e.dirty.settings);
    assert!(logs_contain(&e, "Using OBS folder D:/Portable OBS"));
    let notice = e.notice.as_ref().expect("accepted path notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.message, "OBS folder set: D:/Portable OBS");

    // Same accepted path again changes nothing (no re-dirty).
    e.dirty.settings = false;
    e.handle_internal(InternalEvent::PluginInstall(InstallEvent::PathAccepted(
        Some("D:/Portable OBS".into()),
    )));
    assert!(!e.dirty.settings);

    // Clearing the candidate via UpdateSettings forwards None and keeps the old
    // path until the installer accepts the clear.
    let mut cleared = e.settings.clone();
    cleared.obs_install_path = None;
    e.handle_command(Command::UpdateSettings(Box::new(cleared)));
    assert_eq!(
        e.settings.obs_install_path.as_deref(),
        Some("D:/Portable OBS")
    );
    assert!(!e.dirty.settings);
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(&cmds[0], InstallCommand::SetObsPath(None)));
    assert!(logs_contain(&e, "Clearing OBS folder"));

    // PathRejected keeps the previous path, publishes the error view and warns.
    let rejected_view = PluginInstallView {
        state: crate::api::PluginInstallState::Error,
        detail: Some("That folder has no obs64.exe".into()),
        ..PluginInstallView::default()
    };
    e.handle_internal(InternalEvent::PluginInstall(InstallEvent::PathRejected {
        message: "Not a valid OBS folder".into(),
        view: rejected_view.clone(),
    }));
    assert_eq!(
        e.settings.obs_install_path.as_deref(),
        Some("D:/Portable OBS")
    );
    assert_eq!(e.plugin_install, rejected_view);
    let notice = e.notice.as_ref().expect("rejected path warning");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(notice.message, "Not a valid OBS folder");
    assert!(e
        .logs
        .iter()
        .any(|l| l.level == "warn" && l.text == "Not a valid OBS folder"));

    // Accepting the clear persists None and posts an Info notice.
    e.handle_internal(InternalEvent::PluginInstall(InstallEvent::PathAccepted(
        None,
    )));
    assert_eq!(e.settings.obs_install_path, None);
    assert!(e.dirty.settings);
    assert!(logs_contain(
        &e,
        "Cleared the custom OBS folder; using automatic discovery"
    ));
    let notice = e.notice.as_ref().expect("cleared path notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(
        notice.message,
        "OBS folder cleared; using automatic discovery"
    );
}

#[test]
fn plugin_link_events_update_snapshot_context_and_log_once() {
    let dir = TestDir::new("plugin-link");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    let connected = connect_view();
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    assert_eq!(e.snapshot().plugin_link, connected);
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        InstallCommand::Context(ctx) => {
            assert_eq!(ctx.link, connected);
            assert!(!ctx.obs_connected);
            assert!(!ctx.obs_streaming);
            assert!(!ctx.obs_recording);
        }
        other => panic!("expected Context, got {other:?}"),
    }
    assert!(logs_contain(
        &e,
        "OBS plugin connected: version 0.1.0 (protocol 1)"
    ));
    assert!(logs_contain(&e, "OBS 33.0.3"));

    // Repeated identical view: no extra log, no extra context push.
    let logs_before = e.logs.len();
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    assert_eq!(e.logs.len(), logs_before);
    assert!(w.install_cmds().is_empty());

    // Stats-only refresh updates the snapshot silently.
    let mut refreshed = connected.clone();
    refreshed.stats = Some(crate::api::PluginStats {
        buffered_packets: 2,
        underruns: 5,
        ..Default::default()
    });
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(refreshed.clone())));
    assert_eq!(e.snapshot().plugin_link, refreshed);
    assert_eq!(e.logs.len(), logs_before);
    assert!(w.install_cmds().is_empty());

    // Disconnect back to Listening logs the transition once and pushes context.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(
        PluginLinkView::default(),
    )));
    assert!(logs_contain(&e, "OBS plugin disconnected"));
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0],
        InstallCommand::Context(ctx) if ctx.link == PluginLinkView::default()
    ));

    // Incompatible and Error states log at warn/error with their detail.
    let incompatible = PluginLinkView {
        state: PluginLinkState::Incompatible,
        plugin_version: Some("0.1.0".into()),
        protocol: Some(2),
        detail: Some("protocol 2 is not supported".into()),
        ..PluginLinkView::default()
    };
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(
        incompatible.clone(),
    )));
    assert_eq!(e.snapshot().plugin_link, incompatible);
    assert!(e.logs.iter().any(|l| l.level == "warn"
        && l.text.contains("OBS plugin link incompatible")
        && l.text.contains("protocol 2 is not supported")));
    let broken = PluginLinkView {
        state: PluginLinkState::Error,
        detail: Some("pipe creation failed".into()),
        ..PluginLinkView::default()
    };
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(broken)));
    assert!(e.logs.iter().any(|l| l.level == "error"
        && l.text.contains("OBS plugin link error")
        && l.text.contains("pipe creation failed")));

    // Plugin log events are appended with their level.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Log {
        level: "warn".into(),
        text: "plugin says hi".into(),
    }));
    assert!(e
        .logs
        .iter()
        .any(|l| l.level == "warn" && l.text == "plugin says hi"));
}

#[test]
fn plugin_link_loss_on_plugin_route_warns_once_and_reconnect_informs() {
    let dir = TestDir::new("plugin-link-loss");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..cable_settings()
    };
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, settings);
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.state, PlayState::Playing);
    assert!(e.notice.is_none());

    let connected = connect_view();
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    assert!(
        e.notice.is_none(),
        "first connect is not a reconnect notice"
    );

    // Stats-only refresh stays silent.
    let mut refreshed = connected.clone();
    refreshed.stats = Some(crate::api::PluginStats {
        underruns: 2,
        ..Default::default()
    });
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(refreshed)));
    assert!(e.notice.is_none());

    // Connected -> Listening while playing on the plugin route: one Warning.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(
        PluginLinkView::default(),
    )));
    let notice = e.notice.as_ref().expect("link loss warning");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(
        notice.message,
        "OBS plugin link lost — OBS is not receiving audio"
    );
    let seq = notice.seq;
    assert!(e
        .logs
        .iter()
        .any(|l| l.text.contains("OBS plugin disconnected")));

    // Repeated Listening updates do not spam notices.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(
        PluginLinkView::default(),
    )));
    assert_eq!(e.notice.as_ref().unwrap().seq, seq);
    assert_eq!(e.snapshot().recent_notices.len(), 1);

    // Reconnect after the loss while still playing: Info notice.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    let notice = e.notice.as_ref().expect("reconnect notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert!(notice.message.contains("OBS plugin reconnected"));
    let reconnect_seq = notice.seq;

    // Connected -> Error: Warning naming the loss and detail.
    let broken = PluginLinkView {
        state: PluginLinkState::Error,
        detail: Some("pipe broken".into()),
        ..PluginLinkView::default()
    };
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(broken)));
    let notice = e.notice.as_ref().expect("link error warning");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert!(notice.message.contains("OBS plugin link error"));
    assert!(notice.message.contains("OBS is not receiving audio"));
    assert!(notice.message.contains("pipe broken"));
    assert!(notice.seq > reconnect_seq);

    // Reconnect then Connected -> Incompatible: Warning naming the refusal.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    let incompatible = PluginLinkView {
        state: PluginLinkState::Incompatible,
        plugin_version: Some("0.1.0".into()),
        protocol: Some(2),
        detail: Some("protocol 2 is not supported".into()),
        ..PluginLinkView::default()
    };
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(incompatible)));
    let notice = e.notice.as_ref().expect("incompatible warning");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert!(notice.message.contains("OBS plugin link incompatible"));
    assert!(notice.message.contains("OBS is not receiving audio"));
    assert!(notice.message.contains("protocol 2 is not supported"));
}

#[test]
fn plugin_link_loss_has_no_notice_on_cable_route_or_when_idle() {
    // Cable route: playing, but link loss stays log-only for the other route.
    let dir = TestDir::new("plugin-link-loss-cable");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    assert_eq!(e.playback.state, PlayState::Playing);
    let connected = connect_view();
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(
        PluginLinkView::default(),
    )));
    assert!(e.notice.is_none());
    assert!(e
        .logs
        .iter()
        .any(|l| l.text.contains("OBS plugin disconnected")));

    // Plugin route but no active voice: no notice either.
    let dir2 = TestDir::new("plugin-link-loss-idle");
    let lib2 = fixture(dir2.path(), 1);
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..cable_settings()
    };
    let (mut e2, _w2) = Engine::for_test(dir2.path().to_path_buf(), lib2, Vec::new(), settings);
    e2.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected)));
    e2.handle_internal(InternalEvent::Plugin(PluginEvent::Link(
        PluginLinkView::default(),
    )));
    assert!(e2.notice.is_none());
}

#[test]
fn mixer_voice_token_gates_elapsed_time_and_ignores_stale_tokens() {
    let dir = TestDir::new("mixer-token");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let first_token = e.current.as_ref().unwrap().voice_token;
    assert_eq!(e.mixer_voice_token.load(Ordering::Relaxed), first_token);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 5);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 5_000);
    let _ = audio_kinds(&w);

    // Next starts track 102 as a Transition: mixer token stays on outgoing 101
    // (first_token), so elapsed is 0 even though frames_played still has 101's
    // frames (and even if more old-voice frames accumulate).
    e.handle_command(Command::Next);
    let second_token = e.current.as_ref().unwrap().voice_token;
    assert_ne!(second_token, first_token);
    assert_eq!(e.mixer_voice_token.load(Ordering::Relaxed), first_token);
    assert!(e.swap_pending_for(e.current.as_ref().unwrap()));
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 12);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 0);
    assert_eq!(e.current_position_ms(), 0);

    // A stale TrackEnded for the old voice is ignored while pending and after
    // the swap; the loaded track stays 102.
    e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: first_token,
    }));
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.current.as_ref().unwrap().voice_token, second_token);

    // Mixer completes the swap: token now matches, frames count for track 102.
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 1_000);
    assert_eq!(e.current_position_ms(), 1_000);
    e.handle_internal(InternalEvent::Audio(AudioEvent::TrackEnded {
        voice_token: first_token,
    }));
    assert_eq!(e.playback.track_id, Some(102));
    assert_eq!(e.playback.position_ms, 1_000);

    // Mixer clearing its token (0) while a fresh voice has not been counted yet
    // also reports the voice's base offset until the mixer sets its token.
    e.handle_command(Command::Next); // 102 -> wraps to 101
    assert_eq!(e.playback.track_id, Some(101));
    e.mixer_voice_token.store(0, Ordering::Relaxed);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 3);
    assert!(e.swap_pending_for(e.current.as_ref().unwrap()));
    assert_eq!(e.current_position_ms(), 0);
    mark_mixer_on_current(&mut e);
    set_frames(&mut e, audio::SAMPLE_RATE as u64 * 2);
    e.on_tick();
    assert_eq!(e.playback.position_ms, 2_000);
}

#[test]
fn switching_to_plugin_route_with_unhealthy_link_warns_when_active() {
    // Playing on Cable while the plugin link is already Listening (unhealthy):
    // switching the route onto the plugin now surfaces one Warning.
    let dir = TestDir::new("route-unhealthy-listening");
    let lib = fixture(dir.path(), 2);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101, 102],
    )];
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");
    let _ = audio_kinds(&w);
    assert!(e.notice.is_none());
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(audio_kinds(&w), vec!["route", "resume", "play"]);
    let notice = e.notice.as_ref().expect("unhealthy route switch warning");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(
        notice.message,
        "OBS plugin link lost — OBS is not receiving audio"
    );
    let seq = notice.seq;

    // Same-route no-op does not post another notice.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(e.notice.as_ref().unwrap().seq, seq);

    // Reconnect while active clears the loss flag and posts the Info notice.
    let connected = connect_view();
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    let notice = e.notice.as_ref().unwrap();
    assert_eq!(notice.level, NoticeLevel::Info);
    assert!(notice.message.contains("OBS plugin reconnected"));

    // Incompatible link while on Cable: silent; switching to the plugin route
    // while active warns with the incompatibility detail.
    let dir2 = TestDir::new("route-unhealthy-incompatible");
    let lib2 = fixture(dir2.path(), 1);
    let pls2 = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e2, _w2) = Engine::for_test(dir2.path().to_path_buf(), lib2, pls2, cable_settings());
    obs_scene(&mut e2, "S");
    e2.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone())));
    let incompatible = PluginLinkView {
        state: PluginLinkState::Incompatible,
        plugin_version: Some("0.1.0".into()),
        protocol: Some(2),
        detail: Some("protocol 2 is not supported".into()),
        ..PluginLinkView::default()
    };
    e2.handle_internal(InternalEvent::Plugin(PluginEvent::Link(incompatible)));
    assert!(e2.notice.is_none(), "Cable route stays silent");
    e2.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let notice = e2.notice.as_ref().expect("incompatible route warning");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert!(notice.message.contains("OBS plugin link incompatible"));
    assert!(notice.message.contains("OBS is not receiving audio"));
    assert!(notice.message.contains("protocol 2 is not supported"));

    // Idle engine switching to the plugin route with an Error link: no notice.
    let dir3 = TestDir::new("route-unhealthy-idle");
    let lib3 = fixture(dir3.path(), 1);
    let (mut e3, _w3) = Engine::for_test(
        dir3.path().to_path_buf(),
        lib3,
        Vec::new(),
        cable_settings(),
    );
    let broken = PluginLinkView {
        state: PluginLinkState::Error,
        detail: Some("pipe error".into()),
        ..PluginLinkView::default()
    };
    e3.handle_internal(InternalEvent::Plugin(PluginEvent::Link(broken)));
    e3.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert!(e3.notice.is_none());
}

#[test]
fn setup_message_clears_on_route_change_connect_and_disconnect() {
    let dir = TestDir::new("setup-message-clear");
    let lib = fixture(dir.path(), 1);
    let pls = vec![playlist(
        1,
        "P",
        Some("S"),
        PlaybackMode::Ordered,
        OnEnter::Fresh,
        &[101],
    )];
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    obs_scene(&mut e, "S");

    // Route change via SetAudioRoute clears the stale setup message.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: false,
        message: "source ready".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("source ready"));
    assert!(!e.obs.setup_ok);
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(e.obs.setup_message, None);
    assert!(e.obs.setup_ok, "clearing resets setup_ok to true");

    // Route change via UpdateSettings clears it too.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: false,
        message: "source ready again".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("source ready again"));
    assert!(!e.obs.setup_ok);
    let mut s = e.settings.clone();
    s.audio_route = AudioRoute::Cable;
    e.handle_command(Command::UpdateSettings(Box::new(s)));
    assert_eq!(e.obs.setup_message, None);
    assert!(e.obs.setup_ok);

    // Disconnect clears it.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: false,
        message: "source failed".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("source failed"));
    assert!(!e.obs.setup_ok);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    assert_eq!(e.obs.setup_message, None);
    assert!(e.obs.setup_ok);

    // A fresh OBS session (Connected) also starts without a stale message.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: false,
        message: "old session".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("old session"));
    assert!(!e.obs.setup_ok);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert_eq!(e.obs.setup_message, None);
    assert!(e.obs.setup_ok);

    // Source-removal results share `setup_message` and clear on the same events.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: true,
        message: "source removed".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("source removed"));
    assert!(e.obs.setup_ok);
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(e.obs.setup_message, None);
    assert!(e.obs.setup_ok);
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: false,
        changed: false,
        message: "removal failed".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("removal failed"));
    assert!(!e.obs.setup_ok);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert_eq!(e.obs.setup_message, None);
    assert!(e.obs.setup_ok);
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: false,
        message: "removed again".into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some("removed again"));
    assert!(e.obs.setup_ok);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    assert_eq!(e.obs.setup_message, None);
    assert!(e.obs.setup_ok);
}

#[test]
fn remove_obs_source_command_forwards_explicit_route_and_logs() {
    let dir = TestDir::new("remove-source-cmd");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    assert_eq!(e.settings.audio_route, AudioRoute::Cable);

    // The route comes from the command, not from `settings.audio_route`.
    e.handle_command(Command::RemoveObsSource {
        route: AudioRoute::ObsPlugin,
    });
    let cmds = w.obs_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        ObsCommand::RemoveSource { route } => assert_eq!(*route, AudioRoute::ObsPlugin),
        other => panic!("expected RemoveSource, got {other:?}"),
    }
    assert!(logs_contain(
        &e,
        "Removing OBS audio source (OBS plugin (direct))"
    ));

    // Even after the saved route switches to the plugin, an explicit Cable
    // removal request still forwards Cable.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let _ = w.audio_cmds();
    let _ = w.obs_cmds(); // WatchSource for the new route
    e.handle_command(Command::RemoveObsSource {
        route: AudioRoute::Cable,
    });
    let cmds = w.obs_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        ObsCommand::RemoveSource { route } => assert_eq!(*route, AudioRoute::Cable),
        other => panic!("expected RemoveSource, got {other:?}"),
    }
    assert!(logs_contain(&e, "Removing OBS audio source (VB-Cable)"));
}

#[test]
fn remove_obs_source_command_invalidates_inflight_auto_sync_result() {
    let dir = TestDir::new("remove-source-invalidate-sync");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], Some("Scene 1"));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "scene list triggers one auto-sync");
    let stale_generation = syncs[0].generation;

    // The manual removal supersedes any in-flight auto-sync immediately, before
    // the worker's removal result arrives.
    e.handle_command(Command::RemoveObsSource {
        route: AudioRoute::Cable,
    });
    let cmds = w.obs_cmds();
    assert!(cmds.iter().any(|cmd| matches!(
        cmd,
        ObsCommand::RemoveSource { route } if *route == AudioRoute::Cable
    )));
    assert!(
        sync_cmds(&cmds).is_empty(),
        "the removal command must not trigger a replacement sync"
    );

    let before_presence = e.obs.source_presence.clone();
    let visible = e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: stale_generation,
        route: AudioRoute::Cable,
        ok: true,
        changed: true,
        added_scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        removed_scenes: Vec::new(),
        cleanup_failed: false,
        message: "stale auto-sync after manual removal".into(),
    }));
    assert!(!visible, "a stale auto-sync result is ignored");
    assert_eq!(
        e.obs.source_presence, before_presence,
        "the stale result must not optimistically mark the source present"
    );
}

#[test]
fn source_removed_event_sets_setup_message_logs_and_notice() {
    let dir = TestDir::new("remove-source-event");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    let success = "Removed \u{201c}Scene Music\u{201d} from 2 scenes (3 scene items). Items inside OBS groups are left in place.";
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: true,
        message: success.into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some(success));
    assert!(e.obs.setup_ok);
    assert!(e
        .logs
        .iter()
        .any(|l| l.level == "info" && l.text == format!("OBS source removal: {success}")));
    let notice = e.notice.as_ref().expect("success notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, success);

    // An ok no-op (nothing changed) is informational, never a green success.
    let noop =
        "No source named \u{201c}Scene Music\u{201d} was found in OBS \u{2014} nothing to remove.";
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: false,
        message: noop.into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some(noop));
    assert!(e.obs.setup_ok);
    assert!(e
        .logs
        .iter()
        .any(|l| l.level == "info" && l.text == format!("OBS source removal: {noop}")));
    let notice = e.notice.as_ref().expect("info notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.message, noop);

    let failure = "Source \u{201c}Scene Music\u{201d} is not the VB-Cable audio input capture \u{2014} nothing was removed.";
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: false,
        changed: false,
        message: failure.into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some(failure));
    assert!(!e.obs.setup_ok, "failed removal marks setup_ok false");
    assert!(e
        .logs
        .iter()
        .any(|l| l.level == "warn" && l.text == format!("OBS source removal: {failure}")));
    let notice = e.notice.as_ref().expect("warning notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(notice.message, failure);

    // A partial failure that did remove some items still warns.
    let partial = "Could not fully remove \u{201c}Scene Music\u{201d}: removed from 1 scene (1 scene item); could not remove item in \u{201c}Scene 2\u{201d}: scene item is locked (code 608).";
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: false,
        changed: true,
        message: partial.into(),
    }));
    assert_eq!(e.obs.setup_message.as_deref(), Some(partial));
    assert!(!e.obs.setup_ok);
    let notice = e.notice.as_ref().expect("partial warning notice");
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(notice.message, partial);
}

#[test]
fn installer_events_update_view_notice_and_log() {
    let dir = TestDir::new("plugin-install-events");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    let view = PluginInstallView {
        obs: Vec::new(),
        selected_obs_path: Some("C:/Program Files/obs-studio".into()),
        bundled_plugin_version: "0.1.0".into(),
        state: crate::api::PluginInstallState::Current,
        detail: Some("OBS plugin 0.1.0 is installed".into()),
        targets: Vec::new(),
        pending: None,
    };
    assert!(
        e.handle_internal(InternalEvent::PluginInstall(InstallEvent::View(
            view.clone(),
        )))
    );
    assert_eq!(e.snapshot().plugin_install, view);
    assert!(e.notice.is_none());
    assert!(e.logs.is_empty());

    // A periodic/duplicate install view doesn't request a repaint.
    assert!(
        !e.handle_internal(InternalEvent::PluginInstall(InstallEvent::View(
            view.clone(),
        )))
    );
    let changed_view = PluginInstallView {
        state: crate::api::PluginInstallState::Missing,
        detail: Some("plugin files are missing".into()),
        ..view.clone()
    };
    assert!(
        e.handle_internal(InternalEvent::PluginInstall(InstallEvent::View(
            changed_view.clone(),
        )))
    );
    assert_eq!(e.snapshot().plugin_install, changed_view);

    assert!(
        e.handle_internal(InternalEvent::PluginInstall(InstallEvent::Notice {
            level: NoticeLevel::Success,
            message: "Installed OBS plugin 0.1.0".into(),
        }))
    );
    let notice = e.notice.as_ref().expect("installer notice");
    assert_eq!(notice.level, NoticeLevel::Success);
    assert_eq!(notice.message, "Installed OBS plugin 0.1.0");
    assert_eq!(e.snapshot().notice.as_ref(), Some(notice));

    assert!(
        e.handle_internal(InternalEvent::PluginInstall(InstallEvent::Log {
            level: "warn".into(),
            text: "installer warning".into(),
        }))
    );
    assert!(e
        .logs
        .iter()
        .any(|l| l.level == "warn" && l.text == "installer warning"));
}

#[test]
fn plugin_commands_forward_to_installer_and_shutdown() {
    let dir = TestDir::new("plugin-cmds");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    e.handle_command(Command::SetObsInstallPath(Some("  C:/OBS  ".into())));
    e.handle_command(Command::SetObsInstallPath(Some("   ".into())));
    e.handle_command(Command::SetObsInstallPath(None));
    e.handle_command(Command::InstallOrUpdatePlugin);
    e.handle_command(Command::UninstallPlugin);
    e.handle_command(Command::RestartObsForPlugin);

    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 6);
    match &cmds[0] {
        InstallCommand::SetObsPath(path) => assert_eq!(path.as_deref(), Some("C:/OBS")),
        other => panic!("expected SetObsPath, got {other:?}"),
    }
    assert!(matches!(&cmds[1], InstallCommand::SetObsPath(None)));
    assert!(matches!(&cmds[2], InstallCommand::SetObsPath(None)));
    assert!(matches!(&cmds[3], InstallCommand::InstallOrUpdate));
    assert!(matches!(&cmds[4], InstallCommand::Uninstall));
    assert!(matches!(&cmds[5], InstallCommand::RestartObs));
    assert!(logs_contain(&e, "Checking OBS folder"));
    assert!(logs_contain(&e, "Clearing OBS folder"));
    assert!(logs_contain(&e, "Installing or updating the OBS plugin"));
    assert!(logs_contain(&e, "Uninstalling the OBS plugin"));
    assert!(logs_contain(&e, "Restarting OBS for the plugin update"));

    // SetObsInstallPath never persists the raw candidate itself.
    assert_eq!(e.settings.obs_install_path, None);
    assert!(!e.dirty.settings);

    // Shutdown tells the installer worker to stop. Tests have no real worker
    // (`install` is None), so the engine sends `InstallCommand::Shutdown` to the
    // injected channel; production calls `InstallHandle::shutdown(timeout)`.
    e.shutdown();
    let cmds = w.install_cmds();
    assert!(cmds.iter().any(|c| matches!(c, InstallCommand::Shutdown)));
}

#[test]
fn obs_connection_and_activity_push_install_context() {
    let dir = TestDir::new("install-context");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    let connected_view = connect_view();
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(
        connected_view.clone(),
    )));
    let _ = w.install_cmds(); // link context

    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert_eq!(e.obs.plugin_kind_available, None);
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 2);
    match &cmds[0] {
        InstallCommand::Context(ctx) => {
            assert_eq!(ctx.link, connected_view);
            assert!(ctx.obs_connected);
            assert!(!ctx.obs_streaming);
            assert!(!ctx.obs_recording);
        }
        other => panic!("expected Context, got {other:?}"),
    }
    assert!(matches!(&cmds[1], InstallCommand::Scan));

    e.handle_internal(InternalEvent::Obs(ObsEvent::Activity {
        streaming: true,
        recording: false,
    }));
    assert!(e.obs.streaming);
    assert!(!e.obs.recording);
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        InstallCommand::Context(ctx) => {
            assert!(ctx.obs_connected);
            assert!(ctx.obs_streaming);
            assert!(!ctx.obs_recording);
            assert_eq!(ctx.link, connected_view);
        }
        other => panic!("expected Context, got {other:?}"),
    }

    e.handle_internal(InternalEvent::Obs(ObsEvent::Activity {
        streaming: true,
        recording: true,
    }));
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0],
        InstallCommand::Context(ctx)
            if ctx.obs_connected && ctx.obs_streaming && ctx.obs_recording
    ));

    assert!(
        e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: true,
        }))
    );
    assert_eq!(e.obs.plugin_kind_available, Some(true));

    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    assert!(!e.obs.connected);
    assert!(!e.obs.streaming);
    assert!(!e.obs.recording);
    assert_eq!(e.obs.plugin_kind_available, None);
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 2);
    assert!(matches!(
        &cmds[0],
        InstallCommand::Context(ctx)
            if !ctx.obs_connected && !ctx.obs_streaming && !ctx.obs_recording
                && ctx.link == connected_view
    ));
    assert!(matches!(&cmds[1], InstallCommand::Scan));
}

#[test]
fn repeated_identical_disconnect_retries_do_not_rescan_or_push_context() {
    let dir = TestDir::new("disconnect-scan-once");
    let lib = fixture(dir.path(), 1);
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    let _ = w.install_cmds();
    let _ = w.obs_cmds();

    // A real disconnect transition pushes context and runs one read-only Scan.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 2);
    assert!(matches!(&cmds[0], InstallCommand::Context(ctx) if !ctx.obs_connected));
    assert!(matches!(&cmds[1], InstallCommand::Scan));

    // Repeated identical backoff retries emit neither Context nor Scan.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    assert!(w.install_cmds().is_empty());
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    assert!(w.install_cmds().is_empty());

    // A changed reason is a real transition and refreshes status once.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "timeout".into(),
    }));
    let cmds = w.install_cmds();
    assert_eq!(cmds.len(), 2);
    assert!(matches!(&cmds[0], InstallCommand::Context(ctx) if !ctx.obs_connected));
    assert!(matches!(&cmds[1], InstallCommand::Scan));
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "timeout".into(),
    }));
    assert!(w.install_cmds().is_empty());
}

#[test]
fn setup_obs_source_uses_current_audio_route() {
    let dir = TestDir::new("setup-route-plugin");
    let lib = fixture(dir.path(), 1);
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), settings);
    e.handle_command(Command::SetupObsSource);
    let cmds = w.obs_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0],
        ObsCommand::SetupSource {
            route: AudioRoute::ObsPlugin,
        }
    ));
    assert!(logs_contain(&e, "OBS plugin (direct)"));

    let dir2 = TestDir::new("setup-route-cable");
    let lib2 = fixture(dir2.path(), 1);
    let (mut e2, w2) = Engine::for_test(
        dir2.path().to_path_buf(),
        lib2,
        Vec::new(),
        cable_settings(),
    );
    e2.handle_command(Command::SetupObsSource);
    let cmds = w2.obs_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0],
        ObsCommand::SetupSource {
            route: AudioRoute::Cable,
        }
    ));
    assert!(logs_contain(&e2, "VB-Cable"));
}

// ------------------------------------------------------------------ automatic OBS source management

fn auto_playlists() -> Vec<Playlist> {
    vec![
        playlist(
            1,
            "Scene 1",
            Some("Scene 1"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101, 102],
        ),
        playlist(
            2,
            "Scene 2",
            Some("Scene 2"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[],
        ),
        playlist(
            3,
            "Scene 3",
            Some("Scene 3"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[103],
        ),
        playlist(
            4,
            "Scene 4",
            Some("Scene 4"),
            PlaybackMode::Ordered,
            OnEnter::Fresh,
            &[101],
        ),
    ]
}

fn auto_scene_names(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

/// Extracted fields of every `SyncAutoSources` command in `cmds`.
#[derive(Clone, Debug)]
struct SyncCall {
    generation: u64,
    route: AudioRoute,
    targets: Vec<String>,
    cleanup_scenes: Vec<String>,
    cleanup_sources: Vec<crate::obs::CleanupSource>,
    excluded_scenes: Vec<String>,
}

fn sync_cmds(cmds: &[ObsCommand]) -> Vec<SyncCall> {
    cmds.iter()
        .filter_map(|cmd| match cmd {
            ObsCommand::SyncAutoSources {
                generation,
                route,
                target_scenes,
                cleanup_scenes,
                cleanup_sources,
                excluded_scenes,
            } => Some(SyncCall {
                generation: *generation,
                route: *route,
                targets: target_scenes.clone(),
                cleanup_scenes: cleanup_scenes.clone(),
                cleanup_sources: cleanup_sources.clone(),
                excluded_scenes: excluded_scenes.clone(),
            }),
            _ => None,
        })
        .collect()
}

fn cleanup_names(sources: &[crate::obs::CleanupSource]) -> Vec<(AudioRoute, String)> {
    sources
        .iter()
        .map(|source| (source.route, source.name.clone()))
        .collect()
}

fn auto_obs(engine: &mut Engine, scenes: &[&str], current: Option<&str>) {
    engine.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    engine.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: auto_scene_names(scenes),
        current: current.map(str::to_owned),
    }));
}

fn obs_synced_ok(engine: &mut Engine, route: AudioRoute, added: &[&str], removed: &[&str]) {
    let generation = engine.auto_sync.sync_generation;
    engine.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation,
        route,
        ok: true,
        changed: !added.is_empty() || !removed.is_empty(),
        added_scenes: auto_scene_names(added),
        removed_scenes: auto_scene_names(removed),
        cleanup_failed: false,
        message: "auto-sync result".into(),
    }));
}

fn obs_synced_fail(engine: &mut Engine, route: AudioRoute, message: &str) {
    let generation = engine.auto_sync.sync_generation;
    engine.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation,
        route,
        ok: false,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: false,
        message: message.into(),
    }));
}

fn obs_observed(
    engine: &mut Engine,
    route: AudioRoute,
    source_found: bool,
    present: &[&str],
    disabled: &[&str],
) {
    engine.handle_internal(InternalEvent::Obs(ObsEvent::SourceObserved {
        route,
        source_found,
        present_scenes: auto_scene_names(present),
        disabled_scenes: auto_scene_names(disabled),
    }));
}

#[test]
fn auto_sync_sends_only_eligible_non_excluded_targets_and_cleanup_scenes() {
    let dir = TestDir::new("auto-sync-basic");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        source_excluded_scenes: vec!["Scene 3".into()],
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);

    // Connected while no scenes are known: no sync yet (nothing to manage).
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: auto_scene_names(&["Scene 1", "Scene 2", "Scene 3", "Scene 4"]),
        current: None,
    }));
    let cmds = w.obs_cmds();
    let syncs = sync_cmds(&cmds);
    assert_eq!(syncs.len(), 1);
    let call = &syncs[0];
    assert_eq!(call.route, AudioRoute::Cable);
    assert!(
        call.cleanup_sources.is_empty(),
        "no pending cleanup on first sync"
    );
    assert_eq!(
        call.targets,
        auto_scene_names(&["Scene 1", "Scene 4"]),
        "Scene 2 has an empty playlist and Scene 3 is excluded; OBS order is kept"
    );
    assert_eq!(
        call.cleanup_scenes,
        auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"]),
        "cleanup covers all managed scenes and never the excluded Scene 3"
    );
    assert_eq!(
        call.excluded_scenes,
        auto_scene_names(&["Scene 3"]),
        "the excluded scene is sent for excluded-scene cleanup"
    );
}

#[test]
fn auto_sync_is_deduplicated_and_resets_across_reconnects() {
    let dir = TestDir::new("auto-sync-dedupe");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert_eq!(sync_cmds(&w.obs_cmds()).len(), 1);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Any reconciliation trigger with the same signature sends nothing.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"]),
        current: None,
    }));
    e.handle_command(Command::SetPlaylistMode {
        id: 1,
        mode: PlaybackMode::Shuffle,
    });
    assert!(
        w.obs_cmds().is_empty(),
        "identical signature must not resend"
    );

    // Disconnect + reconnect resets the signature: a fresh sync is sent once.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "no scenes yet after reconnect"
    );
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"]),
        current: None,
    }));
    assert_eq!(sync_cmds(&w.obs_cmds()).len(), 1);
}

#[test]
fn auto_sync_route_change_cleans_the_previous_route_once() {
    let dir = TestDir::new("auto-sync-route");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert_eq!(sync_cmds(&w.obs_cmds()).len(), 1);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    // Plugin kind known so the plugin-route sync is allowed immediately on route switch.
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));

    // Route change: the worker is told to watch the new route and the sync carries
    // previous_route = Some(old) so the old source's items are cleaned up.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let cmds = w.obs_cmds();
    assert!(
        cmds.iter().any(|cmd| matches!(
            cmd,
            ObsCommand::WatchSource {
                route: AudioRoute::ObsPlugin
            }
        )),
        "worker watches the new route: {cmds:?}"
    );
    let syncs = sync_cmds(&cmds);
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].route, AudioRoute::ObsPlugin);
    assert_eq!(
        cleanup_names(&syncs[0].cleanup_sources),
        vec![(AudioRoute::Cable, "Scene Music".to_string())]
    );
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
    assert_eq!(
        syncs[0].cleanup_scenes,
        auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"])
    );

    // Successful swap: cleanup is done once; the next trigger sends nothing.
    obs_synced_ok(
        &mut e,
        AudioRoute::ObsPlugin,
        &["Scene 1", "Scene 4"],
        &["Scene 1", "Scene 2", "Scene 4"],
    );
    assert!(e.auto_sync.cleanup_pending.is_empty());
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // Switching back records the plugin route as the cleanup target.
    e.handle_command(Command::SetAudioRoute(AudioRoute::Cable));
    let cmds = w.obs_cmds();
    let syncs = sync_cmds(&cmds);
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].route, AudioRoute::Cable);
    assert_eq!(
        cleanup_names(&syncs[0].cleanup_sources),
        vec![(AudioRoute::ObsPlugin, "Scene Music (Direct)".to_string())]
    );
}

#[test]
fn auto_sync_route_change_back_before_cleanup_cancels_the_cleanup() {
    let dir = TestDir::new("auto-sync-route-back");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    // A → B (cleanup A pending, not synced yet), then back B → A: A is active
    // again so it is removed from the pending cleanup list and only B stays.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let _ = w.obs_cmds();
    assert_eq!(
        cleanup_names(&e.auto_sync.cleanup_pending),
        vec![(AudioRoute::Cable, "Scene Music".to_string())]
    );
    e.handle_command(Command::SetAudioRoute(AudioRoute::Cable));
    let cmds = w.obs_cmds();
    let syncs = sync_cmds(&cmds);
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].route, AudioRoute::Cable);
    assert_eq!(
        cleanup_names(&syncs[0].cleanup_sources),
        vec![(AudioRoute::ObsPlugin, "Scene Music (Direct)".to_string())],
        "returning to the original route cancels cleaning it and cleans B instead"
    );
}

#[test]
fn auto_sync_excludes_all_scenes_with_empty_targets_and_cleanup() {
    let dir = TestDir::new("auto-sync-all-excluded");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        source_excluded_scenes: auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"]),
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert!(
        syncs[0].targets.is_empty(),
        "no targets when every scene is excluded"
    );
    assert!(
        syncs[0].cleanup_scenes.is_empty(),
        "no cleanup when every scene is excluded"
    );
    assert_eq!(
        syncs[0].excluded_scenes,
        auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"])
    );
}

#[test]
fn auto_manage_off_sends_no_sync_without_exclusions() {
    let dir = TestDir::new("auto-off-basic");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        auto_manage_obs_source: false,
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "auto management off without exclusions never sends a sync"
    );

    // Echoing the same settings sends nothing.
    let _ = w.obs_cmds();
    e.handle_command(Command::UpdateSettings(Box::new(e.settings.clone())));
    assert!(w.obs_cmds().is_empty());

    // Playlist changes while auto management is off never trigger a sync.
    e.handle_command(Command::AddToPlaylist {
        playlist_id: 2,
        track_ids: vec![101],
    });
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // Unrelated settings edits never trigger a sync either.
    let mut next = e.settings.clone();
    next.scene_transition_ms = 250;
    e.handle_command(Command::UpdateSettings(Box::new(next)));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());
}

#[test]
fn auto_manage_toggle_and_exclusions_trigger_syncs_when_changed() {
    let dir = TestDir::new("auto-toggle-exclusions");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Turning auto management off sends nothing.
    let mut off = e.settings.clone();
    off.auto_manage_obs_source = false;
    e.handle_command(Command::UpdateSettings(Box::new(off)));
    assert!(w.obs_cmds().is_empty());
    assert!(e.dirty.settings);

    // Turning it back on sends a fresh sync.
    let mut on = e.settings.clone();
    on.auto_manage_obs_source = true;
    e.handle_command(Command::UpdateSettings(Box::new(on)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
    obs_synced_ok(&mut e, AudioRoute::Cable, &[], &[]);

    // Excluding a scene changes targets, cleanup scenes and the excluded list.
    let mut excluded = e.settings.clone();
    excluded.source_excluded_scenes = vec!["Scene 1".into()];
    e.handle_command(Command::UpdateSettings(Box::new(excluded)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 4"]));
    assert_eq!(
        syncs[0].cleanup_scenes,
        auto_scene_names(&["Scene 2", "Scene 4"])
    );
    assert_eq!(syncs[0].excluded_scenes, auto_scene_names(&["Scene 1"]));
}

#[test]
fn playlist_changes_trigger_auto_sync_when_a_scene_gains_or_loses_songs() {
    let dir = TestDir::new("auto-playlist-trigger");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Adding a track to the empty Scene 2 playlist makes it a target.
    e.handle_command(Command::AddToPlaylist {
        playlist_id: 2,
        track_ids: vec![101],
    });
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(
        syncs[0].targets,
        auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"])
    );
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 2"], &[]);

    // Removing its last track removes Scene 2 from the targets again; the active
    // source stays placed in every non-excluded scene (no cleanup/excluded targets).
    e.handle_command(Command::RemoveFromPlaylist {
        playlist_id: 2,
        index: 0,
    });
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
    assert!(syncs[0].cleanup_sources.is_empty());
    assert!(syncs[0].excluded_scenes.is_empty());
}

#[test]
fn adding_first_track_to_an_empty_scene_playlist_targets_the_scene() {
    let dir = TestDir::new("auto-first-track");
    let lib = fixture(dir.path(), 3);
    let mut pls = auto_playlists();
    pls[1].items.clear(); // Scene 2 starts empty.
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    let first = sync_cmds(&w.obs_cmds());
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0].targets,
        auto_scene_names(&["Scene 1", "Scene 4"]),
        "the empty Scene 2 playlist is not a target yet"
    );
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    e.handle_command(Command::AddToPlaylist {
        playlist_id: 2,
        track_ids: vec![101],
    });
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "adding the first track triggers a sync");
    assert_eq!(
        syncs[0].targets,
        auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"]),
        "the scene with its first playlist track becomes a target"
    );
}

#[test]
fn auto_sync_starts_playing_only_for_a_newly_added_active_scene_when_stopped() {
    let dir = TestDir::new("auto-start");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], Some("Scene 1"));
    assert_eq!(e.playback.state, PlayState::Playing);
    e.handle_command(Command::Stop);
    assert_eq!(e.playback.state, PlayState::Stopped);
    let _ = audio_kinds(&w);
    let _ = w.obs_cmds();

    // Source added in a different scene: stays stopped.
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 4"], &[]);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(audio_kinds(&w).is_empty());

    // A manual Stop is never overridden by automatic source management, even when
    // the source is added to the active scene.
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1"], &[]);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(
        audio_kinds(&w).is_empty(),
        "manual Stop must not be overridden by an auto-added source"
    );

    // A real scene change clears `manual_stopped`; entering an empty-playlist scene
    // stays silent, then adding songs plus an added-source result starts it.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 2".into(),
    }));
    assert_eq!(e.playback.state, PlayState::Stopped);
    e.handle_command(Command::AddToPlaylist {
        playlist_id: 2,
        track_ids: vec![103],
    });
    let _ = w.obs_cmds();
    let _ = audio_kinds(&w);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 2"], &[]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.scene.as_deref(), Some("Scene 2"));
    assert_eq!(e.playback.playlist_id, Some(2));
    assert!(logs_contain(&e, "starting playback"));
    let _ = audio_kinds(&w);

    // Paused stays paused: a repeated added-scene result never wakes it.
    e.handle_command(Command::TogglePause);
    assert_eq!(e.playback.state, PlayState::Paused);
    let _ = audio_kinds(&w);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 2"], &[]);
    assert_eq!(e.playback.state, PlayState::Paused);
    assert!(audio_kinds(&w).is_empty(), "no Play while paused");
}

#[test]
fn auto_start_skips_paused_playlists_excluded_scenes_and_non_added_results() {
    // Paused playlist: stays silent even when the source is added to the active scene.
    let dir = TestDir::new("auto-start-paused-playlist");
    let lib = fixture(dir.path(), 3);
    let mut pls = auto_playlists();
    pls[0].paused = true;
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, pls, cable_settings());
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    e.obs.current_scene = Some("Scene 1".into());
    let _ = w.obs_cmds();
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1"], &[]);
    assert_eq!(e.playback.state, PlayState::Stopped);

    // Excluded scene: never auto-started even if reported in added_scenes.
    let dir = TestDir::new("auto-start-excluded");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        source_excluded_scenes: vec!["Scene 1".into()],
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], Some("Scene 1"));
    e.handle_command(Command::Stop);
    assert_eq!(e.playback.state, PlayState::Stopped);
    let _ = audio_kinds(&w);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1"], &[]);
    assert_eq!(e.playback.state, PlayState::Stopped);
    assert!(audio_kinds(&w).is_empty());
}

#[test]
fn auto_sync_failure_is_logged_quietly_and_retries_when_plugin_becomes_ready() {
    let dir = TestDir::new("auto-plugin-retry");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..Settings::default()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "plugin-route sync waits for the first plugin-kind observation"
    );
    assert!(
        e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: true,
        }))
    );
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].route, AudioRoute::ObsPlugin);

    obs_synced_fail(&mut e, AudioRoute::ObsPlugin, "plugin missing");
    assert!(logs_contain(&e, "OBS source auto-sync: plugin missing"));
    assert_eq!(
        e.logs.last().map(|line| line.level.as_str()),
        Some("warn"),
        "failed auto-sync is logged as a warning"
    );
    assert!(
        e.obs.setup_message.is_none(),
        "auto-sync never writes the manual setup message"
    );

    // The failure is visible: runtime error field plus one deduped Warning notice.
    assert_eq!(e.obs.auto_source_error.as_deref(), Some("plugin missing"));
    assert_eq!(e.recent_notices.len(), 1);
    let notice = e.recent_notices.back().unwrap();
    assert_eq!(notice.level, NoticeLevel::Warning);
    assert_eq!(
        notice.message,
        "OBS source auto-sync failed: plugin missing"
    );

    // Repeating the same failure does not post a duplicate toast.
    e.handle_command(Command::UpdateSettings(Box::new(e.settings.clone())));
    assert_eq!(e.recent_notices.len(), 1);

    // An unchanged trigger does not resend the failed sync.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // Plugin link becoming ready changes the signature: the sync retries.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connect_view())));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "plugin readiness retries the failed sync");
    assert_eq!(syncs[0].route, AudioRoute::ObsPlugin);
    // A different failure message surfaces a new warning.
    obs_synced_fail(&mut e, AudioRoute::ObsPlugin, "plugin version mismatch");
    assert_eq!(e.recent_notices.len(), 2);
    assert_eq!(
        e.obs.auto_source_error.as_deref(),
        Some("plugin version mismatch")
    );

    obs_synced_ok(&mut e, AudioRoute::ObsPlugin, &["Scene 1", "Scene 4"], &[]);
    assert!(logs_contain(&e, "OBS source auto-sync: auto-sync result"));
    assert!(e.obs.setup_message.is_none());
    assert_eq!(
        e.obs.auto_source_error, None,
        "success clears the error field"
    );
    assert_eq!(
        e.recent_notices.len(),
        2,
        "successful syncs are log-only (no new toast)"
    );
}

#[test]
fn manual_setup_forwards_route_and_successful_result_resyncs() {
    let dir = TestDir::new("auto-manual-setup");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    e.handle_command(Command::SetupObsSource);
    let cmds = w.obs_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        ObsCommand::SetupSource {
            route: AudioRoute::Cable,
        } => {}
        other => panic!("expected SetupSource, got {other:?}"),
    }

    // A failed manual setup reports its error and does not trigger a sync.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: false,
        message: "failed".into(),
    }));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // A successful manual setup clears the error and triggers a fresh sync.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: true,
        message: "ok".into(),
    }));
    let cmds = w.obs_cmds();
    let syncs = sync_cmds(&cmds);
    assert_eq!(syncs.len(), 1, "successful manual setup resumes auto-sync");
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
}

#[test]
fn obs_source_observed_updates_presence_without_writes_on_noop_polls() {
    let dir = TestDir::new("obs-presence-polls");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();
    e.dirty.settings = false;

    // A poll matching the state already accounted for is a snapshot no-op.
    let changed = e.handle_internal(InternalEvent::Obs(ObsEvent::SourceObserved {
        route: AudioRoute::Cable,
        source_found: true,
        present_scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        disabled_scenes: Vec::new(),
    }));
    assert!(!changed, "identical poll is not snapshot-visible");
    assert!(
        !e.dirty.settings,
        "presence is runtime state, never persisted"
    );
    assert!(w.obs_cmds().is_empty(), "no-op poll sends no commands");

    // A disabled item changes presence (snapshot-visible) but not the sync
    // signature (disabled items never trigger a sync).
    let changed = e.handle_internal(InternalEvent::Obs(ObsEvent::SourceObserved {
        route: AudioRoute::Cable,
        source_found: true,
        present_scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        disabled_scenes: auto_scene_names(&["Scene 4"]),
    }));
    assert!(changed);
    assert!(e.obs.source_presence.disabled_in("Scene 4"));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());
    assert!(!e.dirty.settings);

    // Identical poll again: still nothing.
    let logs_before = e.logs.len();
    let changed = e.handle_internal(InternalEvent::Obs(ObsEvent::SourceObserved {
        route: AudioRoute::Cable,
        source_found: true,
        present_scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        disabled_scenes: auto_scene_names(&["Scene 4"]),
    }));
    assert!(!changed);
    assert_eq!(e.logs.len(), logs_before);
    assert!(w.obs_cmds().is_empty());

    // Observations from another route are ignored entirely.
    let changed = e.handle_internal(InternalEvent::Obs(ObsEvent::SourceObserved {
        route: AudioRoute::ObsPlugin,
        source_found: false,
        present_scenes: Vec::new(),
        disabled_scenes: Vec::new(),
    }));
    assert!(!changed);
    assert!(e.obs.source_presence.present_in("Scene 1"));
    assert!(e.obs.source_presence.source_found);
}

#[test]
fn obs_presence_changes_trigger_resync_and_disabled_items_never_do() {
    let dir = TestDir::new("obs-presence-sync");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();
    e.dirty.settings = false;

    // The poll matches the state already accounted for: nothing is sent.
    obs_observed(
        &mut e,
        AudioRoute::Cable,
        true,
        &["Scene 1", "Scene 4"],
        &[],
    );
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // Scenario 1: source removed from an eligible scene in OBS -> re-added via sync.
    obs_observed(&mut e, AudioRoute::Cable, true, &["Scene 1"], &[]);
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "missing target scene triggers a resync");
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Scenario 2: user disabled the scene item in OBS -> status reflects it and no
    // sync is triggered (disabled items are never re-enabled automatically).
    obs_observed(
        &mut e,
        AudioRoute::Cable,
        true,
        &["Scene 1", "Scene 4"],
        &["Scene 4"],
    );
    assert!(e.obs.source_presence.disabled_in("Scene 4"));
    assert!(e.obs.source_presence.present_in("Scene 4"));
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "a disabled scene item must not trigger a sync"
    );
    assert!(
        !e.dirty.settings,
        "presence is runtime state, never persisted"
    );

    // Scenario 3: user added the source to an excluded scene in OBS -> reflected, no sync.
    let _ = w.obs_cmds();
    obs_observed(
        &mut e,
        AudioRoute::Cable,
        true,
        &["Scene 1", "Scene 2", "Scene 4"],
        &["Scene 4"],
    );
    assert!(e.obs.source_presence.present_in("Scene 2"));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());
    assert!(!e.dirty.settings);
}

#[test]
fn obs_presence_updates_when_source_disappears_in_obs() {
    let dir = TestDir::new("obs-presence-gone");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Input deleted in OBS: presence empties and every target becomes missing, so the
    // signature changes and a sync recreates it.
    obs_observed(&mut e, AudioRoute::Cable, false, &[], &[]);
    assert!(!e.obs.source_presence.source_found);
    assert!(e.obs.source_presence.present_scenes.is_empty());
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
}

#[test]
fn manual_removal_suppresses_auto_sync_until_cleared_by_setup_route_or_toggle() {
    let dir = TestDir::new("manual-remove-suppress");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert_eq!(sync_cmds(&w.obs_cmds()).len(), 1);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Manual removal success (even with changed=false) suppresses automatic
    // management and the presence poll must not re-add the source.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: false,
        message: "removed".into(),
    }));
    assert!(e.obs.auto_source_suppressed);
    assert!(e.auto_sync.suppressed);
    let _ = w.obs_cmds();
    obs_observed(&mut e, AudioRoute::Cable, false, &[], &[]);
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "presence poll must not re-add a manually removed source"
    );
    assert!(e.obs.auto_source_suppressed);

    // Toggling auto management off/on clears suppression and syncs again.
    let mut off = e.settings.clone();
    off.auto_manage_obs_source = false;
    e.handle_command(Command::UpdateSettings(Box::new(off)));
    assert!(!e.obs.auto_source_suppressed);
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: true,
        message: "removed again".into(),
    }));
    assert!(e.obs.auto_source_suppressed);
    let mut on = e.settings.clone();
    on.auto_manage_obs_source = true;
    e.handle_command(Command::UpdateSettings(Box::new(on)));
    assert!(!e.obs.auto_source_suppressed);
    assert_eq!(
        sync_cmds(&w.obs_cmds()).len(),
        1,
        "auto-manage toggle clears suppression and syncs"
    );
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // SetupObsSource clears on the click; a successful SetupResult syncs.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: true,
        message: "removed third".into(),
    }));
    assert!(e.obs.auto_source_suppressed);
    let _ = w.obs_cmds();
    e.handle_command(Command::SetupObsSource);
    assert!(!e.obs.auto_source_suppressed);
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::SetupResult {
        ok: true,
        message: "ok".into(),
    }));
    assert_eq!(
        sync_cmds(&w.obs_cmds()).len(),
        1,
        "successful setup clears suppression and syncs"
    );
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Route change clears suppression and syncs the new route.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: true,
        message: "removed fourth".into(),
    }));
    assert!(e.obs.auto_source_suppressed);
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert!(!e.obs.auto_source_suppressed);
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].route, AudioRoute::ObsPlugin);

    // Disconnect clears suppression as well.
    e.handle_internal(InternalEvent::Obs(ObsEvent::SourceRemoved {
        ok: true,
        changed: true,
        message: "removed fifth".into(),
    }));
    assert!(e.obs.auto_source_suppressed);
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    assert!(!e.obs.auto_source_suppressed);
    assert!(!e.auto_sync.suppressed);
}

#[test]
fn auto_manage_off_still_cleans_excluded_scene_without_adding_targets() {
    let dir = TestDir::new("auto-off-excluded");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        auto_manage_obs_source: false,
        ..cable_settings()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "auto management off without exclusions never sends a sync"
    );
    obs_observed(
        &mut e,
        AudioRoute::Cable,
        true,
        &["Scene 1", "Scene 4"],
        &[],
    );
    let _ = w.obs_cmds();

    // Excluding a scene with auto management off sends a cleanup-only sync: no
    // targets/cleanup placement, only the excluded list.
    let mut next = e.settings.clone();
    next.source_excluded_scenes = vec!["Scene 1".into()];
    e.handle_command(Command::UpdateSettings(Box::new(next)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert!(syncs[0].targets.is_empty(), "auto off never adds targets");
    assert!(syncs[0].cleanup_scenes.is_empty());
    assert!(syncs[0].cleanup_sources.is_empty());
    assert_eq!(syncs[0].excluded_scenes, auto_scene_names(&["Scene 1"]));

    // The same settings do not resend.
    e.handle_command(Command::UpdateSettings(Box::new(e.settings.clone())));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // The cleanup result removes the excluded scene from presence.
    obs_synced_ok(&mut e, AudioRoute::Cable, &[], &["Scene 1"]);
    assert!(e.obs.source_presence.source_found);
    assert!(!e.obs.source_presence.present_in("Scene 1"));
    assert!(e.obs.source_presence.present_in("Scene 4"));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // Clearing exclusions sends nothing and resets the signature so excluding the
    // same scene again sends a fresh cleanup-only sync.
    let mut cleared = e.settings.clone();
    cleared.source_excluded_scenes.clear();
    e.handle_command(Command::UpdateSettings(Box::new(cleared)));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());
    let mut again = e.settings.clone();
    again.source_excluded_scenes = vec!["Scene 1".into()];
    e.handle_command(Command::UpdateSettings(Box::new(again)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "re-excluding resends after signature reset");
    assert_eq!(syncs[0].excluded_scenes, auto_scene_names(&["Scene 1"]));
    obs_synced_ok(&mut e, AudioRoute::Cable, &[], &[]);
    let _ = w.obs_cmds();

    // A route change resets the signature and sends a cleanup-only sync for the new
    // route with no placement once the plugin kind is known.
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));
    let mut route = e.settings.clone();
    route.audio_route = AudioRoute::ObsPlugin;
    e.handle_command(Command::UpdateSettings(Box::new(route)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].route, AudioRoute::ObsPlugin);
    assert_eq!(syncs[0].excluded_scenes, auto_scene_names(&["Scene 1"]));
    assert!(syncs[0].targets.is_empty());
    assert!(syncs[0].cleanup_scenes.is_empty());
    assert!(syncs[0].cleanup_sources.is_empty());

    // Reconnect resets the signature: the same exclusion sends again for the new
    // OBS session once the plugin kind is observed.
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"]),
        current: None,
    }));
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "plugin route waits for kind observation after reconnect"
    );
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert!(syncs[0].targets.is_empty());
    assert!(syncs[0].cleanup_scenes.is_empty());
    assert!(syncs[0].cleanup_sources.is_empty());
    assert_eq!(syncs[0].excluded_scenes, auto_scene_names(&["Scene 1"]));
}

#[test]
fn excluded_scenes_are_filtered_to_obs_order_and_cleared_from_presence() {
    let dir = TestDir::new("excluded-filter-presence");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();
    obs_observed(
        &mut e,
        AudioRoute::Cable,
        true,
        &["Scene 1", "Scene 4"],
        &["Scene 1"],
    );
    let _ = w.obs_cmds();

    // Saved exclusions in arbitrary order plus a stale name that is not an OBS scene:
    // only actual scenes are sent, in OBS order, and the stale name causes no error.
    let mut next = e.settings.clone();
    next.source_excluded_scenes = auto_scene_names(&["Scene 4", "Ghost", "Scene 1"]);
    e.handle_command(Command::UpdateSettings(Box::new(next)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(
        syncs[0].excluded_scenes,
        auto_scene_names(&["Scene 1", "Scene 4"]),
        "filtered to current OBS scenes in OBS order"
    );
    assert!(syncs[0].targets.is_empty());
    assert_eq!(syncs[0].cleanup_scenes, auto_scene_names(&["Scene 2"]));

    // Removed-excluded-scenes results clear both present and disabled presence for
    // those scenes while keeping source_found as reported.
    let generation = e.auto_sync.sync_generation;
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation,
        route: AudioRoute::Cable,
        ok: true,
        changed: true,
        added_scenes: Vec::new(),
        removed_scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        cleanup_failed: false,
        message: "removed from excluded scenes".into(),
    }));
    assert!(e.obs.source_presence.source_found);
    assert!(e.obs.source_presence.present_scenes.is_empty());
    assert!(e.obs.source_presence.disabled_scenes.is_empty());
    assert!(logs_contain(
        &e,
        "OBS source auto-sync: removed from excluded scenes"
    ));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());
}

#[test]
fn plugin_kind_observed_updates_state_and_drives_plugin_sync() {
    let dir = TestDir::new("plugin-kind-sync");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..Settings::default()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "plugin-route sync waits for the first plugin-kind observation"
    );

    // Plugin kind observed true changes snapshot state and drives the plugin sync.
    assert!(
        e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: true,
        }))
    );
    assert_eq!(e.obs.plugin_kind_available, Some(true));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].route, AudioRoute::ObsPlugin);
    obs_synced_fail(&mut e, AudioRoute::ObsPlugin, "plugin missing");
    let _ = w.obs_cmds();

    // Repeating the same observation is not snapshot-visible and does not resend.
    assert!(
        !e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: true,
        }))
    );
    assert!(w.obs_cmds().is_empty());

    // A change to false is snapshot-visible and changes the signature again.
    assert!(
        e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: false,
        }))
    );
    assert_eq!(e.obs.plugin_kind_available, Some(false));
    assert_eq!(sync_cmds(&w.obs_cmds()).len(), 1);

    // Disconnect clears the runtime value and ignores stale observations.
    assert!(
        e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
            reason: "gone".into(),
        }))
    );
    assert_eq!(e.obs.plugin_kind_available, None);
    assert!(
        !e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: true,
        }))
    );
    assert_eq!(e.obs.plugin_kind_available, None);
}

#[test]
fn install_view_readiness_change_retries_plugin_sync_without_duplicate_repaints() {
    let dir = TestDir::new("install-view-sync");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..Settings::default()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    // A connected plugin link already proves plugin availability, so the initial
    // plugin-route sync does not wait for the kind probe.
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connect_view())));
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert_eq!(sync_cmds(&w.obs_cmds()).len(), 1);
    obs_synced_fail(&mut e, AudioRoute::ObsPlugin, "plugin missing");
    let _ = w.obs_cmds();

    // Installer view readiness changes: visible and retries the plugin sync.
    let viewed = PluginInstallView {
        state: crate::api::PluginInstallState::Current,
        detail: Some("installed".into()),
        ..PluginInstallView::default()
    };
    assert!(
        e.handle_internal(InternalEvent::PluginInstall(InstallEvent::View(
            viewed.clone()
        )))
    );
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "install readiness change retries sync");
    assert_eq!(syncs[0].route, AudioRoute::ObsPlugin);

    // The same view again (periodic health scan) is not snapshot-visible and does
    // not trigger another sync.
    assert!(!e.handle_internal(InternalEvent::PluginInstall(InstallEvent::View(viewed))));
    assert!(w.obs_cmds().is_empty());
}

#[test]
fn auto_sync_failure_clears_on_success_off_route_change_and_disconnect() {
    let dir = TestDir::new("auto-error-clear");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    let _ = w.obs_cmds();
    // Plugin kind known so later plugin-route failure triggers send real syncs.
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));

    obs_synced_fail(&mut e, AudioRoute::Cable, "scene item locked");
    assert_eq!(
        e.obs.auto_source_error.as_deref(),
        Some("scene item locked")
    );
    assert_eq!(e.recent_notices.len(), 1);

    // Force another attempt (change the signature) with the same message: the
    // field updates but no duplicate toast is posted.
    let mut exclude = e.settings.clone();
    exclude.source_excluded_scenes = vec!["Scene 1".into()];
    e.handle_command(Command::UpdateSettings(Box::new(exclude)));
    assert_eq!(sync_cmds(&w.obs_cmds()).len(), 1);
    obs_synced_fail(&mut e, AudioRoute::Cable, "scene item locked");
    assert_eq!(e.recent_notices.len(), 1, "same failure is deduped");
    assert_eq!(
        e.obs.auto_source_error.as_deref(),
        Some("scene item locked")
    );

    // Success clears the runtime error field.
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    assert_eq!(e.obs.auto_source_error, None);

    // Route change clears the error field.
    obs_synced_fail_after_trigger(&mut e, &w, AudioRoute::Cable, "still locked");
    assert_eq!(e.obs.auto_source_error.as_deref(), Some("still locked"));
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    assert_eq!(e.obs.auto_source_error, None);
    let _ = w.obs_cmds();

    // Auto management off clears the field.
    obs_synced_fail_after_trigger(&mut e, &w, AudioRoute::ObsPlugin, "plugin missing");
    assert_eq!(e.obs.auto_source_error.as_deref(), Some("plugin missing"));
    let mut off = e.settings.clone();
    off.auto_manage_obs_source = false;
    e.handle_command(Command::UpdateSettings(Box::new(off)));
    assert_eq!(e.obs.auto_source_error, None);
    let _ = w.obs_cmds();

    // Disconnect clears the field.
    let mut on = e.settings.clone();
    on.auto_manage_obs_source = true;
    e.handle_command(Command::UpdateSettings(Box::new(on)));
    let _ = w.obs_cmds();
    obs_synced_fail_after_trigger(&mut e, &w, AudioRoute::ObsPlugin, "lost");
    assert_eq!(e.obs.auto_source_error.as_deref(), Some("lost"));
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    assert_eq!(e.obs.auto_source_error, None);
}

/// Forces a fresh sync attempt by changing the exclusion list, then fails the
/// newest generation with `message`.
fn obs_synced_fail_after_trigger(e: &mut Engine, w: &TestWiring, route: AudioRoute, message: &str) {
    let _ = w.obs_cmds();
    let mut next = e.settings.clone();
    let excluded = &mut next.source_excluded_scenes;
    // Toggle a real OBS scene in/out of the exclusion list so the sync signature
    // changes (and a fresh sync is sent).
    let scene = if excluded.iter().any(|name| name == "Scene 1") {
        "Scene 4"
    } else {
        "Scene 1"
    };
    if let Some(pos) = excluded.iter().position(|name| name == scene) {
        excluded.remove(pos);
    } else {
        excluded.push(scene.to_owned());
    }
    e.handle_command(Command::UpdateSettings(Box::new(next)));
    let _ = w.obs_cmds();
    obs_synced_fail(e, route, message);
}

#[test]
fn cleanup_failure_keeps_pending_and_retries_on_next_trigger() {
    let dir = TestDir::new("cleanup-retry");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));

    // Route change queues Cable cleanup; the first sync fails during cleanup.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let cmds = w.obs_cmds();
    let syncs = sync_cmds(&cmds);
    assert_eq!(syncs.len(), 1);
    assert_eq!(
        cleanup_names(&syncs[0].cleanup_sources),
        vec![(AudioRoute::Cable, "Scene Music".to_string())]
    );
    let first_gen = syncs[0].generation;
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: first_gen,
        route: AudioRoute::ObsPlugin,
        ok: false,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: true,
        message: "could not read the OBS input list for cleanup: busy".into(),
    }));
    assert_eq!(
        cleanup_names(&e.auto_sync.cleanup_pending),
        vec![(AudioRoute::Cable, "Scene Music".to_string())],
        "failed cleanup entries stay pending"
    );
    assert!(e.auto_sync.last_signature.is_none(), "retry is armed");
    assert_eq!(e.recent_notices.len(), 1, "failure is visible as a warning");
    assert!(e.obs.auto_source_error.is_some());

    // The next trigger resends the same pending cleanup; success clears it.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert!(syncs[0].generation > first_gen);
    assert_eq!(
        cleanup_names(&syncs[0].cleanup_sources),
        vec![(AudioRoute::Cable, "Scene Music".to_string())],
        "the retry still targets the failed cleanup source"
    );
    assert_eq!(e.auto_sync.cleanup_pending.len(), 1);
    obs_synced_ok(&mut e, AudioRoute::ObsPlugin, &[], &["Scene 1"]);
    assert!(e.auto_sync.cleanup_pending.is_empty());
    assert_eq!(e.obs.auto_source_error, None);
}

#[test]
fn cleanup_failed_sync_arms_automatic_retry_and_dedupes_logs() {
    let dir = TestDir::new("cleanup-auto-retry");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    // Rename queues old exact sources for cleanup; the sync fails during cleanup.
    let mut renamed = e.settings.clone();
    renamed.obs_source_name = "Chill".into();
    e.handle_command(Command::UpdateSettings(Box::new(renamed)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    let first_gen = syncs[0].generation;
    let failure = "could not remove 'Scene Music': locked";
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: first_gen,
        route: AudioRoute::Cable,
        ok: false,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: true,
        message: failure.into(),
    }));
    assert!(e.auto_sync.retry_at.is_some(), "cleanup failure arms retry");
    assert_eq!(e.obs.auto_source_error.as_deref(), Some(failure));
    assert_eq!(e.recent_notices.len(), 1);
    let logs_after_first = e.logs.len();
    assert!(logs_contain(&e, "OBS source auto-sync: could not remove"));

    // Before the deadline nothing is sent.
    e.auto_sync.retry_at = Some(Instant::now() + Duration::from_secs(60));
    e.on_tick();
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // Force the retry due: on_tick clears the signature and resends the pending cleanup.
    e.auto_sync.retry_at = Some(Instant::now() - Duration::from_millis(1));
    e.on_tick();
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert!(syncs[0].generation > first_gen);
    assert_eq!(syncs[0].cleanup_sources.len(), 2);
    let second_gen = syncs[0].generation;

    // Repeating the same failure neither logs nor notifies again, but re-arms the retry.
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: second_gen,
        route: AudioRoute::Cable,
        ok: false,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: true,
        message: failure.into(),
    }));
    assert_eq!(
        e.logs.len(),
        logs_after_first,
        "repeated cleanup failure must not spam the log"
    );
    assert_eq!(
        e.recent_notices.len(),
        1,
        "repeated failure notice is deduped"
    );
    assert!(e.auto_sync.retry_at.is_some());

    // The next retry succeeds: retry state, error and pending cleanup clear.
    e.auto_sync.retry_at = Some(Instant::now() - Duration::from_millis(1));
    e.on_tick();
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    obs_synced_ok(&mut e, AudioRoute::Cable, &[], &[]);
    assert!(e.auto_sync.retry_at.is_none());
    assert_eq!(e.obs.auto_source_error, None);
    assert!(e.auto_sync.cleanup_pending.is_empty());
}

#[test]
fn rename_and_route_changes_accumulate_exact_cleanup_sources() {
    let dir = TestDir::new("cleanup-accumulate");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));

    // Rename the base name: both old exact names become pending cleanup, never the
    // new active name.
    let mut renamed = e.settings.clone();
    renamed.obs_source_name = "Chill".into();
    e.handle_command(Command::UpdateSettings(Box::new(renamed)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(
        cleanup_names(&syncs[0].cleanup_sources),
        vec![
            (AudioRoute::Cable, "Scene Music".to_string()),
            (AudioRoute::ObsPlugin, "Scene Music (Direct)".to_string()),
        ],
        "rename queues old exact sources for both routes"
    );
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
    // Do not answer yet: route change to plugin adds the old active Cable "Chill".
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(
        cleanup_names(&syncs[0].cleanup_sources),
        vec![
            (AudioRoute::Cable, "Scene Music".to_string()),
            (AudioRoute::ObsPlugin, "Scene Music (Direct)".to_string()),
            (AudioRoute::Cable, "Chill".to_string()),
        ],
        "rapid changes accumulate every previous exact source"
    );
    assert!(syncs[0].generation > 1);
    obs_synced_ok(&mut e, AudioRoute::ObsPlugin, &[], &["Scene 1"]);
    assert!(e.auto_sync.cleanup_pending.is_empty());

    // Cleanup failure keeps the accumulated entries for the next trigger.
    let mut renamed_again = e.settings.clone();
    renamed_again.obs_source_name = "Warm".into();
    e.handle_command(Command::UpdateSettings(Box::new(renamed_again)));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    let pending_before = cleanup_names(&syncs[0].cleanup_sources);
    assert_eq!(
        pending_before,
        vec![
            (AudioRoute::Cable, "Chill".to_string()),
            (AudioRoute::ObsPlugin, "Chill (Direct)".to_string()),
        ]
    );
    let generation = syncs[0].generation;
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation,
        route: AudioRoute::ObsPlugin,
        ok: false,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: true,
        message: "Could not check scene for cleanup".into(),
    }));
    assert_eq!(cleanup_names(&e.auto_sync.cleanup_pending), pending_before);
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(cleanup_names(&syncs[0].cleanup_sources), pending_before);
    obs_synced_ok(&mut e, AudioRoute::ObsPlugin, &[], &[]);
    assert!(e.auto_sync.cleanup_pending.is_empty());
}

#[test]
fn stale_auto_sync_generations_are_ignored() {
    let dir = TestDir::new("stale-generation");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    let first = sync_cmds(&w.obs_cmds());
    assert_eq!(first.len(), 1);
    let first_gen = first[0].generation;
    e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
        available: true,
    }));

    // Route change while the first sync is in flight: new generation with cleanup.
    e.handle_command(Command::SetAudioRoute(AudioRoute::ObsPlugin));
    let second = sync_cmds(&w.obs_cmds());
    assert_eq!(second.len(), 1);
    let second_gen = second[0].generation;
    assert!(second_gen > first_gen);
    assert_eq!(
        cleanup_names(&second[0].cleanup_sources),
        vec![(AudioRoute::Cable, "Scene Music".to_string())]
    );
    let _ = audio_kinds(&w); // discard the route-switch sink command

    // Prepare a stopped non-manual-stopped active scene: an accepted stale result
    // would auto-start playback and optimistically mark presence.
    e.live_scene = Some("Scene 1".into());
    e.obs.current_scene = Some("Scene 1".into());
    e.playback.state = PlayState::Stopped;
    e.manual_stopped = false;

    // Stale result from the first generation arrives: ignored completely.
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: first_gen,
        route: AudioRoute::Cable,
        ok: true,
        changed: true,
        added_scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        removed_scenes: Vec::new(),
        cleanup_failed: false,
        message: "stale success".into(),
    }));
    assert!(
        !e.obs.source_presence.present_in("Scene 1"),
        "stale result must not optimistically update presence"
    );
    assert!(
        !e.obs.source_presence.present_in("Scene 4"),
        "stale result must not optimistically update presence"
    );
    assert_eq!(
        cleanup_names(&e.auto_sync.cleanup_pending),
        vec![(AudioRoute::Cable, "Scene Music".to_string())],
        "stale success must not clear pending cleanup"
    );
    assert_eq!(e.playback.state, PlayState::Stopped, "no auto-start");
    assert!(audio_kinds(&w).is_empty());
    // The signature for the newest request is unchanged: same trigger sends nothing.
    e.handle_internal(InternalEvent::Obs(ObsEvent::CurrentScene {
        scene: "Scene 4".into(),
    }));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // The newest generation's success is applied (and optimistically marks targets present).
    obs_synced_ok(&mut e, AudioRoute::ObsPlugin, &[], &["Scene 1"]);
    assert!(e.auto_sync.cleanup_pending.is_empty());
    let _ = w.obs_cmds();
    e.obs.source_presence = ObsSourcePresence::default();

    // Turning auto management off invalidates an in-flight sync generation.
    let mut excluded = e.settings.clone();
    excluded.source_excluded_scenes = vec!["Scene 4".into()];
    e.handle_command(Command::UpdateSettings(Box::new(excluded)));
    let inflight = sync_cmds(&w.obs_cmds());
    assert_eq!(inflight.len(), 1);
    let inflight_gen = inflight[0].generation;
    let mut off = e.settings.clone();
    off.auto_manage_obs_source = false;
    e.handle_command(Command::UpdateSettings(Box::new(off)));
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: inflight_gen,
        route: AudioRoute::ObsPlugin,
        ok: true,
        changed: true,
        added_scenes: auto_scene_names(&["Scene 4"]),
        removed_scenes: Vec::new(),
        cleanup_failed: false,
        message: "late success".into(),
    }));
    assert!(
        !e.obs.source_presence.present_in("Scene 1"),
        "a sync invalidated by turning auto management off is ignored"
    );
    assert!(!e.obs.source_presence.present_in("Scene 4"));
}

#[test]
fn plugin_route_connect_waits_for_kind_then_syncs_once_and_tracks_presence() {
    let dir = TestDir::new("plugin-connect-order");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..Settings::default()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);

    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "Connected -> Scenes must not sync before the first kind observation"
    );
    assert!(
        e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: true,
        }))
    );
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "kind arrival sends exactly one sync");
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
    let first_gen = syncs[0].generation;

    // Already-existing/ready layout: ok with no changes and no added scenes.
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: first_gen,
        route: AudioRoute::ObsPlugin,
        ok: true,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: false,
        message: "already in place".into(),
    }));
    assert!(e.obs.source_presence.source_found);
    assert!(e.obs.source_presence.present_in("Scene 1"));
    assert!(e.obs.source_presence.present_in("Scene 4"));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());

    // The poll confirms the requested targets: no echo/third sync.
    let changed = e.handle_internal(InternalEvent::Obs(ObsEvent::SourceObserved {
        route: AudioRoute::ObsPlugin,
        source_found: true,
        present_scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        disabled_scenes: Vec::new(),
    }));
    assert!(!changed, "matching confirmation poll is a snapshot no-op");
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "confirmation poll must not send an extra sync"
    );

    // A poll reporting a target scene actually missing still resends.
    let changed = e.handle_internal(InternalEvent::Obs(ObsEvent::SourceObserved {
        route: AudioRoute::ObsPlugin,
        source_found: true,
        present_scenes: auto_scene_names(&["Scene 1"]),
        disabled_scenes: Vec::new(),
    }));
    assert!(changed);
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "missing target scene triggers a resync");
    assert_eq!(syncs[0].targets, auto_scene_names(&["Scene 1", "Scene 4"]));
    assert!(syncs[0].generation > first_gen);
}

#[test]
fn connected_plugin_link_syncs_without_waiting_and_ignores_late_kind_probe() {
    let dir = TestDir::new("plugin-linked-ready");
    let lib = fixture(dir.path(), 3);
    let settings = Settings {
        audio_route: AudioRoute::ObsPlugin,
        ..Settings::default()
    };
    let (mut e, w) = Engine::for_test(dir.path().to_path_buf(), lib, auto_playlists(), settings);
    e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connect_view())));
    let _ = w.install_cmds();

    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], None);
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(
        syncs.len(),
        1,
        "a connected plugin link proves availability and syncs once"
    );
    let first_gen = syncs[0].generation;

    // A late kind probe is snapshot-visible but pinned out of the Connected signature.
    assert!(
        e.handle_internal(InternalEvent::Obs(ObsEvent::PluginKindObserved {
            available: true,
        }))
    );
    assert_eq!(e.obs.plugin_kind_available, Some(true));
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "late kind probe while Connected must not resend the sync"
    );

    // No-change success plus confirming poll cause no extra sync either.
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: first_gen,
        route: AudioRoute::ObsPlugin,
        ok: true,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: false,
        message: "already in place".into(),
    }));
    assert!(sync_cmds(&w.obs_cmds()).is_empty());
    obs_observed(
        &mut e,
        AudioRoute::ObsPlugin,
        true,
        &["Scene 1", "Scene 4"],
        &[],
    );
    assert!(sync_cmds(&w.obs_cmds()).is_empty());
}

#[test]
fn optimistic_presence_never_auto_starts_and_added_scene_still_does() {
    let dir = TestDir::new("optimistic-auto-start");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 2", "Scene 4"], Some("Scene 2"));
    assert_eq!(e.playback.state, PlayState::Stopped);
    let first = sync_cmds(&w.obs_cmds());
    assert_eq!(first.len(), 1);
    obs_synced_ok(&mut e, AudioRoute::Cable, &[], &[]);
    let _ = audio_kinds(&w);

    // Add the first track to the active empty Scene 2: it becomes a target.
    e.handle_command(Command::AddToPlaylist {
        playlist_id: 2,
        track_ids: vec![103],
    });
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    assert_eq!(
        syncs[0].targets,
        auto_scene_names(&["Scene 1", "Scene 2", "Scene 4"])
    );
    // The source already existed: no genuinely added scene, so no auto-start even
    // though all requested targets are now optimistically marked present.
    obs_synced_ok(&mut e, AudioRoute::Cable, &[], &[]);
    assert!(e.obs.source_presence.present_in("Scene 2"));
    assert_eq!(
        e.playback.state,
        PlayState::Stopped,
        "no auto-start without a genuinely added scene"
    );
    assert!(audio_kinds(&w).is_empty());

    // Poll reports Scene 2 missing -> resync; a genuinely added Scene 2 starts playback.
    obs_observed(
        &mut e,
        AudioRoute::Cable,
        true,
        &["Scene 1", "Scene 4"],
        &[],
    );
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 2"], &[]);
    assert_eq!(e.playback.state, PlayState::Playing);
    assert_eq!(e.playback.scene.as_deref(), Some("Scene 2"));
    assert_eq!(e.playback.playlist_id, Some(2));
}

#[test]
fn cable_reconnect_existing_layout_confirmation_does_not_third_sync() {
    let dir = TestDir::new("cable-reconnect-no-third");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    auto_obs(&mut e, &["Scene 1", "Scene 4"], None);
    let initial = sync_cmds(&w.obs_cmds());
    assert_eq!(initial.len(), 1);
    obs_synced_ok(&mut e, AudioRoute::Cable, &["Scene 1", "Scene 4"], &[]);
    let _ = w.obs_cmds();

    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::Scenes {
        scenes: auto_scene_names(&["Scene 1", "Scene 4"]),
        current: None,
    }));
    let syncs = sync_cmds(&w.obs_cmds());
    assert_eq!(syncs.len(), 1, "reconnect sends one fresh layout sync");
    let reconnect_gen = syncs[0].generation;

    // The source is already placed everywhere: ok with no changes / no added scenes.
    e.handle_internal(InternalEvent::Obs(ObsEvent::AutoSourcesSynced {
        generation: reconnect_gen,
        route: AudioRoute::Cable,
        ok: true,
        changed: false,
        added_scenes: Vec::new(),
        removed_scenes: Vec::new(),
        cleanup_failed: false,
        message: "already in place".into(),
    }));
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "optimistic target presence avoids an immediate second sync"
    );

    // The poll confirms the existing layout: no third sync.
    obs_observed(
        &mut e,
        AudioRoute::Cable,
        true,
        &["Scene 1", "Scene 4"],
        &[],
    );
    assert!(
        sync_cmds(&w.obs_cmds()).is_empty(),
        "confirmation poll must not trigger a third sync after reconnect"
    );
}

#[test]
fn connected_event_resends_watch_source_for_the_active_route() {
    let dir = TestDir::new("connected-watch");
    let lib = fixture(dir.path(), 3);
    let (mut e, w) = Engine::for_test(
        dir.path().to_path_buf(),
        lib,
        auto_playlists(),
        cable_settings(),
    );
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    let cmds = w.obs_cmds();
    assert!(
        cmds.iter().any(|cmd| matches!(
            cmd,
            ObsCommand::WatchSource {
                route: AudioRoute::Cable
            }
        )),
        "Connected re-establishes the watch for the active route: {cmds:?}"
    );
    e.handle_internal(InternalEvent::Obs(ObsEvent::Disconnected {
        reason: "gone".into(),
    }));
    let _ = w.obs_cmds();
    e.handle_internal(InternalEvent::Obs(ObsEvent::Connected {
        version: "5.5.0".into(),
    }));
    let cmds = w.obs_cmds();
    assert!(
        cmds.iter().any(|cmd| matches!(
            cmd,
            ObsCommand::WatchSource {
                route: AudioRoute::Cable
            }
        )),
        "reconnect re-sends WatchSource: {cmds:?}"
    );
}

#[test]
fn stats_only_plugin_link_update_does_not_publish_a_snapshot() {
    let dir = TestDir::new("plugin-stats-no-repaint");
    let lib = fixture(dir.path(), 1);
    let (mut e, _w) = Engine::for_test(dir.path().to_path_buf(), lib, Vec::new(), cable_settings());

    e.publish();
    let connected = connect_view();
    assert!(
        e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(connected.clone()))),
        "a state transition publishes"
    );
    e.handle_internal(InternalEvent::Audio(AudioEvent::DeviceStarted {
        name: "x".into(),
    }));
    e.publish();
    let before = e.snap_slot.lock().unwrap().clone();

    let mut refreshed = connected.clone();
    refreshed.stats = Some(crate::api::PluginStats {
        buffered_packets: 3,
        underruns: 7,
        ..Default::default()
    });
    let should_publish =
        e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(refreshed.clone())));
    assert!(
        !should_publish,
        "a stats-only link update must not request a snapshot publish"
    );
    if should_publish {
        e.publish();
    }
    let after = e.snap_slot.lock().unwrap().clone();
    assert!(
        Arc::ptr_eq(&before, &after),
        "stats-only plugin link refresh leaves the published snapshot Arc untouched"
    );
    assert_eq!(
        e.snapshot().plugin_link,
        refreshed,
        "stats are still kept internally for the API"
    );

    // A real state change still publishes.
    let listening = PluginLinkView::default();
    assert!(e.handle_internal(InternalEvent::Plugin(PluginEvent::Link(listening))));
    e.publish();
    let changed_snap = e.snap_slot.lock().unwrap().clone();
    assert!(!Arc::ptr_eq(&after, &changed_snap));

    // Stale preview/source chatter is also a no-op for publishing.
    assert!(!e.handle_internal(InternalEvent::PreviewAudio {
        session: e.preview_audio_session.wrapping_add(1),
        event: AudioEvent::DeviceStarted {
            name: "preview".into(),
        },
    }));
    assert!(!e.handle_internal(InternalEvent::Source {
        generation: e.next_generation.wrapping_add(10),
        event: SourceEvent::Failed {
            message: "stale".into(),
        },
    }));
}
