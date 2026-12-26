//! End-to-end MVP flow through the REAL core engine, REAL audio mixer/WASAPI
//! output, REAL source decoder and REAL OBS worker, against a scripted mock
//! obs-websocket v5 server.
//!
//! One fast local test drives the whole playback/playlist/OBS lifecycle; one
//! `#[ignore]`d test exercises a real YouTube URL (needs network + yt-dlp).
//!
//! Requirements on the machine: VB-Audio Virtual Cable installed (the core
//! auto-selects the "CABLE Input" render endpoint when `output_device` is
//! `None`). The WAV fixtures and temp config dir live under the system temp
//! directory and are removed when the test ends.

use std::collections::HashMap;
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Receiver, Sender};
use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

use obs_music_manager::api::{
    AudioRoute, Command, OnEnter, PlayState, PlaybackMode, Playlist, Settings, Snapshot, TrackId,
};
use obs_music_manager::core::{spawn_core_in, CoreHandle};

// ---------------------------------------------------------------------------
// Temp dir + WAV fixture
// ---------------------------------------------------------------------------

/// Temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "omm-mvp-flow-{}-{}-{nanos}",
            std::process::id(),
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes a 16-bit PCM 48 kHz stereo sine WAV (same tone in both channels).
fn write_sine_wav(path: &Path, freq_hz: f32, duration_ms: u64) {
    let rate: u32 = 48_000;
    let channels: u16 = 2;
    let bits: u16 = 16;
    let block_align: u16 = channels * bits / 8;
    let frames: u32 = (u64::from(rate) * duration_ms / 1000) as u32;
    let data_len: u32 = frames * u32::from(block_align);

    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let t = i as f32 / rate as f32;
        let sample =
            ((t * freq_hz * std::f32::consts::TAU).sin() * 0.4 * f32::from(i16::MAX)) as i16;
        let le = sample.to_le_bytes();
        bytes.extend_from_slice(&le);
        bytes.extend_from_slice(&le);
    }
    fs::write(path, &bytes).expect("write WAV fixture");
}

// ---------------------------------------------------------------------------
// Mock obs-websocket v5 server (adapted from src/obs/tests.rs)
// ---------------------------------------------------------------------------

struct MockInput {
    name: String,
    kind: String,
    device_id: Option<String>,
}

#[derive(Default)]
struct MockState {
    /// Connections that completed the WebSocket handshake.
    sessions: u32,
    /// Every request received, in order.
    requests: Vec<(String, Value)>,
    inputs: Vec<MockInput>,
    /// Scene names in OBS UI order.
    scenes: Vec<String>,
    current_scene: String,
    /// Scene name → source names of its items. Duplicates allowed, like real OBS.
    scene_items: HashMap<String, Vec<String>>,
    monitor_types: HashMap<String, String>,
}

fn mock_state(scenes: &[&str], current: &str) -> MockState {
    MockState {
        scenes: scenes.iter().map(|s| (*s).to_string()).collect(),
        current_scene: current.to_owned(),
        ..MockState::default()
    }
}

enum Action {
    ProgramSceneChanged(String),
    Shutdown,
}

struct MockObs {
    port: u16,
    state: Arc<Mutex<MockState>>,
    actions: Sender<Action>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MockObs {
    fn start(scenes: &[&str], current: &str) -> MockObs {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock OBS listener");
        let port = listener.local_addr().unwrap().port();
        listener
            .set_nonblocking(true)
            .expect("non-blocking listener");
        let state = Arc::new(Mutex::new(mock_state(scenes, current)));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = unbounded::<Action>();
        let state_for_thread = Arc::clone(&state);
        let stop_for_thread = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("mock-obs".into())
            .spawn(move || server_thread(listener, state_for_thread, rx, stop_for_thread))
            .expect("spawn mock OBS server");
        MockObs {
            port,
            state,
            actions: tx,
            stop,
            thread: Some(thread),
        }
    }

    /// Push `CurrentProgramSceneChanged` to the connected worker.
    fn set_scene(&self, scene: &str) {
        let _ = self
            .actions
            .send(Action::ProgramSceneChanged(scene.to_owned()));
    }

    fn state(&self) -> MutexGuard<'_, MockState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.state().requests.clone()
    }
}

impl Drop for MockObs {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.actions.send(Action::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn stopped(stop: &AtomicBool) -> bool {
    stop.load(Ordering::SeqCst)
}

fn server_thread(
    listener: TcpListener,
    state: Arc<Mutex<MockState>>,
    actions: Receiver<Action>,
    stop: Arc<AtomicBool>,
) {
    loop {
        if stopped(&stop) {
            return;
        }
        while let Ok(action) = actions.try_recv() {
            match action {
                Action::Shutdown => return,
                Action::ProgramSceneChanged(scene) => state.lock().unwrap().current_scene = scene,
            }
        }

        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let ws = match tungstenite::accept(stream) {
                    Ok(ws) => ws,
                    Err(_) => continue,
                };
                state.lock().unwrap().sessions += 1;
                if serve_session(ws, &state, &actions, &stop) {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return,
        }
    }
}

fn send_json(ws: &mut WebSocket<TcpStream>, value: &Value) -> bool {
    ws.send(Message::text(value.to_string())).is_ok()
}

/// Serves one client connection. Returns `true` when the server should stop.
fn serve_session(
    mut ws: WebSocket<TcpStream>,
    state: &Arc<Mutex<MockState>>,
    actions: &Receiver<Action>,
    stop: &Arc<AtomicBool>,
) -> bool {
    let _ = ws
        .get_mut()
        .set_read_timeout(Some(Duration::from_millis(30)));
    let _ = ws.get_mut().set_write_timeout(Some(Duration::from_secs(2)));

    // 1. Hello (op 0) — no authentication required.
    let hello = json!({
        "op": 0,
        "d": {
            "obsStudioVersion": "33.0.3",
            "obsWebSocketVersion": "5.5.0",
            "rpcVersion": 1,
        }
    });
    if !send_json(&mut ws, &hello) {
        return false;
    }

    // 2. Identify (op 1).
    let Some(identify) = wait_for_identify(&mut ws, actions, stop, Duration::from_secs(3)) else {
        return stopped(stop);
    };
    if identify["op"].as_u64() != Some(1) {
        return false;
    }

    // 3. Identified (op 2).
    if !send_json(
        &mut ws,
        &json!({ "op": 2, "d": { "negotiatedRpcVersion": 1 } }),
    ) {
        return false;
    }

    // 4. Serve requests and pushed actions until the session ends.
    loop {
        if stopped(stop) {
            return true;
        }
        while let Ok(action) = actions.try_recv() {
            match action {
                Action::Shutdown => return true,
                Action::ProgramSceneChanged(scene) => {
                    state.lock().unwrap().current_scene = scene.clone();
                    let event = json!({
                        "op": 5,
                        "d": {
                            "eventType": "CurrentProgramSceneChanged",
                            "eventIntent": 4,
                            "eventData": { "sceneName": scene, "sceneUuid": "scene-uuid" },
                        }
                    });
                    if !send_json(&mut ws, &event) {
                        return false;
                    }
                }
            }
        }

        match ws.read() {
            Ok(Message::Text(text)) => {
                let Ok(message) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                if message["op"].as_u64() != Some(6) {
                    continue;
                }
                let request_type = message["d"]["requestType"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
                let request_id = message["d"]["requestId"].clone();
                let request_data = message["d"]
                    .get("requestData")
                    .cloned()
                    .unwrap_or(Value::Null);

                state
                    .lock()
                    .unwrap()
                    .requests
                    .push((request_type.clone(), request_data.clone()));

                let reply = handle_mock_request(&request_type, &request_data, state);
                let mut d = serde_json::Map::new();
                d.insert("requestType".into(), Value::String(request_type));
                d.insert("requestId".into(), request_id);
                d.insert("requestStatus".into(), reply.status());
                if let Some(data) = reply.data {
                    d.insert("responseData".into(), data);
                }
                if !send_json(&mut ws, &json!({ "op": 7, "d": Value::Object(d) })) {
                    return false;
                }
            }
            Ok(Message::Close(_)) => {
                let _ = ws.flush(); // reply to the close handshake
                return false;
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return false,
        }
    }
}

fn wait_for_identify(
    ws: &mut WebSocket<TcpStream>,
    actions: &Receiver<Action>,
    stop: &AtomicBool,
    timeout: Duration,
) -> Option<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        if stopped(stop) || Instant::now() >= deadline {
            return None;
        }
        while let Ok(action) = actions.try_recv() {
            if matches!(action, Action::Shutdown) {
                return None;
            }
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                let value: Value = serde_json::from_str(text.as_str()).ok()?;
                if value["op"].as_u64() == Some(1) {
                    return Some(value);
                }
            }
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return None,
        }
    }
}

struct MockReply {
    result: bool,
    code: i64,
    comment: Option<String>,
    data: Option<Value>,
}

impl MockReply {
    fn ok(data: Option<Value>) -> Self {
        MockReply {
            result: true,
            code: 100,
            comment: None,
            data,
        }
    }

    fn err(code: i64, comment: &str) -> Self {
        MockReply {
            result: false,
            code,
            comment: Some(comment.to_owned()),
            data: None,
        }
    }

    fn status(&self) -> Value {
        let mut status = serde_json::Map::new();
        status.insert("result".into(), json!(self.result));
        status.insert("code".into(), json!(self.code));
        if let Some(comment) = &self.comment {
            status.insert("comment".into(), json!(comment));
        }
        Value::Object(status)
    }
}

/// Answers requests the way real OBS does: scenes bottom-up, 601 on an existing
/// input name, and `CreateInput` also adds the source to the target scene.
fn handle_mock_request(
    request_type: &str,
    data: &Value,
    state: &Arc<Mutex<MockState>>,
) -> MockReply {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    match request_type {
        "GetVersion" => MockReply::ok(Some(json!({
            "obsVersion": "33.0.3",
            "obsWebSocketVersion": "5.5.0",
            "rpcVersion": 1,
            "platform": "windows",
            "platformDescription": "Windows 11",
        }))),
        "GetSceneList" => {
            let scenes: Vec<Value> = st
                .scenes
                .iter()
                .rev()
                .enumerate()
                .map(|(index, name)| json!({ "sceneName": name, "sceneIndex": index }))
                .collect();
            MockReply::ok(Some(json!({
                "currentProgramSceneName": st.current_scene,
                "currentProgramSceneUuid": "scene-uuid",
                "currentPreviewSceneName": Value::Null,
                "currentPreviewSceneUuid": Value::Null,
                "scenes": scenes,
            })))
        }
        "GetCurrentProgramScene" => MockReply::ok(Some(json!({
            "sceneName": st.current_scene,
            "sceneUuid": "scene-uuid",
            "currentProgramSceneName": st.current_scene,
            "currentProgramSceneUuid": "scene-uuid",
        }))),
        "GetInputList" => {
            let inputs: Vec<Value> = st
                .inputs
                .iter()
                .map(|input| {
                    json!({
                        "inputName": input.name,
                        "inputKind": input.kind,
                        "unversionedInputKind": input.kind.trim_end_matches("_v2"),
                        "inputUuid": format!("input-uuid-{}", input.name),
                    })
                })
                .collect();
            MockReply::ok(Some(json!({ "inputs": inputs })))
        }
        "CreateInput" => {
            let name = data["inputName"].as_str().unwrap_or("").to_owned();
            let kind = data["inputKind"].as_str().unwrap_or("").to_owned();
            let scene = data["sceneName"].as_str().unwrap_or("").to_owned();
            if st.inputs.iter().any(|input| input.name == name) {
                return MockReply::err(601, "A source already exists by that input name.");
            }
            if !st.scenes.iter().any(|known| known == &scene) {
                return MockReply::err(600, "The specified scene does not exist.");
            }
            let device_id = data
                .get("inputSettings")
                .and_then(|settings| settings.get("device_id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            st.inputs.push(MockInput {
                name: name.clone(),
                kind,
                device_id,
            });
            // CreateInput also adds the input as a scene item to that scene.
            st.scene_items.entry(scene).or_default().push(name);
            MockReply::ok(Some(json!({ "inputUuid": "input-uuid", "sceneItemId": 1 })))
        }
        "SetInputSettings" => {
            let name = data["inputName"].as_str().unwrap_or("").to_owned();
            let Some(input) = st.inputs.iter_mut().find(|input| input.name == name) else {
                return MockReply::err(600, "No source was found by the name of `inputName`.");
            };
            if let Some(device) = data
                .get("inputSettings")
                .and_then(|settings| settings.get("device_id"))
                .and_then(Value::as_str)
            {
                input.device_id = Some(device.to_owned());
            }
            MockReply::ok(None)
        }
        "SetInputAudioMonitorType" => {
            let name = data["inputName"].as_str().unwrap_or("").to_owned();
            if !st.inputs.iter().any(|input| input.name == name) {
                return MockReply::err(600, "No source was found by the name of `inputName`.");
            }
            if let Some(monitor) = data["monitorType"].as_str() {
                st.monitor_types.insert(name, monitor.to_owned());
            }
            MockReply::ok(None)
        }
        "SetInputAudioTracks" => {
            let name = data["inputName"].as_str().unwrap_or("");
            if !st.inputs.iter().any(|input| input.name == name) {
                return MockReply::err(600, "No source was found by the name of `inputName`.");
            }
            if data
                .get("inputAudioTracks")
                .and_then(Value::as_object)
                .is_none()
            {
                return MockReply::err(600, "inputAudioTracks is required.");
            }
            MockReply::ok(None)
        }
        "GetInputAudioTracks" => {
            let name = data["inputName"].as_str().unwrap_or("");
            if !st.inputs.iter().any(|input| input.name == name) {
                return MockReply::err(600, "No source was found by the name of `inputName`.");
            }
            MockReply::ok(Some(json!({
                "inputAudioTracks": {
                    "1": true, "2": false, "3": false, "4": false, "5": false, "6": false
                }
            })))
        }
        "GetSceneItemList" => {
            let scene = data["sceneName"].as_str().unwrap_or("").to_owned();
            if !st.scenes.iter().any(|known| known == &scene) {
                return MockReply::err(600, "The specified scene does not exist.");
            }
            let items: Vec<Value> = st
                .scene_items
                .get(&scene)
                .cloned()
                .unwrap_or_default()
                .iter()
                .enumerate()
                .map(|(index, source)| {
                    json!({
                        "inputKind": "wasapi_input_capture",
                        "isGroup": false,
                        "sceneItemId": index as i64 + 1,
                        "sceneItemIndex": index,
                        "sceneItemEnabled": true,
                        "sceneItemLocked": false,
                        "sourceName": source,
                        "sourceType": "Input",
                        "sourceUuid": format!("uuid-{source}"),
                    })
                })
                .collect();
            MockReply::ok(Some(json!({ "sceneItems": items })))
        }
        "CreateSceneItem" => {
            let scene = data["sceneName"].as_str().unwrap_or("").to_owned();
            let source = data["sourceName"].as_str().unwrap_or("").to_owned();
            if !st.scenes.iter().any(|known| known == &scene) {
                return MockReply::err(600, "The specified scene does not exist.");
            }
            if !st.inputs.iter().any(|input| input.name == source) {
                return MockReply::err(600, "No source was found by the name of `sourceName`.");
            }
            let items = st.scene_items.entry(scene).or_default();
            items.push(source);
            MockReply::ok(Some(json!({ "sceneItemId": items.len() as i64 })))
        }
        other => MockReply::err(
            204,
            &format!("Your request type '{other}' is not supported."),
        ),
    }
}

// ---------------------------------------------------------------------------
// Snapshot polling helpers
// ---------------------------------------------------------------------------

fn describe(snap: &Snapshot) -> String {
    let tail: Vec<String> = snap
        .logs
        .iter()
        .rev()
        .take(10)
        .map(|l| format!("[{}] {}", l.level, l.text))
        .collect();
    format!(
        "playback: state={:?} scene={:?} playlist_id={:?} track_id={:?} title={:?} pos={}ms dur={:?} last_error={:?}\n  \
         obs: connected={} scenes={:?} current={:?} error={:?} setup={:?}\n  \
         audio: ok={} device={:?} message={:?}\n  \
         playlists: {:?}\n  \
         recent logs: {:#?}",
        snap.playback.state,
        snap.playback.scene,
        snap.playback.playlist_id,
        snap.playback.track_id,
        snap.playback.title,
        snap.playback.position_ms,
        snap.playback.duration_ms,
        snap.playback.last_error,
        snap.obs.connected,
        snap.obs.scenes,
        snap.obs.current_scene,
        snap.obs.error,
        snap.obs.setup_message,
        snap.audio.device_ok,
        snap.audio.device_name,
        snap.audio.message,
        snap.playlists,
        tail,
    )
}

fn wait_snap(
    handle: &CoreHandle,
    what: &str,
    timeout: Duration,
    mut pred: impl FnMut(&Snapshot) -> bool,
) -> Arc<Snapshot> {
    let deadline = Instant::now() + timeout;
    loop {
        let snap = handle.snapshot();
        if pred(&snap) {
            return snap;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out after {timeout:?} waiting for {what}\n  snapshot: {}",
                describe(&snap)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn playlist_for_scene<'a>(snap: &'a Snapshot, scene: &str) -> Option<&'a Playlist> {
    snap.playlists
        .iter()
        .find(|p| p.scene.as_deref() == Some(scene))
}

fn wait_for<T>(what: &str, timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("timed out after {timeout:?} waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Order the playlist onto the longer track by pressing `Next` when needed (at
/// most a few times; a natural end can race with the command).
fn switch_to_track(handle: &CoreHandle, want: TrackId) -> Arc<Snapshot> {
    for _ in 0..4 {
        let snap = handle.snapshot();
        if snap.playback.state == PlayState::Playing && snap.playback.track_id == Some(want) {
            return snap;
        }
        let before = snap.playback.track_id;
        handle.send(Command::Next);
        let snap = wait_snap(
            handle,
            "Next switches playback to another track",
            Duration::from_secs(3),
            |s| {
                s.playback.state == PlayState::Playing
                    && s.playback.track_id.is_some()
                    && s.playback.track_id != before
            },
        );
        if snap.playback.track_id == Some(want) {
            return snap;
        }
    }
    panic!(
        "could not land playback on track {want}: {}",
        describe(&handle.snapshot())
    );
}

fn write_test_settings(config_dir: &Path, obs_port: u16) {
    fs::create_dir_all(config_dir).expect("create config dir");
    let mut settings = Settings {
        obs_host: "127.0.0.1".into(),
        obs_port,
        obs_password: String::new(),
        obs_source_name: "Scene Music".into(),
        output_device: None,
        output_device_name: String::new(),
        volume: 0.8,
        default_on_enter: OnEnter::Fresh,
        theme: "graphite".into(),
        // Fades are covered by engine unit tests; keep this live e2e timing-deterministic
        // (a 500 ms pause/track fade would otherwise race the position assertions).
        pause_crossfade: false,
        track_crossfade: false,
        // Fresh installs default to the direct OBS plugin route; this test drives
        // the VB-Cable capture/render path and cable OBS setup explicitly.
        audio_route: AudioRoute::Cable,
        ..Settings::default()
    };
    settings.normalize();
    obs_music_manager::storage::save_settings(config_dir, &settings)
        .expect("write settings.json for test");
}

// ---------------------------------------------------------------------------
// Local e2e flow
// ---------------------------------------------------------------------------

#[test]
fn mvp_local_flow_plays_pauses_resumes_setup_and_persists() {
    const STEP: Duration = Duration::from_secs(6);
    let started = Instant::now();

    let root = TempDir::new("local");
    let config_dir = root.path().join("config");
    let media_dir = root.path().join("media");
    fs::create_dir_all(&media_dir).expect("create media dir");

    // 1.2 s and 2.4 s sine WAVs (different pitches).
    let short_wav = media_dir.join("short_tone.wav");
    let long_wav = media_dir.join("long_tone.wav");
    write_sine_wav(&short_wav, 440.0, 1200);
    write_sine_wav(&long_wav, 660.0, 2400);

    // Mock OBS starts on Scene B, whose auto-created playlist is empty, so nothing
    // plays until Scene A has music.
    let mock = MockObs::start(&["Scene A", "Scene B", "Scene C"], "Scene B");
    write_test_settings(&config_dir, mock.port);

    let handle = spawn_core_in(config_dir.clone());

    // ---- 1. Connect to the mock OBS + real audio device --------------------
    let snap = wait_snap(
        &handle,
        "OBS connected with scenes A/B/C and one playlist each",
        STEP,
        |s| {
            s.obs.connected
                && ["Scene A", "Scene B", "Scene C"]
                    .iter()
                    .all(|want| s.obs.scenes.iter().any(|got| got == want))
                && ["Scene A", "Scene B", "Scene C"]
                    .iter()
                    .all(|scene| playlist_for_scene(s, scene).is_some())
                && s.playlists.len() == 3
        },
    );
    assert_eq!(
        snap.obs.scenes,
        vec!["Scene A", "Scene B", "Scene C"],
        "scenes must be in OBS UI order"
    );
    assert_eq!(snap.obs.current_scene.as_deref(), Some("Scene B"));
    assert_eq!(
        mock.state().sessions,
        1,
        "exactly one handshake with the mock OBS"
    );
    // Every scene gets exactly one auto-created, empty, unpaused Shuffle playlist.
    for scene in ["Scene A", "Scene B", "Scene C"] {
        let pl = playlist_for_scene(&snap, scene)
            .unwrap_or_else(|| panic!("no playlist for scene {scene}"));
        assert_eq!(pl.name, scene);
        assert_eq!(pl.mode, PlaybackMode::Shuffle);
        assert_eq!(pl.on_enter, OnEnter::Fresh);
        assert!(pl.items.is_empty());
        assert!(!pl.paused);
    }
    let pid_b = playlist_for_scene(&snap, "Scene B").unwrap().id;
    assert_eq!(
        snap.playback.playlist_id,
        Some(pid_b),
        "Scene B is live with its auto-created playlist"
    );
    assert_eq!(
        snap.playback.state,
        PlayState::Stopped,
        "an empty scene playlist is silent"
    );
    assert!(snap.playback.track_id.is_none());

    let snap = wait_snap(
        &handle,
        "audio render device ready (VB-Audio CABLE Input)",
        Duration::from_secs(8),
        |s| s.audio.device_ok,
    );
    assert!(
        snap.audio.device_name.to_uppercase().contains("CABLE"),
        "core must have selected the VB-Audio cable render endpoint, got device_name={:?} message={:?}",
        snap.audio.device_name,
        snap.audio.message
    );
    println!(
        "[mvp_flow] connected + audio ready on {:?} after {:?}",
        snap.audio.device_name,
        started.elapsed()
    );

    // ---- 2. Import local files (2 good + 1 bad path), then re-import ---------
    let missing = root.path().join("does-not-exist.wav");
    handle.send(Command::ImportLocalFiles(vec![
        short_wav.clone(),
        long_wav.clone(),
        missing,
    ]));
    let snap = wait_snap(&handle, "two WAV tracks imported", STEP, |s| {
        s.library.tracks.len() == 2
    });
    let titles: Vec<&str> = snap
        .library
        .tracks
        .iter()
        .map(|t| t.title.as_str())
        .collect();
    assert_eq!(
        titles,
        vec!["short_tone", "long_tone"],
        "titles are the file stems and the bad path is skipped"
    );
    let id_short = snap.library.tracks[0].id;
    let id_long = snap.library.tracks[1].id;
    assert!(snap.library.tracks.iter().all(|t| !t.is_youtube()));

    handle.send(Command::ImportLocalFiles(vec![
        short_wav.clone(),
        long_wav.clone(),
    ]));
    wait_snap(&handle, "duplicate import reported as skipped", STEP, |s| {
        s.logs
            .iter()
            .any(|l| l.text.contains("Imported 0 tracks") && l.text.contains("2 duplicates"))
    });
    assert_eq!(
        handle.snapshot().library.tracks.len(),
        2,
        "re-importing must not duplicate tracks"
    );
    println!("[mvp_flow] imported 2 tracks after {:?}", started.elapsed());

    // ---- 3. Use Scene A's auto-created playlist: add both, ordered -----------
    // No CreatePlaylist: every scene already owns its playlist. Just add the tracks
    // to Scene A's playlist and switch it to Ordered for deterministic progression.
    let snap = handle.snapshot();
    let pid = playlist_for_scene(&snap, "Scene A")
        .expect("Scene A's auto-created playlist")
        .id;
    assert_ne!(pid, playlist_for_scene(&snap, "Scene B").unwrap().id);

    handle.send(Command::AddToPlaylist {
        playlist_id: pid,
        track_ids: vec![id_short, id_long],
    });
    let snap = wait_snap(&handle, "both tracks added to the playlist", STEP, |s| {
        s.playlists
            .iter()
            .any(|p| p.id == pid && p.items == vec![id_short, id_long])
    });
    let scene_a = snap.playlists.iter().find(|p| p.id == pid).unwrap();
    assert_eq!(scene_a.scene.as_deref(), Some("Scene A"));
    assert_eq!(scene_a.items, vec![id_short, id_long]);

    // Ordered mode makes the natural progression deterministic: short → long.
    handle.send(Command::SetPlaylistMode {
        id: pid,
        mode: PlaybackMode::Ordered,
    });
    wait_snap(&handle, "playlist mode set to Ordered", STEP, |s| {
        s.playlists
            .iter()
            .any(|p| p.id == pid && p.mode == PlaybackMode::Ordered)
    });

    // ---- 4. OBS switches program scene to Scene A → playback starts ----------
    mock.set_scene("Scene A");
    let snap = wait_snap(&handle, "Scene A starts the short track", STEP, |s| {
        s.obs.current_scene.as_deref() == Some("Scene A")
            && s.playback.state == PlayState::Playing
            && s.playback.playlist_id == Some(pid)
            && s.playback.track_id == Some(id_short)
    });
    assert_eq!(snap.playback.title, "short_tone");
    assert_eq!(snap.playback.scene.as_deref(), Some("Scene A"));

    // Wait until real frames have been consumed by the WASAPI render thread.
    wait_snap(
        &handle,
        "playback position advances (real mixer/WASAPI consuming frames)",
        Duration::from_secs(4),
        |s| {
            s.playback.state == PlayState::Playing
                && s.playback.track_id == Some(id_short)
                && s.playback.position_ms >= 300
        },
    );
    println!(
        "[mvp_flow] short track playing, position advanced after {:?}",
        started.elapsed()
    );

    // Natural end of the 1.2 s track → the next ordered track starts.
    let snap = wait_snap(
        &handle,
        "short track ends naturally and long track starts",
        STEP,
        |s| {
            s.playback.state == PlayState::Playing
                && s.playback.playlist_id == Some(pid)
                && s.playback.track_id == Some(id_long)
        },
    );
    assert_eq!(snap.playback.title, "long_tone");
    assert!(
        snap.playback.position_ms < 600,
        "the next track should have just started near 0 ms, got {} ms",
        snap.playback.position_ms
    );
    println!(
        "[mvp_flow] natural track transition observed after {:?}",
        started.elapsed()
    );

    // ---- 5. Scene switch to B (empty auto playlist) → silent; back to A plays --
    mock.set_scene("Scene B");
    let snap = wait_snap(
        &handle,
        "Scene B (empty auto playlist) stops playback",
        STEP,
        |s| {
            s.obs.current_scene.as_deref() == Some("Scene B")
                && s.playback.state == PlayState::Stopped
        },
    );
    assert_eq!(snap.playback.playlist_id, Some(pid_b));
    assert_eq!(snap.playback.scene.as_deref(), Some("Scene B"));
    assert!(snap.playback.track_id.is_none());
    let scene_b = snap.playlists.iter().find(|p| p.id == pid_b).unwrap();
    assert_eq!(scene_b.scene.as_deref(), Some("Scene B"));
    assert!(scene_b.items.is_empty());

    mock.set_scene("Scene A");
    let snap = wait_snap(&handle, "Scene A starts a fresh track again", STEP, |s| {
        s.obs.current_scene.as_deref() == Some("Scene A")
            && s.playback.state == PlayState::Playing
            && s.playback.playlist_id == Some(pid)
            && s.playback.track_id.is_some()
    });
    assert_eq!(snap.playback.scene.as_deref(), Some("Scene A"));
    println!(
        "[mvp_flow] scene switch round-trip done after {:?}",
        started.elapsed()
    );

    // ---- 6. Pause holds the position and persists across scene switches ------
    handle.send(Command::TogglePause);
    let paused = wait_snap(&handle, "TogglePause enters Paused", STEP, |s| {
        s.playback.state == PlayState::Paused && s.playback.playlist_id == Some(pid)
    });
    let paused_title = paused.playback.title.clone();
    let paused_track = paused.playback.track_id;
    let paused_pos = paused.playback.position_ms;
    assert!(!paused_title.is_empty());
    assert!(paused.playlists.iter().any(|p| p.id == pid && p.paused));

    std::thread::sleep(Duration::from_millis(600));
    let held = handle.snapshot();
    assert_eq!(held.playback.state, PlayState::Paused);
    assert_eq!(held.playback.title, paused_title);
    assert_eq!(held.playback.track_id, paused_track);
    assert_eq!(
        held.playback.position_ms, paused_pos,
        "snapshot position must not advance while paused"
    );

    mock.set_scene("Scene B");
    wait_snap(&handle, "Scene B stops the paused voice", STEP, |s| {
        s.obs.current_scene.as_deref() == Some("Scene B")
            && s.playback.playlist_id == Some(pid_b)
            && s.playback.state == PlayState::Stopped
    });
    mock.set_scene("Scene A");
    let silent = wait_snap(
        &handle,
        "paused playlist stays silent when Scene A returns",
        STEP,
        |s| {
            s.obs.current_scene.as_deref() == Some("Scene A")
                && s.playback.playlist_id == Some(pid)
                && s.playback.state == PlayState::Stopped
        },
    );
    assert_eq!(silent.playback.track_id, None);
    assert!(
        silent.playlists.iter().any(|p| p.id == pid && p.paused),
        "paused flag persists across the scene switch"
    );

    handle.send(Command::TogglePause);
    let snap = wait_snap(&handle, "TogglePause resumes playback", STEP, |s| {
        s.playback.state == PlayState::Playing
            && s.playback.playlist_id == Some(pid)
            && s.playback.track_id.is_some()
    });
    assert!(!snap.playlists.iter().any(|p| p.id == pid && p.paused));
    println!(
        "[mvp_flow] pause persistence + resume done after {:?}",
        started.elapsed()
    );

    // ---- 7. Stop, Next, Seek -------------------------------------------------
    handle.send(Command::Stop);
    let snap = wait_snap(&handle, "Stop → Stopped", STEP, |s| {
        s.playback.state == PlayState::Stopped && s.playback.track_id.is_none()
    });
    assert_eq!(snap.playback.playlist_id, Some(pid));

    handle.send(Command::Next);
    let snap = wait_snap(&handle, "Next → Playing again", STEP, |s| {
        s.playback.state == PlayState::Playing
            && s.playback.playlist_id == Some(pid)
            && s.playback.track_id.is_some()
    });
    println!(
        "[mvp_flow] Next resumed playback on {:?} after {:?}",
        snap.playback.title,
        started.elapsed()
    );

    handle.send(Command::Seek { position_ms: 500 });
    let snap = wait_snap(
        &handle,
        "Seek lands in [400, 1200] ms while still Playing",
        STEP,
        |s| {
            s.playback.state == PlayState::Playing
                && s.playback.track_id.is_some()
                && (400..=1200).contains(&s.playback.position_ms)
        },
    );
    assert_eq!(snap.playback.playlist_id, Some(pid));
    println!(
        "[mvp_flow] Seek landed at {} ms after {:?}",
        snap.playback.position_ms,
        started.elapsed()
    );

    // ---- 8. On-enter modes: Resume, Restart, back to Fresh -------------------
    // Work on the 2.4 s track so the switch round-trips have headroom.
    switch_to_track(&handle, id_long);

    handle.send(Command::SetPlaylistOnEnter {
        id: pid,
        on_enter: OnEnter::Resume,
    });
    wait_snap(&handle, "on_enter set to Resume", STEP, |s| {
        s.playlists
            .iter()
            .any(|p| p.id == pid && p.on_enter == OnEnter::Resume)
    });
    handle.send(Command::Seek { position_ms: 600 });
    let before = wait_snap(&handle, "Seek to 600 ms on the long track", STEP, |s| {
        s.playback.state == PlayState::Playing
            && s.playback.track_id == Some(id_long)
            && s.playback.position_ms >= 600
    });
    let title_before = before.playback.title.clone();

    mock.set_scene("Scene B");
    wait_snap(&handle, "Scene B stops before Resume", STEP, |s| {
        s.obs.current_scene.as_deref() == Some("Scene B") && s.playback.state == PlayState::Stopped
    });
    mock.set_scene("Scene A");
    let resumed = wait_snap(
        &handle,
        "on_enter Resume continues the same track at >= 600 ms",
        STEP,
        |s| {
            s.obs.current_scene.as_deref() == Some("Scene A")
                && s.playback.state == PlayState::Playing
                && s.playback.track_id == Some(id_long)
                && s.playback.position_ms >= 600
        },
    );
    assert_eq!(resumed.playback.title, title_before);
    let resumed_pos = resumed.playback.position_ms;
    println!(
        "[mvp_flow] Resume continued {:?} at {} ms after {:?}",
        resumed.playback.title,
        resumed_pos,
        started.elapsed()
    );

    handle.send(Command::SetPlaylistOnEnter {
        id: pid,
        on_enter: OnEnter::Restart,
    });
    wait_snap(&handle, "on_enter set to Restart", STEP, |s| {
        s.playlists
            .iter()
            .any(|p| p.id == pid && p.on_enter == OnEnter::Restart)
    });
    mock.set_scene("Scene B");
    wait_snap(&handle, "Scene B stops before Restart", STEP, |s| {
        s.obs.current_scene.as_deref() == Some("Scene B") && s.playback.state == PlayState::Stopped
    });
    mock.set_scene("Scene A");
    let restarted = wait_snap(
        &handle,
        "on_enter Restart starts from the top near 0 ms",
        STEP,
        |s| {
            s.obs.current_scene.as_deref() == Some("Scene A")
                && s.playback.state == PlayState::Playing
                && s.playback.track_id == Some(id_short)
                && s.playback.position_ms < 400
        },
    );
    assert!(
        restarted.playback.position_ms < resumed_pos,
        "Restart should start over ({} ms) rather than resume ({} ms)",
        restarted.playback.position_ms,
        resumed_pos
    );
    println!(
        "[mvp_flow] Restart started {:?} at {} ms after {:?}",
        restarted.playback.title,
        restarted.playback.position_ms,
        started.elapsed()
    );

    handle.send(Command::SetPlaylistOnEnter {
        id: pid,
        on_enter: OnEnter::Fresh,
    });
    wait_snap(&handle, "on_enter restored to Fresh", STEP, |s| {
        s.playlists
            .iter()
            .any(|p| p.id == pid && p.on_enter == OnEnter::Fresh)
    });

    // ---- 9. Set up the OBS audio source --------------------------------------
    let capture_device = obs_music_manager::audio::find_capture_device("cable output")
        .expect("VB-Audio \"CABLE Output\" capture endpoint must exist on this PC");
    handle.send(Command::SetupObsSource);
    let snap = wait_snap(&handle, "SetupObsSource reports a result", STEP, |s| {
        s.obs.setup_message.is_some()
    });
    let message = snap.obs.setup_message.clone().unwrap_or_default();
    assert!(
        message.contains("Scene Music"),
        "setup message must mention the source name: {message}"
    );
    assert!(
        message.contains("Created") || message.contains("Updated"),
        "setup message must report created/updated: {message}"
    );

    let requests = mock.requests();
    let create_input = requests
        .iter()
        .find(|(kind, _)| kind == "CreateInput")
        .unwrap_or_else(|| panic!("no CreateInput request recorded: {requests:?}"))
        .1
        .clone();
    assert_eq!(create_input["inputName"], "Scene Music");
    assert_eq!(create_input["inputKind"], "wasapi_input_capture");
    assert_eq!(
        create_input["inputSettings"]["device_id"].as_str(),
        Some(capture_device.id.as_str()),
        "CreateInput must select the CABLE Output capture endpoint"
    );
    assert_eq!(
        create_input["sceneItemEnabled"],
        Value::Bool(true),
        "created scene item must be enabled"
    );

    let monitor_request = requests
        .iter()
        .find(|(kind, _)| kind == "SetInputAudioMonitorType")
        .unwrap_or_else(|| panic!("no SetInputAudioMonitorType request recorded: {requests:?}"))
        .1
        .clone();
    assert_eq!(monitor_request["inputName"], "Scene Music");
    assert_eq!(monitor_request["monitorType"], "OBS_MONITORING_TYPE_NONE");

    let created_scene = create_input["sceneName"]
        .as_str()
        .expect("CreateInput must name its scene")
        .to_owned();
    let create_items: Vec<Value> = requests
        .iter()
        .filter(|(kind, _)| kind == "CreateSceneItem")
        .map(|(_, data)| data.clone())
        .collect();

    let st = mock.state();
    assert_eq!(st.inputs.len(), 1, "exactly one OBS input should exist");
    let input = &st.inputs[0];
    assert_eq!(input.name, "Scene Music");
    assert_eq!(input.kind, "wasapi_input_capture");
    assert_eq!(input.device_id.as_deref(), Some(capture_device.id.as_str()));
    assert_eq!(
        st.monitor_types.get("Scene Music").map(String::as_str),
        Some("OBS_MONITORING_TYPE_NONE")
    );
    for scene in ["Scene A", "Scene B", "Scene C"] {
        let items = st.scene_items.get(scene);
        let count = items
            .map(|list| {
                list.iter()
                    .filter(|source| source.as_str() == "Scene Music")
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(
            count, 1,
            "scene {scene} should contain exactly one 'Scene Music' item: {items:?}"
        );
        if scene == created_scene {
            assert_eq!(
                requests
                    .iter()
                    .filter(|(kind, data)| kind == "CreateInput" && data["sceneName"] == scene)
                    .count(),
                1,
                "source should be created in its scene once"
            );
        } else {
            assert!(
                create_items.iter().any(|data| data["sceneName"] == scene
                    && data["sourceName"] == "Scene Music"
                    && data["sceneItemEnabled"] == Value::Bool(true)),
                "missing CreateSceneItem for {scene}: {create_items:?}"
            );
        }
    }
    println!(
        "[mvp_flow] OBS setup done ({message}) after {:?}",
        started.elapsed()
    );
    drop(st);

    // ---- 10. Debounced save reaches disk before shutdown ---------------------
    let library_path = config_dir.join("library.json");
    let playlists_path = config_dir.join("playlists.json");
    let settings_path = config_dir.join("settings.json");
    let saved = wait_for("library.json + playlists.json persisted", STEP, || {
        let library: Value = fs::read(&library_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())?;
        let playlists: Value = fs::read(&playlists_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())?;
        let tracks = library["tracks"].as_array()?;
        let titles: Vec<&str> = tracks.iter().filter_map(|t| t["title"].as_str()).collect();
        if tracks.len() != 2 || !titles.contains(&"short_tone") || !titles.contains(&"long_tone") {
            return None;
        }
        let entries = playlists["playlists"].as_array()?;
        if entries.len() != 3 {
            return None;
        }
        let scene_a = entries.iter().find(|p| p["scene"] == "Scene A")?;
        if scene_a["name"] != "Scene A" || scene_a["mode"] != "ordered" {
            return None;
        }
        if scene_a["on_enter"] != "fresh" || scene_a["paused"] != Value::Bool(false) {
            return None;
        }
        let items = scene_a["items"].as_array()?;
        if items.len() != 2 {
            return None;
        }
        let scene_b = entries.iter().find(|p| p["scene"] == "Scene B")?;
        if !scene_b["items"].as_array()?.is_empty() {
            return None;
        }
        Some((library, playlists))
    });
    assert_eq!(
        saved.0["version"],
        json!(obs_music_manager::storage::SCHEMA_VERSION)
    );
    assert_eq!(
        saved.1["version"],
        json!(obs_music_manager::storage::SCHEMA_VERSION)
    );
    let saved_scene_a = saved.1["playlists"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["scene"] == "Scene A")
        .expect("Scene A playlist persisted");
    assert_eq!(
        saved_scene_a["items"],
        json!([id_short, id_long]),
        "persisted playlist items match"
    );

    let saved_settings: Value = fs::read(&settings_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .expect("settings.json must exist on disk");
    assert_eq!(
        saved_settings["version"],
        json!(obs_music_manager::storage::SCHEMA_VERSION)
    );
    assert_eq!(
        saved_settings["settings"]["obs_port"],
        json!(mock.port),
        "settings.json persists the OBS port"
    );
    assert_eq!(saved_settings["settings"]["obs_source_name"], "Scene Music");
    println!(
        "[mvp_flow] persisted library/playlists/settings after {:?}",
        started.elapsed()
    );

    // Dropping the handle ends the engine loop (channel disconnect → shutdown).
    drop(handle);
    println!(
        "[mvp_flow] full local flow finished in {:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// Live YouTube test (network + yt-dlp; ignored by default)
// ---------------------------------------------------------------------------

#[test]
#[ignore = "needs network + yt-dlp: resolves and streams a real YouTube video through the core"]
fn youtube_url_plays_through_core() {
    const YT_URL: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
    let started = Instant::now();

    let root = TempDir::new("youtube");
    let config_dir = root.path().join("config");
    let mock = MockObs::start(&["Scene A", "Scene B", "Scene C"], "Scene B");
    write_test_settings(&config_dir, mock.port);

    let handle = spawn_core_in(config_dir.clone());

    wait_snap(
        &handle,
        "OBS connected to the mock",
        Duration::from_secs(10),
        |s| s.obs.connected && s.obs.scenes.iter().any(|scene| scene == "Scene A"),
    );
    let snap = wait_snap(
        &handle,
        "audio render device ready (VB-Audio CABLE Input)",
        Duration::from_secs(10),
        |s| s.audio.device_ok,
    );
    assert!(
        snap.audio.device_name.to_uppercase().contains("CABLE"),
        "core must have selected the VB-Audio cable render endpoint, got device_name={:?} message={:?}",
        snap.audio.device_name,
        snap.audio.message
    );

    // Resolve the URL into the library (yt-dlp metadata; no network streaming yet).
    handle.send(Command::AddYoutubeUrl(YT_URL.into()));
    let snap = wait_snap(
        &handle,
        "YouTube URL resolved into a library track with a non-empty title",
        Duration::from_secs(35),
        |s| {
            s.library
                .tracks
                .iter()
                .any(|t| t.is_youtube() && !t.title.trim().is_empty())
        },
    );
    let track = snap
        .library
        .tracks
        .iter()
        .find(|t| t.is_youtube() && !t.title.trim().is_empty())
        .cloned()
        .expect("resolved youtube track");
    println!(
        "[yt_flow] resolved id={} title={:?} channel={:?} duration_ms={:?} jobs={:?} after {:?}",
        track.id,
        track.title,
        track.channel,
        track.duration_ms,
        snap.jobs,
        started.elapsed()
    );

    // Scene A's auto-created playlist gets the resolved track.
    let pid = playlist_for_scene(&snap, "Scene A")
        .expect("Scene A auto-created playlist")
        .id;
    handle.send(Command::AddToPlaylist {
        playlist_id: pid,
        track_ids: vec![track.id],
    });
    wait_snap(
        &handle,
        "track added to playlist",
        Duration::from_secs(5),
        |s| {
            s.playlists
                .iter()
                .any(|p| p.id == pid && p.items.contains(&track.id))
        },
    );

    // Switching to Scene A starts the track: play-time yt-dlp resolve (a few
    // seconds) then streaming. State becomes Playing immediately; wait until
    // real decoded frames have been consumed for at least 300 ms.
    mock.set_scene("Scene A");
    let playing = wait_snap(
        &handle,
        "YouTube audio streaming and position advanced by >= 300 ms",
        Duration::from_secs(45),
        |s| {
            s.obs.current_scene.as_deref() == Some("Scene A")
                && s.playback.state == PlayState::Playing
                && s.playback.track_id == Some(track.id)
                && s.playback.position_ms >= 300
        },
    );
    println!(
        "[yt_flow] YouTube track playing at {} ms after {:?}",
        playing.playback.position_ms,
        started.elapsed()
    );

    handle.send(Command::Stop);
    let snap = wait_snap(
        &handle,
        "Stop stops YouTube playback",
        Duration::from_secs(5),
        |s| s.playback.state == PlayState::Stopped && s.playback.track_id.is_none(),
    );
    assert_eq!(snap.playback.playlist_id, Some(pid));
    println!("[yt_flow] finished in {:?}", started.elapsed());
    drop(handle);
}
