//! Tests for the OBS worker.
//!
//! - Pure protocol checks (auth vector, Identify/Request building, parsing).
//! - End-to-end runs of the real worker thread against a scripted mock
//!   obs-websocket server built on `std::net::TcpListener` + `tungstenite::accept`.
//!   No OBS is needed.

use std::collections::HashMap;
use std::net::{Shutdown as TcpShutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use serde_json::{json, Value};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};

use crate::api::AudioRoute;

use super::protocol::{
    self, build_identify, build_request, compute_auth, parse_input_list, parse_message,
    parse_scene_items, parse_scene_names, Incoming,
};
use super::{
    is_plugin_input_kind, spawn, unversioned_input_kind, ObsCommand, ObsConfig, ObsEvent,
    INPUT_KIND_OBS_PLUGIN,
};

// ---------------------------------------------------------------------------
// Protocol unit tests
// ---------------------------------------------------------------------------

/// Official example from protocol.md ("Creating an authentication string").
/// The expected value was computed independently with Python's `hashlib`:
/// `b64(sha256(b64(sha256(password + salt)) + challenge))`.
const PROTOCOL_VECTOR: &str = "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4=";
const PROTOCOL_PASSWORD: &str = "supersecretpassword";
const PROTOCOL_SALT: &str = "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=";
const PROTOCOL_CHALLENGE: &str = "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=";

#[test]
fn auth_matches_the_protocol_doc_vector() {
    assert_eq!(
        compute_auth(PROTOCOL_PASSWORD, PROTOCOL_SALT, PROTOCOL_CHALLENGE),
        PROTOCOL_VECTOR
    );
}

#[test]
fn auth_matches_an_independently_computed_vector() {
    // Python: hashlib-based computation for password "test", salt "c2FsdA==" ("salt"),
    // challenge "Y2hhbGxlbmdl" ("challenge").
    assert_eq!(
        compute_auth("test", "c2FsdA==", "Y2hhbGxlbmdl"),
        "B5QyDSQyytvArqCLgKxIzCFjKl4XtzMWqf4iukYoIO8="
    );
    assert_ne!(
        compute_auth("Test", "c2FsdA==", "Y2hhbGxlbmdl"),
        "B5QyDSQyytvArqCLgKxIzCFjKl4XtzMWqf4iukYoIO8="
    );
    assert_ne!(
        compute_auth("test", "c2FsdA==", "Y2hhbGxlbmdl"),
        compute_auth("test", "c2FsdA==", "Y2hhbGxlbmdl2")
    );
}

#[test]
fn hello_with_authentication_produces_the_right_identify() {
    let hello_text = r#"{"op":0,"d":{"obsStudioVersion":"33.0.3","obsWebSocketVersion":"5.5.0","rpcVersion":1,"authentication":{"challenge":"+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=","salt":"lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI="}}}"#;
    let Incoming::Hello(hello) = parse_message(hello_text).unwrap() else {
        panic!("expected a Hello");
    };
    assert_eq!(hello.obs_web_socket_version, "5.5.0");
    assert_eq!(hello.rpc_version, 1);
    let challenge = hello.authentication.clone().expect("auth challenge");
    assert_eq!(challenge.challenge, PROTOCOL_CHALLENGE);
    assert_eq!(challenge.salt, PROTOCOL_SALT);

    let identify = build_identify(&hello, PROTOCOL_PASSWORD);
    assert_eq!(identify["op"], 1);
    assert_eq!(identify["d"]["rpcVersion"], 1);
    assert_eq!(
        identify["d"]["eventSubscriptions"],
        protocol::EVENT_SUBSCRIPTIONS
    );
    assert_eq!(identify["d"]["authentication"], PROTOCOL_VECTOR);
}

#[test]
fn hello_without_authentication_omits_the_auth_field() {
    let hello_text = r#"{"op":0,"d":{"obsStudioVersion":"33.0.3","obsWebSocketVersion":"5.5.0","rpcVersion":1}}"#;
    let Incoming::Hello(hello) = parse_message(hello_text).unwrap() else {
        panic!("expected a Hello");
    };
    assert!(hello.authentication.is_none());

    let identify = build_identify(&hello, "unused-password");
    assert!(identify["d"].get("authentication").is_none());
    assert_eq!(identify["d"]["rpcVersion"], 1);
    assert_eq!(
        identify["d"]["eventSubscriptions"],
        protocol::EVENT_SUBSCRIPTIONS
    );
}

#[test]
fn event_subscriptions_cover_config_and_scenes_without_high_volume() {
    let mask = protocol::EVENT_SUBSCRIPTIONS;
    assert_eq!(
        mask & (1 << 1),
        1 << 1,
        "Config events (CurrentSceneCollectionChanged)"
    );
    assert_eq!(
        mask & (1 << 2),
        1 << 2,
        "Scenes events (CurrentProgramSceneChanged, SceneListChanged)"
    );
    assert_eq!(mask & 0xFF0000, 0, "high-volume bits must stay off");
}

#[test]
fn parses_request_responses_and_already_exists() {
    let ok = r#"{"op":7,"d":{"requestType":"GetVersion","requestId":"7","requestStatus":{"result":true,"code":100},"responseData":{"obsWebSocketVersion":"5.5.0"}}}"#;
    let Incoming::Response(response) = parse_message(ok).unwrap() else {
        panic!("expected a Response");
    };
    assert_eq!(response.request_type, "GetVersion");
    assert_eq!(response.request_id, "7");
    assert!(response.status.result);
    assert_eq!(response.status.code, protocol::REQUEST_SUCCESS);
    assert_eq!(response.data["obsWebSocketVersion"], "5.5.0");
    assert!(!response.is_already_exists());

    let failed = r#"{"op":7,"d":{"requestType":"CreateInput","requestId":"9","requestStatus":{"result":false,"code":601,"comment":"A source already exists by that input name."}}}"#;
    let Incoming::Response(response) = parse_message(failed).unwrap() else {
        panic!("expected a Response");
    };
    assert!(!response.status.result);
    assert_eq!(response.status.code, protocol::RESOURCE_ALREADY_EXISTS);
    assert!(response.data.is_null(), "responseData is absent");
    assert!(response.is_already_exists());
    assert_eq!(
        response.error_text(),
        "A source already exists by that input name. (code 601)"
    );

    // Only the comment signals it (a different code):
    let commented = r#"{"op":7,"d":{"requestType":"CreateSceneItem","requestId":"10","requestStatus":{"result":false,"code":205,"comment":"Scene item already exists in scene"}}}"#;
    let Incoming::Response(response) = parse_message(commented).unwrap() else {
        panic!("expected a Response");
    };
    assert!(response.is_already_exists());

    // A plain failure is not mistaken for "already exists":
    let other = r#"{"op":7,"d":{"requestType":"CreateInput","requestId":"11","requestStatus":{"result":false,"code":600,"comment":"No source was found."}}}"#;
    let Incoming::Response(response) = parse_message(other).unwrap() else {
        panic!("expected a Response");
    };
    assert!(!response.is_already_exists());
    assert_eq!(response.error_text(), "No source was found. (code 600)");
}

#[test]
fn parses_events_and_identified_variants() {
    let event = r#"{"op":5,"d":{"eventType":"CurrentProgramSceneChanged","eventIntent":4,"eventData":{"sceneName":"Gaming","sceneUuid":"u"}}}"#;
    match parse_message(event).unwrap() {
        Incoming::Event {
            event_type,
            event_data,
        } => {
            assert_eq!(event_type, "CurrentProgramSceneChanged");
            assert_eq!(
                protocol::parse_program_scene_changed(&event_data).as_deref(),
                Some("Gaming")
            );
        }
        other => panic!("expected Event, got {other:?}"),
    }

    let identified = r#"{"op":2,"d":{"negotiatedRpcVersion":1}}"#;
    assert_eq!(
        parse_message(identified).unwrap(),
        Incoming::Identified {
            negotiated_rpc_version: 1
        }
    );

    // Op 2 carrying a failure text instead of a negotiated version:
    let rejected = r#"{"op":2,"d":{"message":"Authentication failed"}}"#;
    match parse_message(rejected).unwrap() {
        Incoming::IdentifyRejected { message } => assert_eq!(message, "Authentication failed"),
        other => panic!("expected IdentifyRejected, got {other:?}"),
    }

    assert!(parse_message("not json").is_err());
    assert!(parse_message(r#"{"d":{}}"#).is_err());
    assert!(parse_message(r#"{"op":5,"d":{"eventData":{}}}"#).is_err());
}

#[test]
fn scene_list_is_reversed_to_ui_order() {
    // obs-websocket returns scenes bottom-up; the UI lists the first scene first.
    let data = json!({
        "currentProgramSceneName": "Scene 1",
        "scenes": [
            { "sceneName": "Scene 3", "sceneIndex": 0 },
            { "sceneName": "Scene 2", "sceneIndex": 1 },
            { "sceneName": "Scene 1", "sceneIndex": 2 },
        ]
    });
    assert_eq!(
        parse_scene_names(&data),
        vec!["Scene 1", "Scene 2", "Scene 3"]
    );
    assert_eq!(
        protocol::parse_current_scene(&data).as_deref(),
        Some("Scene 1")
    );
    // GetCurrentProgramScene response:
    assert_eq!(
        protocol::parse_current_scene(&json!({ "sceneName": "Gaming", "sceneUuid": "u" }))
            .as_deref(),
        Some("Gaming")
    );
    assert!(parse_scene_names(&json!({})).is_empty());
}

#[test]
fn parses_inputs_and_scene_items() {
    let inputs = json!({
        "inputs": [
            { "inputName": "Mic/Aux", "inputKind": "wasapi_input_capture", "unversionedInputKind": "wasapi_input_capture" },
            { "inputName": "Scene Music", "inputKind": "wasapi_input_capture_v2", "unversionedInputKind": "wasapi_input_capture" },
        ]
    });
    let parsed = parse_input_list(&inputs);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].name, "Mic/Aux");
    assert!(parsed[1].is_kind(protocol::INPUT_KIND_WASAPI));
    assert!(!parsed[1].is_kind("ffmpeg_source"));

    let items = json!({
        "sceneItems": [
            { "sourceName": "Display Capture", "sceneItemId": 1 },
            { "sourceName": "Scene Music", "sceneItemId": 2, "sceneItemEnabled": false },
            { "sourceName": "Scene Music", "sceneItemId": 7, "sceneItemEnabled": true },
        ]
    });
    assert_eq!(
        parse_scene_items(&items),
        vec![
            protocol::SceneItemInfo {
                source_name: "Display Capture".into(),
                scene_item_id: 1,
                enabled: true,
            },
            protocol::SceneItemInfo {
                source_name: "Scene Music".into(),
                scene_item_id: 2,
                enabled: false,
            },
            protocol::SceneItemInfo {
                source_name: "Scene Music".into(),
                scene_item_id: 7,
                enabled: true,
            },
        ]
    );
}

#[test]
fn parse_scene_items_defaults_and_malformed_entries() {
    let data = json!({
        "sceneItems": [
            { "sourceName": "No Enabled Field", "sceneItemId": 4 },
            { "sourceName": "Disabled", "sceneItemId": 5, "sceneItemEnabled": false },
            { "sceneItemId": 6, "sceneItemEnabled": true },
            { "sourceName": "No Id", "sceneItemEnabled": true },
            { "sourceName": "String Id", "sceneItemId": "7", "sceneItemEnabled": true },
            { "sceneItemId": 8 },
        ]
    });
    let parsed = parse_scene_items(&data);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].source_name, "No Enabled Field");
    assert_eq!(parsed[0].scene_item_id, 4);
    assert!(
        parsed[0].enabled,
        "missing sceneItemEnabled defaults to true"
    );
    assert_eq!(parsed[1].source_name, "Disabled");
    assert_eq!(parsed[1].scene_item_id, 5);
    assert!(!parsed[1].enabled);

    assert!(parse_scene_items(&json!({})).is_empty());
    assert!(parse_scene_items(&json!({ "sceneItems": "nope" })).is_empty());
}

#[test]
fn build_request_shapes() {
    let without = build_request("GetSceneList", "1", None);
    assert_eq!(without["op"], 6);
    assert_eq!(without["d"]["requestType"], "GetSceneList");
    assert_eq!(without["d"]["requestId"], "1");
    assert!(without["d"].get("requestData").is_none());

    let with = build_request(
        "CreateSceneItem",
        "2",
        Some(
            json!({ "sceneName": "Scene 1", "sourceName": "Scene Music", "sceneItemEnabled": true }),
        ),
    );
    assert_eq!(with["op"], 6);
    assert_eq!(with["d"]["requestData"]["sceneName"], "Scene 1");
    assert_eq!(with["d"]["requestData"]["sceneItemEnabled"], true);
}

#[test]
fn close_codes_map_to_friendly_reasons() {
    assert!(
        protocol::describe_close(4009, "Authentication failed.").contains("Authentication failed")
    );
    assert!(protocol::describe_close(4010, "").contains("RPC version"));
    assert!(protocol::describe_close(4011, "").contains("session invalidated"));
    assert_eq!(
        protocol::describe_close(4006, "bad op"),
        "OBS closed the connection (code 4006: bad op)"
    );
}

// ---------------------------------------------------------------------------
// Mock obs-websocket server
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct MockInput {
    name: String,
    kind: String,
    device_id: Option<String>,
}

#[derive(Default)]
struct MockState {
    /// Connections that completed the WebSocket handshake.
    sessions: u32,
    /// Identify payloads, one per connection that sent one.
    identifies: Vec<Value>,
    /// Every request received, in order.
    requests: Vec<(String, Value)>,
    inputs: Vec<MockInput>,
    /// Scene names in OBS UI order.
    scenes: Vec<String>,
    current_scene: String,
    /// Scene name → source names of its items. Duplicates allowed, like real OBS.
    scene_items: HashMap<String, Vec<String>>,
    /// Scene name → indices (into `scene_items[scene]`) of items OBS reports with
    /// `sceneItemEnabled: false`.
    disabled_items: HashMap<String, Vec<usize>>,
    /// When set, `SetSceneItemEnabled` fails with this code/comment instead of
    /// updating the item state.
    set_scene_item_enabled_error: Option<(i64, String)>,
    monitor_types: HashMap<String, String>,
    /// `GetInputKindList` response (plugin availability); empty unless a test sets it.
    input_kinds: Vec<String>,
    /// When set, `GetInputKindList` fails with this code/comment.
    input_kind_list_error: Option<(i64, String)>,
    /// When set, `CreateInput` fails with this code/comment.
    create_input_error: Option<(i64, String)>,
    /// When set, `SetInputAudioMonitorType` fails with this code/comment.
    monitor_error: Option<(i64, String)>,
    streaming: bool,
    recording: bool,
    /// When set, `GetStreamStatus` fails with this code/comment.
    stream_status_error: Option<(i64, String)>,
    /// When set, `GetRecordStatus` fails with this code/comment.
    record_status_error: Option<(i64, String)>,
    /// When true, `GetRecordStatus` is accepted but never answered (timeout test).
    silent_record_status: bool,
}

impl MockState {
    /// Marks the first item named `source` in `scene` as disabled; returns its
    /// `sceneItemId` (the 1-based index OBS uses).
    fn disable_item(&mut self, scene: &str, source: &str) -> i64 {
        let items = self
            .scene_items
            .get(scene)
            .unwrap_or_else(|| panic!("scene {scene} has no items"));
        let index = items
            .iter()
            .position(|item| item == source)
            .unwrap_or_else(|| panic!("scene {scene} has no item {source}"));
        self.disable_item_at(scene, index);
        index as i64 + 1
    }

    fn disable_item_at(&mut self, scene: &str, index: usize) {
        let disabled = self.disabled_items.entry(scene.to_owned()).or_default();
        if !disabled.contains(&index) {
            disabled.push(index);
        }
    }

    fn item_disabled(&self, scene: &str, index: usize) -> bool {
        self.disabled_items
            .get(scene)
            .is_some_and(|disabled| disabled.contains(&index))
    }
}

fn mock_state(scenes: &[&str], current: &str) -> MockState {
    MockState {
        scenes: scenes.iter().map(|s| s.to_string()).collect(),
        current_scene: current.to_owned(),
        ..MockState::default()
    }
}

/// Server-side actions the test can trigger while the worker is connected.
enum Action {
    ProgramSceneChanged(String),
    ScenesReplaced(Vec<String>),
    SceneCollectionChanged,
    DropConnection,
    Shutdown,
}

struct MockObs {
    port: u16,
    state: Arc<Mutex<MockState>>,
    actions: Sender<Action>,
    thread: Option<JoinHandle<()>>,
}

impl MockObs {
    fn start(password: Option<&str>, state: MockState) -> MockObs {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock OBS listener");
        let port = listener.local_addr().unwrap().port();
        listener
            .set_nonblocking(true)
            .expect("non-blocking listener");
        let state = Arc::new(Mutex::new(state));
        let (tx, rx) = unbounded::<Action>();
        let state_for_thread = Arc::clone(&state);
        let password = password.map(str::to_owned);
        let thread = std::thread::spawn(move || {
            server_thread(listener, password, state_for_thread, rx);
        });
        MockObs {
            port,
            state,
            actions: tx,
            thread: Some(thread),
        }
    }

    fn config(&self, password: &str, source_name: &str, device: Option<&str>) -> ObsConfig {
        ObsConfig {
            host: "127.0.0.1".into(),
            port: self.port,
            password: password.into(),
            source_name: source_name.into(),
            capture_device_id: device.map(str::to_owned),
        }
    }

    fn push(&self, action: Action) {
        let _ = self.actions.send(action);
    }

    fn state(&self) -> MutexGuard<'_, MockState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sessions(&self) -> u32 {
        self.state().sessions
    }
}

impl Drop for MockObs {
    fn drop(&mut self) {
        let _ = self.actions.send(Action::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn server_thread(
    listener: TcpListener,
    password: Option<String>,
    state: Arc<Mutex<MockState>>,
    actions: Receiver<Action>,
) {
    loop {
        // Handle stop / offline state updates.
        while let Ok(action) = actions.try_recv() {
            match action {
                Action::Shutdown => return,
                Action::ProgramSceneChanged(scene) => state.lock().unwrap().current_scene = scene,
                Action::ScenesReplaced(scenes) => state.lock().unwrap().scenes = scenes,
                Action::SceneCollectionChanged | Action::DropConnection => {}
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
                if serve_session(ws, password.as_deref(), &state, &actions) {
                    return; // Shutdown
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
    password: Option<&str>,
    state: &Arc<Mutex<MockState>>,
    actions: &Receiver<Action>,
) -> bool {
    let _ = ws
        .get_mut()
        .set_read_timeout(Some(Duration::from_millis(30)));
    let _ = ws.get_mut().set_write_timeout(Some(Duration::from_secs(2)));

    // 1. Hello (op 0).
    let mut hello = json!({
        "obsStudioVersion": "33.0.3",
        "obsWebSocketVersion": "5.5.0",
        "rpcVersion": 1,
    });
    if password.is_some() {
        hello["authentication"] = json!({
            "challenge": PROTOCOL_CHALLENGE,
            "salt": PROTOCOL_SALT,
        });
    }
    if !send_json(&mut ws, &json!({ "op": 0, "d": hello })) {
        return false;
    }

    // 2. Identify (op 1).
    let identify = match wait_for_identify(&mut ws, actions, Duration::from_secs(3)) {
        Some(identify) => identify,
        None => return false,
    };
    state.lock().unwrap().identifies.push(identify.clone());

    if let Some(password) = password {
        let expected = compute_auth(password, PROTOCOL_SALT, PROTOCOL_CHALLENGE);
        if identify.get("authentication").and_then(Value::as_str) != Some(expected.as_str()) {
            // Like OBS: close with 4009 AuthenticationFailed.
            let _ = ws.close(Some(CloseFrame {
                code: CloseCode::Library(4009),
                reason: "Authentication failed.".into(),
            }));
            let _ = ws.flush();
            return false;
        }
    }

    // 3. Identified (op 2).
    if !send_json(
        &mut ws,
        &json!({ "op": 2, "d": { "negotiatedRpcVersion": 1 } }),
    ) {
        return false;
    }

    // 4. Serve requests and push actions until the session ends.
    loop {
        while let Ok(action) = actions.try_recv() {
            match action {
                Action::Shutdown => return true,
                Action::DropConnection => {
                    let _ = ws.get_mut().shutdown(TcpShutdown::Both);
                    return false;
                }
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
                Action::ScenesReplaced(scenes) => {
                    state.lock().unwrap().scenes = scenes;
                    let event = json!({
                        "op": 5,
                        "d": {
                            "eventType": "SceneListChanged",
                            "eventIntent": 4,
                            "eventData": { "scenes": [] },
                        }
                    });
                    if !send_json(&mut ws, &event) {
                        return false;
                    }
                }
                Action::SceneCollectionChanged => {
                    let event = json!({
                        "op": 5,
                        "d": {
                            "eventType": "CurrentSceneCollectionChanged",
                            "eventIntent": 2,
                            "eventData": { "sceneCollectionName": "Main" },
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

                if request_type == "GetRecordStatus" {
                    let silent = state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .silent_record_status;
                    if silent {
                        continue;
                    }
                }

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
    timeout: Duration,
) -> Option<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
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
                    return Some(value["d"].clone());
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

/// Answers a request the way real OBS does, including its quirks:
/// `GetSceneList` returns scenes bottom-up, `CreateInput` refuses an existing
/// name with code 601, and `CreateSceneItem` does NOT refuse duplicates.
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
            "availableRequests": [
                "GetVersion", "GetSceneList", "GetCurrentProgramScene", "GetInputList",
                "CreateInput", "SetInputSettings", "SetInputAudioMonitorType",
                "CreateSceneItem", "GetSceneItemList"
            ],
            "supportedImageFormats": ["png"],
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
        "GetInputKindList" => {
            if let Some((code, comment)) = st.input_kind_list_error.clone() {
                return MockReply::err(code, &comment);
            }
            MockReply::ok(Some(json!({ "inputKinds": st.input_kinds })))
        }
        "GetStreamStatus" => {
            if let Some((code, comment)) = st.stream_status_error.clone() {
                return MockReply::err(code, &comment);
            }
            MockReply::ok(Some(json!({
                "outputActive": st.streaming,
                "outputReconnecting": false,
                "outputTimecode": "00:00:00.000",
                "outputDuration": 0,
                "outputCongestion": 0.0,
                "outputBytes": 0,
                "outputSkippedFrames": 0,
                "outputTotalFrames": 0,
            })))
        }
        "GetRecordStatus" => {
            if let Some((code, comment)) = st.record_status_error.clone() {
                return MockReply::err(code, &comment);
            }
            MockReply::ok(Some(json!({
                "outputActive": st.recording,
                "outputPaused": false,
                "outputTimecode": "00:00:00.000",
                "outputDuration": 0,
                "outputBytes": 0,
            })))
        }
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
            if let Some((code, comment)) = st.create_input_error.clone() {
                return MockReply::err(code, &comment);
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
            if data.get("overlay").and_then(Value::as_bool) == Some(false) {
                input.device_id = None;
            }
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
            if let Some((code, comment)) = st.monitor_error.clone() {
                return MockReply::err(code, &comment);
            }
            let name = data["inputName"].as_str().unwrap_or("").to_owned();
            if !st.inputs.iter().any(|input| input.name == name) {
                return MockReply::err(600, "No source was found by the name of `inputName`.");
            }
            if let Some(monitor) = data["monitorType"].as_str() {
                st.monitor_types.insert(name, monitor.to_owned());
            }
            MockReply::ok(None)
        }
        "GetSceneItemList" => {
            let scene = data["sceneName"].as_str().unwrap_or("").to_owned();
            if !st.scenes.iter().any(|known| known == &scene) {
                return MockReply::err(600, "The specified scene does not exist.");
            }
            let scene_items = st.scene_items.get(&scene).cloned().unwrap_or_default();
            let disabled = st.disabled_items.get(&scene).cloned().unwrap_or_default();
            let items: Vec<Value> = scene_items
                .iter()
                .enumerate()
                .map(|(index, source)| {
                    let kind = st
                        .inputs
                        .iter()
                        .find(|input| input.name == *source)
                        .map(|input| input.kind.clone())
                        .unwrap_or_else(|| "wasapi_input_capture".to_owned());
                    json!({
                        "inputKind": kind,
                        "isGroup": false,
                        "sceneItemId": index as i64 + 1,
                        "sceneItemIndex": index,
                        "sceneItemEnabled": !disabled.contains(&index),
                        "sceneItemLocked": false,
                        "sourceName": source,
                        "sourceType": "Input",
                        "sourceUuid": format!("uuid-{source}"),
                    })
                })
                .collect();
            MockReply::ok(Some(json!({ "sceneItems": items })))
        }
        "SetSceneItemEnabled" => {
            if let Some((code, comment)) = st.set_scene_item_enabled_error.clone() {
                return MockReply::err(code, &comment);
            }
            let scene = data["sceneName"].as_str().unwrap_or("").to_owned();
            let Some(item_count) = st.scene_items.get(&scene).map(Vec::len) else {
                return MockReply::err(600, "The specified scene does not exist.");
            };
            let Some(item_id) = data.get("sceneItemId").and_then(Value::as_i64) else {
                return MockReply::err(600, "sceneItemId is required.");
            };
            let Some(enabled) = data.get("sceneItemEnabled").and_then(Value::as_bool) else {
                return MockReply::err(600, "sceneItemEnabled is required.");
            };
            let Some(index) = item_id.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
                return MockReply::err(600, "The specified scene item does not exist.");
            };
            if index >= item_count {
                return MockReply::err(600, "The specified scene item does not exist.");
            }
            let disabled = st.disabled_items.entry(scene).or_default();
            if enabled {
                disabled.retain(|&i| i != index);
            } else if !disabled.contains(&index) {
                disabled.push(index);
            }
            MockReply::ok(None)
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
            // Like real OBS: adds the item even if the source is already in the scene.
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
// Event assertions
// ---------------------------------------------------------------------------

struct Events {
    rx: Receiver<ObsEvent>,
}

impl Events {
    fn new(rx: Receiver<ObsEvent>) -> Self {
        Events { rx }
    }

    fn next(&self, timeout: Duration) -> ObsEvent {
        match self.rx.recv_timeout(timeout) {
            Ok(event) => event,
            Err(_) => panic!("timed out after {timeout:?} waiting for an OBS event"),
        }
    }

    /// Next event other than streaming/recording `Activity`, so tests that do not
    /// care about activity polling are not disturbed by the connect-time or periodic
    /// updates.
    fn next_non_activity(&self, timeout: Duration) -> ObsEvent {
        loop {
            match self.next(timeout) {
                ObsEvent::Activity { .. } => continue,
                other => return other,
            }
        }
    }

    fn expect_connected(&self, version: &str) {
        match self.next_non_activity(Duration::from_secs(3)) {
            ObsEvent::Connected { version: got } => assert_eq!(got, version),
            other => panic!("expected Connected, got {other:?}"),
        }
    }

    /// Tolerates extra `Disconnected` events from failed retry attempts.
    fn expect_connected_after_retries(&self, version: &str) {
        loop {
            match self.next_non_activity(Duration::from_secs(3)) {
                ObsEvent::Disconnected { .. } => continue,
                ObsEvent::Connected { version: got } => {
                    assert_eq!(got, version);
                    return;
                }
                other => panic!("expected Connected, got {other:?}"),
            }
        }
    }

    fn expect_scenes(&self, scenes: &[&str], current: Option<&str>) {
        match self.next_non_activity(Duration::from_secs(3)) {
            ObsEvent::Scenes {
                scenes: got,
                current: got_current,
            } => {
                let want: Vec<String> = scenes.iter().map(|s| (*s).to_owned()).collect();
                assert_eq!(got, want);
                assert_eq!(got_current.as_deref(), current);
            }
            other => panic!("expected Scenes, got {other:?}"),
        }
    }

    fn expect_current_scene(&self, scene: &str) {
        match self.next_non_activity(Duration::from_secs(3)) {
            ObsEvent::CurrentScene { scene: got } => assert_eq!(got, scene),
            other => panic!("expected CurrentScene, got {other:?}"),
        }
    }

    fn expect_setup(&self, ok: bool, message: &str) {
        match self.next_non_activity(Duration::from_secs(5)) {
            ObsEvent::SetupResult {
                ok: got_ok,
                message: got_message,
            } => {
                assert_eq!(got_ok, ok, "SetupResult message: {got_message}");
                assert_eq!(got_message, message);
            }
            other => panic!("expected SetupResult, got {other:?}"),
        }
    }

    fn expect_disconnected_containing(&self, needle: &str) {
        match self.next_non_activity(Duration::from_secs(3)) {
            ObsEvent::Disconnected { reason } => {
                assert!(
                    reason.contains(needle),
                    "Disconnected reason {reason:?} does not contain {needle:?}"
                );
            }
            other => panic!("expected Disconnected, got {other:?}"),
        }
    }

    fn expect_activity(&self, streaming: bool, recording: bool) {
        match self.next(Duration::from_secs(3)) {
            ObsEvent::Activity {
                streaming: got_streaming,
                recording: got_recording,
            } => {
                assert_eq!(got_streaming, streaming, "streaming flag");
                assert_eq!(got_recording, recording, "recording flag");
            }
            other => panic!("expected Activity, got {other:?}"),
        }
    }

    fn assert_quiet(&self, wait: Duration) {
        match self.rx.recv_timeout(wait) {
            Err(_) => {}
            Ok(event) => panic!("unexpected OBS event: {event:?}"),
        }
    }
}

fn plugin_state(scenes: &[&str], current: &str) -> MockState {
    let mut state = mock_state(scenes, current);
    state.input_kinds = vec!["wasapi_input_capture".into(), INPUT_KIND_OBS_PLUGIN.into()];
    state
}

fn count_item(items: &Option<&Vec<String>>, name: &str) -> usize {
    items
        .map(|list| list.iter().filter(|item| item.as_str() == name).count())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// End-to-end tests against the mock server
// ---------------------------------------------------------------------------

#[test]
fn auth_connect_events_and_setup_end_to_end() {
    let mock = MockObs::start(
        Some(PROTOCOL_PASSWORD),
        mock_state(&["Scene 1", "Scene 2", "Scene 3", "Scene 4"], "Scene 2"),
    );
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    let device = "{0.0.0.00000000}.{cable-output-endpoint}";
    obs.send(ObsCommand::Connect(mock.config(
        PROTOCOL_PASSWORD,
        "Scene Music",
        Some(device),
    )));

    events.expect_connected("5.5.0");
    events.expect_scenes(
        &["Scene 1", "Scene 2", "Scene 3", "Scene 4"],
        Some("Scene 2"),
    );

    {
        let state = mock.state();
        assert_eq!(state.sessions, 1);
        assert_eq!(state.identifies.len(), 1);
        let identify = &state.identifies[0];
        assert_eq!(identify["rpcVersion"], 1);
        assert_eq!(
            identify["eventSubscriptions"],
            protocol::EVENT_SUBSCRIPTIONS
        );
        assert_eq!(identify["authentication"], PROTOCOL_VECTOR);
    }

    // Program scene changes are forwarded.
    mock.push(Action::ProgramSceneChanged("Scene 3".into()));
    events.expect_current_scene("Scene 3");

    // SceneListChanged → worker re-fetches GetSceneList / GetCurrentProgramScene.
    mock.push(Action::ScenesReplaced(vec![
        "Scene 1".into(),
        "Scene 2".into(),
        "Scene 3".into(),
        "Scene 4".into(),
        "Scene 5".into(),
    ]));
    events.expect_scenes(
        &["Scene 1", "Scene 2", "Scene 3", "Scene 4", "Scene 5"],
        Some("Scene 3"),
    );

    // CurrentSceneCollectionChanged → refetch again.
    mock.push(Action::SceneCollectionChanged);
    events.expect_scenes(
        &["Scene 1", "Scene 2", "Scene 3", "Scene 4", "Scene 5"],
        Some("Scene 3"),
    );

    // Set up the source: created in the current scene with the chosen device.
    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        true,
        "Created 'Scene Music' on the selected capture device; added it to 5 scenes.",
    );
    {
        let state = mock.state();
        let input = state
            .inputs
            .iter()
            .find(|input| input.name == "Scene Music")
            .expect("input created");
        assert_eq!(input.kind, "wasapi_input_capture");
        assert_eq!(input.device_id.as_deref(), Some(device));

        let (_, create_input) = state
            .requests
            .iter()
            .find(|(request_type, _)| request_type == "CreateInput")
            .expect("CreateInput sent");
        assert_eq!(create_input["inputName"], "Scene Music");
        assert_eq!(create_input["inputKind"], "wasapi_input_capture");
        assert_eq!(create_input["sceneName"], "Scene 3");
        assert_eq!(create_input["sceneItemEnabled"], true);
        assert_eq!(create_input["inputSettings"]["device_id"], device);

        // CreateInput already applied device_id, so no extra SetInputSettings is needed.
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "SetInputSettings")
                .count(),
            0,
            "a newly created input gets its device from CreateInput"
        );

        assert_eq!(
            state.monitor_types.get("Scene Music").map(String::as_str),
            Some("OBS_MONITORING_TYPE_NONE")
        );

        // Every scene has the source exactly once (no duplicate on the create scene).
        for scene in &state.scenes {
            let items = state.scene_items.get(scene);
            assert_eq!(
                count_item(&items, "Scene Music"),
                1,
                "scene {scene} should have exactly one 'Scene Music' item: {items:?}"
            );
        }
        let create_item_calls = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "CreateSceneItem")
            .count();
        assert_eq!(
            create_item_calls, 4,
            "one per scene other than the create scene"
        );
    }

    // Running setup again changes nothing: no duplicate items, no duplicate input.
    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        true,
        "Updated 'Scene Music' on the selected capture device; it is already in 5 scenes.",
    );
    {
        let state = mock.state();
        assert_eq!(state.inputs.len(), 1);
        for scene in &state.scenes {
            let items = state.scene_items.get(scene);
            assert_eq!(
                count_item(&items, "Scene Music"),
                1,
                "scene {scene} after second setup: {items:?}"
            );
        }
        let create_item_calls = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "CreateSceneItem")
            .count();
        assert_eq!(
            create_item_calls, 4,
            "second setup must not call CreateSceneItem"
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn connect_without_auth_and_setup_without_a_device() {
    let mock = MockObs::start(None, mock_state(&["Scene 1", "Scene 2"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config(
        "ignored-password",
        "Scene Music",
        None,
    )));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));
    {
        let state = mock.state();
        assert!(
            state.identifies[0].get("authentication").is_none(),
            "Identify must not carry authentication when Hello has none"
        );
    }

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        true,
        "Created 'Scene Music'; added it to 2 scenes; select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet.",
    );
    {
        let state = mock.state();
        assert!(
            state
                .requests
                .iter()
                .all(|(request_type, _)| request_type != "SetInputSettings"),
            "no device to select: SetInputSettings must not be sent"
        );
        let (_, create_input) = state
            .requests
            .iter()
            .find(|(request_type, _)| request_type == "CreateInput")
            .expect("CreateInput sent");
        assert!(create_input.get("inputSettings").is_none());
        assert_eq!(create_input["sceneName"], "Scene 1");
        assert_eq!(
            state.monitor_types.get("Scene Music").map(String::as_str),
            Some("OBS_MONITORING_TYPE_NONE")
        );
        for scene in &state.scenes {
            let items = state.scene_items.get(scene);
            assert_eq!(
                count_item(&items, "Scene Music"),
                1,
                "scene {scene}: {items:?}"
            );
        }
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn setup_reports_an_unrelated_input_with_the_same_name() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "ffmpeg_source".into(),
        device_id: None,
    });
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config(
        "",
        "Scene Music",
        Some("dev"),
    )));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    match events.next_non_activity(Duration::from_secs(3)) {
        ObsEvent::SetupResult { ok, message } => {
            assert!(!ok, "setup must fail for an unrelated input");
            assert!(
                message.contains("not an Audio Input Capture"),
                "message: {message}"
            );
            assert!(message.contains("ffmpeg_source"), "message: {message}");
        }
        other => panic!("expected SetupResult, got {other:?}"),
    }
    {
        let state = mock.state();
        assert!(
            state
                .requests
                .iter()
                .all(|(request_type, _)| request_type != "CreateInput"
                    && request_type != "SetInputSettings"
                    && request_type != "CreateSceneItem"),
            "nothing may be changed on a name collision: {:?}",
            state.requests
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn setup_updates_device_and_adds_only_missing_scene_items() {
    let mut state = mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("old-device".into()),
    });
    state.scene_items.insert(
        "Scene 1".into(),
        vec!["Display Capture".into(), "Scene Music".into()],
    );
    state
        .scene_items
        .insert("Scene 3".into(), vec!["Scene Music".into()]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config(
        "",
        "Scene Music",
        Some("new-device"),
    )));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        true,
        "Updated 'Scene Music' on the selected capture device; added it to 1 more scene (now in all 3).",
    );
    {
        let state = mock.state();
        let input = state
            .inputs
            .iter()
            .find(|input| input.name == "Scene Music")
            .unwrap();
        assert_eq!(input.device_id.as_deref(), Some("new-device"));
        assert_eq!(
            state.scene_items["Scene 2"],
            vec!["Scene Music".to_string()]
        );
        assert_eq!(
            count_item(&state.scene_items.get("Scene 1"), "Scene Music"),
            1
        );
        assert_eq!(
            count_item(&state.scene_items.get("Scene 3"), "Scene Music"),
            1
        );
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "CreateInput")
                .count(),
            0,
            "existing input must not be created again"
        );
        let create_items: Vec<_> = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "CreateSceneItem")
            .collect();
        assert_eq!(create_items.len(), 1);
        assert_eq!(create_items[0].1["sceneName"], "Scene 2");
        assert_eq!(create_items[0].1["sourceName"], "Scene Music");
        assert_eq!(create_items[0].1["sceneItemEnabled"], true);
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn setup_reenables_a_disabled_existing_scene_item() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("dev".into()),
    });
    state.scene_items.insert(
        "Scene 1".into(),
        vec!["Display Capture".into(), "Scene Music".into()],
    );
    state
        .scene_items
        .insert("Scene 2".into(), vec!["Scene Music".into()]);
    let disabled_id = state.disable_item("Scene 1", "Scene Music");
    assert_eq!(disabled_id, 2);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        true,
        "'Scene Music' already exists; it is already in 2 scenes; re-enabled it in 1 scene; select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet.",
    );
    {
        let state = mock.state();
        assert!(
            !state.item_disabled("Scene 1", 1),
            "the disabled Scene Music item must be enabled again"
        );
        for scene in ["Scene 1", "Scene 2"] {
            assert_eq!(
                count_item(&state.scene_items.get(scene), "Scene Music"),
                1,
                "scene {scene} should still have exactly one Scene Music item"
            );
        }
        let enables: Vec<_> = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "SetSceneItemEnabled")
            .collect();
        assert_eq!(enables.len(), 1);
        assert_eq!(enables[0].1["sceneName"], "Scene 1");
        assert_eq!(enables[0].1["sceneItemId"], disabled_id);
        assert_eq!(enables[0].1["sceneItemEnabled"], true);
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "CreateSceneItem"
                    || request_type == "CreateInput")
                .count(),
            0,
            "re-enabling must not recreate the input or add duplicate scene items"
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn setup_reenables_every_disabled_copy_in_a_scene() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("dev".into()),
    });
    state.scene_items.insert(
        "Scene 1".into(),
        vec!["Scene Music".into(), "Scene Music".into()],
    );
    state.disable_item_at("Scene 1", 0);
    state.disable_item_at("Scene 1", 1);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        true,
        "'Scene Music' already exists; it is already in 1 scene; re-enabled it in 1 scene; select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet.",
    );
    {
        let state = mock.state();
        assert!(!state.item_disabled("Scene 1", 0));
        assert!(!state.item_disabled("Scene 1", 1));
        let enables: Vec<_> = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "SetSceneItemEnabled")
            .collect();
        assert_eq!(enables.len(), 2, "every disabled copy must be enabled");
        assert_eq!(enables[0].1["sceneItemId"], 1);
        assert_eq!(enables[1].1["sceneItemId"], 2);
        assert!(enables
            .iter()
            .all(|(_, data)| data["sceneName"] == "Scene 1" && data["sceneItemEnabled"] == true));
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn setup_reports_a_reenable_failure_as_not_ok() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("dev".into()),
    });
    state
        .scene_items
        .insert("Scene 1".into(), vec!["Scene Music".into()]);
    state.disable_item_at("Scene 1", 0);
    state.set_scene_item_enabled_error = Some((608, "scene item is locked".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        false,
        "'Scene Music' already exists; it is in 1 of 1 scenes; could not re-enable it in 1 scene: Scene 1 (scene item is locked (code 608)); select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet.",
    );
    {
        let state = mock.state();
        assert!(
            state.item_disabled("Scene 1", 0),
            "the failed enable must leave the mock item disabled"
        );
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "SetSceneItemEnabled")
                .count(),
            1
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn reconnects_after_the_connection_drops() {
    let mock = MockObs::start(None, mock_state(&["Scene 1", "Scene 2"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));
    assert_eq!(mock.sessions(), 1);

    // OBS goes away (socket closed without a close handshake).
    mock.push(Action::DropConnection);
    events.expect_disconnected_containing("closed");

    // The worker retries on its own and the same listener accepts again.
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));
    assert_eq!(mock.sessions(), 2);

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn setup_while_disconnected_and_new_connect_interrupts_backoff() {
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    // Idle: no Connect sent yet.
    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(false, "Not connected to OBS");

    // A port with nothing listening on it.
    let dead_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let bad_config = ObsConfig {
        host: "127.0.0.1".into(),
        port: dead_port,
        password: String::new(),
        source_name: "Scene Music".into(),
        capture_device_id: None,
    };
    let mock = MockObs::start(None, mock_state(&["Scene 1"], "Scene 1"));

    obs.send(ObsCommand::Connect(bad_config));
    match events.next(Duration::from_secs(3)) {
        ObsEvent::Disconnected { reason } => {
            assert!(
                reason.contains("Could not connect to OBS"),
                "reason: {reason}"
            );
            assert!(reason.contains(&dead_port.to_string()), "reason: {reason}");
        }
        other => panic!("expected Disconnected, got {other:?}"),
    }

    // Still inside the 0.5 s backoff: SetupSource reports "Not connected".
    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(false, "Not connected to OBS");

    // A new Connect must be acted on at once instead of waiting out the backoff.
    let sent_at = Instant::now();
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected_after_retries("5.5.0");
    let elapsed = sent_at.elapsed();
    assert!(
        elapsed < Duration::from_millis(400),
        "new Connect waited for the backoff ({elapsed:?})"
    );
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    // Disconnect emits Disconnected, stops retrying and returns to idle.
    obs.send(ObsCommand::Disconnect);
    events.expect_disconnected_containing("Disconnected from OBS");
    let sessions_after_disconnect = mock.sessions();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        mock.sessions(),
        sessions_after_disconnect,
        "worker must not reconnect after Disconnect"
    );
    events.assert_quiet(Duration::from_millis(100));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(false, "Not connected to OBS");

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn wrong_password_reports_authentication_failed_without_leaking_it() {
    let mock = MockObs::start(Some("right-password"), mock_state(&["Scene 1"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config(
        "wrong-password",
        "Scene Music",
        None,
    )));
    match events.next(Duration::from_secs(3)) {
        ObsEvent::Disconnected { reason } => {
            assert!(reason.contains("Authentication failed"), "reason: {reason}");
            assert!(
                !reason.contains("wrong-password"),
                "password must never leak into events: {reason}"
            );
        }
        other => panic!("expected Disconnected, got {other:?}"),
    }
    {
        let state = mock.state();
        assert_eq!(state.identifies.len(), 1);
        assert_ne!(
            state.identifies[0]["authentication"],
            compute_auth("right-password", PROTOCOL_SALT, PROTOCOL_CHALLENGE)
        );
        assert!(
            state.requests.is_empty(),
            "no request may be sent before Identified"
        );
    }

    obs.send(ObsCommand::Disconnect);
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn missing_password_is_reported_before_identify() {
    let mock = MockObs::start(Some("right-password"), mock_state(&["Scene 1"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    match events.next(Duration::from_secs(3)) {
        ObsEvent::Disconnected { reason } => {
            assert!(
                reason.contains("requires a WebSocket password"),
                "reason: {reason}"
            );
        }
        other => panic!("expected Disconnected, got {other:?}"),
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        mock.state().identifies.is_empty(),
        "no Identify may be sent without a password when OBS asks for one"
    );

    obs.send(ObsCommand::Disconnect);
    obs.send(ObsCommand::Shutdown);
}

// ---------------------------------------------------------------------------
// Plugin-kind helpers and plugin-route setup
// ---------------------------------------------------------------------------

#[test]
fn plugin_input_kind_accepts_version_suffixes() {
    assert_eq!(
        unversioned_input_kind("obs_music_manager_source_v2"),
        "obs_music_manager_source"
    );
    assert_eq!(
        unversioned_input_kind("obs_music_manager_source_v12"),
        "obs_music_manager_source"
    );
    assert_eq!(
        unversioned_input_kind("obs_music_manager_source"),
        "obs_music_manager_source"
    );
    assert_eq!(
        unversioned_input_kind("obs_music_manager_source_v"),
        "obs_music_manager_source_v"
    );
    assert_eq!(
        unversioned_input_kind("obs_music_manager_source_v2b"),
        "obs_music_manager_source_v2b"
    );
    assert_eq!(
        unversioned_input_kind("wasapi_input_capture_v2"),
        "wasapi_input_capture"
    );

    assert!(is_plugin_input_kind("obs_music_manager_source"));
    assert!(is_plugin_input_kind("obs_music_manager_source_v2"));
    assert!(!is_plugin_input_kind("obs_music_manager_source_v"));
    assert!(!is_plugin_input_kind("obs_music_manager_source_extra"));
    assert!(!is_plugin_input_kind("wasapi_input_capture"));
}

const PLUGIN_MISSING_MESSAGE: &str = "OBS does not list the Obs Music Manager source plugin. Install/update the bundled plugin (Settings → OBS) or copy obs-music-manager.dll for OBS 33+ to C:\\ProgramData\\obs-studio\\plugins\\obs-music-manager\\ (portable: <OBS folder>\\plugins\\obs-music-manager\\) and restart OBS.";

#[test]
fn plugin_setup_reports_missing_plugin_without_touching_obs() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.input_kinds = vec!["wasapi_input_capture".into()];
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_setup(false, PLUGIN_MISSING_MESSAGE);
    {
        let state = mock.state();
        assert!(state.inputs.is_empty(), "no input may be created");
        assert!(state.scene_items.is_empty(), "no scene item may be added");
        assert!(
            state.requests.iter().all(|(request_type, _)| !matches!(
                request_type.as_str(),
                "CreateInput"
                    | "CreateSceneItem"
                    | "SetSceneItemEnabled"
                    | "SetInputSettings"
                    | "SetInputAudioMonitorType"
                    | "SetInputAudioMonitorEnabled"
                    | "GetInputList"
            )),
            "missing plugin must modify nothing: {:?}",
            state.requests
        );
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "GetInputKindList")
                .count(),
            1
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_setup_creates_derived_name_and_leaves_cable_untouched() {
    let mut state = plugin_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 2");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("cable-device".into()),
    });
    state
        .scene_items
        .insert("Scene 1".into(), vec!["Scene Music".into()]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config(
        "",
        "Scene Music",
        Some("cable-device"),
    )));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 2"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_setup(
        true,
        "Created plugin source 'Scene Music (Direct)'; added it to 3 scenes; the VB-Cable source 'Scene Music' is left in place.",
    );
    {
        let state = mock.state();
        let plugin = state
            .inputs
            .iter()
            .find(|input| input.name == "Scene Music (Direct)")
            .expect("plugin input created");
        assert_eq!(plugin.kind, INPUT_KIND_OBS_PLUGIN);
        assert_eq!(plugin.device_id, None);

        let cable = state
            .inputs
            .iter()
            .find(|input| input.name == "Scene Music")
            .expect("cable input kept");
        assert_eq!(cable.kind, "wasapi_input_capture");
        assert_eq!(cable.device_id.as_deref(), Some("cable-device"));

        let (_, create_input) = state
            .requests
            .iter()
            .find(|(request_type, _)| request_type == "CreateInput")
            .expect("CreateInput sent");
        assert_eq!(create_input["inputName"], "Scene Music (Direct)");
        assert_eq!(create_input["inputKind"], INPUT_KIND_OBS_PLUGIN);
        assert_eq!(create_input["sceneName"], "Scene 2");
        assert_eq!(create_input["sceneItemEnabled"], true);
        assert!(
            create_input.get("inputSettings").is_none(),
            "plugin input has no inputSettings"
        );
        assert!(
            state
                .requests
                .iter()
                .all(|(request_type, _)| request_type != "SetInputSettings"),
            "plugin setup must not call SetInputSettings: {:?}",
            state.requests
        );
        assert_eq!(
            state
                .monitor_types
                .get("Scene Music (Direct)")
                .map(String::as_str),
            Some("OBS_MONITORING_TYPE_NONE")
        );
        for scene in ["Scene 1", "Scene 2", "Scene 3"] {
            assert_eq!(
                count_item(&state.scene_items.get(scene), "Scene Music (Direct)"),
                1,
                "scene {scene} should have exactly one plugin source item"
            );
        }
        // The cable input's scene items are untouched: still only in Scene 1.
        assert_eq!(
            count_item(&state.scene_items.get("Scene 1"), "Scene Music"),
            1
        );
        assert_eq!(
            count_item(&state.scene_items.get("Scene 2"), "Scene Music"),
            0
        );
        assert_eq!(
            count_item(&state.scene_items.get("Scene 3"), "Scene Music"),
            0
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_setup_reuses_exact_derived_name_over_other_plugin_inputs() {
    let mut state = plugin_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "AAA Plugin".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state
        .scene_items
        .insert("Scene 1".into(), vec!["Scene Music (Direct)".into()]);
    state
        .scene_items
        .insert("Scene 2".into(), vec!["Scene Music (Direct)".into()]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_setup(
        true,
        "Plugin source 'Scene Music (Direct)' already exists; it is already in 2 scenes; the VB-Cable source 'Scene Music' is left in place.",
    );
    {
        let state = mock.state();
        assert!(
            state
                .requests
                .iter()
                .all(|(request_type, _)| request_type != "CreateInput"
                    && request_type != "CreateSceneItem"),
            "existing plugin source must be reused: {:?}",
            state.requests
        );
        assert_eq!(
            state
                .monitor_types
                .get("Scene Music (Direct)")
                .map(String::as_str),
            Some("OBS_MONITORING_TYPE_NONE")
        );
        for scene in ["Scene 1", "Scene 2"] {
            assert_eq!(
                count_item(&state.scene_items.get(scene), "AAA Plugin"),
                0,
                "the exact derived name wins over alphabetical order"
            );
        }
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_setup_reuses_first_sorted_plugin_input_and_accepts_v2_kind() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 2");
    state.input_kinds = vec!["obs_music_manager_source_v2".into()];
    state.inputs.push(MockInput {
        name: "Zeta Direct".into(),
        kind: "obs_music_manager_source_v2".into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Alpha Direct".into(),
        kind: "obs_music_manager_source_v2".into(),
        device_id: None,
    });
    state
        .scene_items
        .insert("Scene 1".into(), vec!["Alpha Direct".into()]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 2"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_setup(
        true,
        "Plugin source 'Alpha Direct' already exists; added it to 1 more scene (now in all 2); the VB-Cable source 'Scene Music' is left in place.",
    );
    {
        let state = mock.state();
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "CreateInput")
                .count(),
            0,
            "existing plugin input must be reused"
        );
        let create_items: Vec<_> = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "CreateSceneItem")
            .collect();
        assert_eq!(create_items.len(), 1);
        assert_eq!(create_items[0].1["sceneName"], "Scene 2");
        assert_eq!(create_items[0].1["sourceName"], "Alpha Direct");
        assert_eq!(create_items[0].1["sceneItemEnabled"], true);
        assert_eq!(
            count_item(&state.scene_items.get("Scene 2"), "Alpha Direct"),
            1
        );
        assert_eq!(
            count_item(&state.scene_items.get("Scene 1"), "Zeta Direct"),
            0
        );
        assert_eq!(
            count_item(&state.scene_items.get("Scene 2"), "Zeta Direct"),
            0
        );
        assert_eq!(
            state.monitor_types.get("Alpha Direct").map(String::as_str),
            Some("OBS_MONITORING_TYPE_NONE")
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_setup_reports_derived_name_collision_with_wrong_kind() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: "ffmpeg_source".into(),
        device_id: None,
    });
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    match events.next_non_activity(Duration::from_secs(3)) {
        ObsEvent::SetupResult { ok, message } => {
            assert!(!ok, "setup must fail for a wrong-kind derived name");
            assert!(
                message.contains("not an Obs Music Manager direct source"),
                "message: {message}"
            );
            assert!(
                message.contains("Scene Music (Direct)"),
                "message: {message}"
            );
            assert!(message.contains("ffmpeg_source"), "message: {message}");
        }
        other => panic!("expected SetupResult, got {other:?}"),
    }
    {
        let state = mock.state();
        assert!(
            state.requests.iter().all(|(request_type, _)| !matches!(
                request_type.as_str(),
                "CreateInput"
                    | "CreateSceneItem"
                    | "SetSceneItemEnabled"
                    | "SetInputSettings"
                    | "SetInputAudioMonitorType"
                    | "SetInputAudioMonitorEnabled"
            )),
            "wrong-kind collision must modify nothing: {:?}",
            state.requests
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_setup_reenables_disabled_scene_item() {
    let mut state = plugin_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.scene_items.insert(
        "Scene 1".into(),
        vec!["Display Capture".into(), "Scene Music (Direct)".into()],
    );
    state
        .scene_items
        .insert("Scene 2".into(), vec!["Scene Music (Direct)".into()]);
    let disabled_id = state.disable_item("Scene 1", "Scene Music (Direct)");
    assert_eq!(disabled_id, 2);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_setup(
        true,
        "Plugin source 'Scene Music (Direct)' already exists; it is already in 2 scenes; re-enabled it in 1 scene; the VB-Cable source 'Scene Music' is left in place.",
    );
    {
        let state = mock.state();
        assert!(
            !state.item_disabled("Scene 1", 1),
            "the disabled plugin source item must be enabled again"
        );
        let enables: Vec<_> = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "SetSceneItemEnabled")
            .collect();
        assert_eq!(enables.len(), 1);
        assert_eq!(enables[0].1["sceneName"], "Scene 1");
        assert_eq!(enables[0].1["sceneItemId"], disabled_id);
        assert_eq!(enables[0].1["sceneItemEnabled"], true);
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "CreateInput"
                    || request_type == "CreateSceneItem")
                .count(),
            0
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_setup_monitor_failure_still_succeeds() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state
        .scene_items
        .insert("Scene 1".into(), vec!["Scene Music (Direct)".into()]);
    state.monitor_error = Some((608, "monitor type not supported".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_setup(
        true,
        "Plugin source 'Scene Music (Direct)' already exists; it is already in 1 scene; the VB-Cable source 'Scene Music' is left in place.",
    );
    {
        let state = mock.state();
        assert!(
            state.requests.iter().any(|(request_type, data)| {
                request_type == "SetInputAudioMonitorType"
                    && data["inputName"] == "Scene Music (Direct)"
                    && data["monitorType"] == protocol::MONITOR_NONE
            }),
            "monitor NONE must be attempted: {:?}",
            state.requests
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_setup_falls_back_to_create_input_when_kind_list_is_unsupported() {
    let mut state = plugin_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.input_kinds.clear();
    state.input_kind_list_error = Some((
        204,
        "Your request type 'GetInputKindList' is not supported.".into(),
    ));
    state.create_input_error = Some((604, "The input kind is not valid.".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    match events.next_non_activity(Duration::from_secs(3)) {
        ObsEvent::SetupResult { ok, message } => {
            assert!(!ok, "CreateInput failure must be surfaced");
            assert!(
                message.contains("Could not create 'Scene Music (Direct)' in OBS"),
                "message: {message}"
            );
            assert!(
                message.contains("The input kind is not valid."),
                "message: {message}"
            );
        }
        other => panic!("expected SetupResult, got {other:?}"),
    }
    {
        let state = mock.state();
        let creates: Vec<_> = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "CreateInput")
            .collect();
        assert_eq!(creates.len(), 1);
        assert_eq!(creates[0].1["inputKind"], INPUT_KIND_OBS_PLUGIN);
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "CreateSceneItem")
                .count(),
            0,
            "failed CreateInput must not add scene items"
        );
    }

    // Server accepts the plugin kind now: the fallback creates the source.
    mock.state().create_input_error = None;
    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_setup(
        true,
        "Created plugin source 'Scene Music (Direct)'; added it to 2 scenes; the VB-Cable source 'Scene Music' is left in place.",
    );
    {
        let state = mock.state();
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "CreateInput")
                .count(),
            2
        );
    }

    obs.send(ObsCommand::Shutdown);
}

// ---------------------------------------------------------------------------
// Streaming/recording activity polls
// ---------------------------------------------------------------------------

#[test]
fn activity_first_event_reports_active_obs_on_connect() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.streaming = true;
    state.recording = false;
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    // Event order on connect: Activity (real query result) -> Connected -> Scenes.
    // `expect_activity` reads the very next event, so this also asserts that
    // Connected cannot arrive before the real activity state.
    events.expect_activity(true, false);
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    {
        let state = mock.state();
        assert!(
            state
                .requests
                .iter()
                .any(|(request_type, _)| request_type == "GetStreamStatus"),
            "activity must be queried during connect: {:?}",
            state.requests
        );
        assert!(state
            .requests
            .iter()
            .any(|(request_type, _)| request_type == "GetRecordStatus"));
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn activity_reports_stream_and_record_changes() {
    let mock = MockObs::start(None, mock_state(&["Scene 1"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_activity(false, false);
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    mock.state().streaming = true;
    events.expect_activity(true, false);
    mock.state().recording = true;
    events.expect_activity(true, true);
    mock.state().streaming = false;
    events.expect_activity(false, true);

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn activity_failed_and_timed_out_polls_retain_last_known_state() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.streaming = true;
    state.recording = true;
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_activity(true, true);
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    // One poll fails generically, the other times out. Neither may report the live
    // OBS as idle.
    {
        let mut state = mock.state();
        state.stream_status_error = Some((500, "temporary failure".into()));
        state.silent_record_status = true;
    }
    std::thread::sleep(Duration::from_millis(800));
    events.assert_quiet(Duration::from_millis(100));

    // Once status polls succeed again, a real idle state is reported.
    {
        let mut state = mock.state();
        state.stream_status_error = None;
        state.silent_record_status = false;
        state.streaming = false;
        state.recording = false;
    }
    events.expect_activity(false, false);

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn unsupported_activity_requests_do_not_break_the_session() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.stream_status_error = Some((
        204,
        "Your request type 'GetStreamStatus' is not supported.".into(),
    ));
    state.record_status_error = Some((105, "internal error".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_activity(false, false);
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    // Unsupported requests are not repeated after the first refusal; the session
    // stays alive and keeps handling scene events and commands.
    std::thread::sleep(Duration::from_millis(700));
    {
        let state = mock.state();
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "GetStreamStatus")
                .count(),
            1,
            "an unsupported status request must not be polled again"
        );
        assert!(state
            .requests
            .iter()
            .any(|(request_type, _)| request_type == "GetRecordStatus"));
    }
    mock.push(Action::ProgramSceneChanged("Scene 2".into()));
    events.expect_current_scene("Scene 2");

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    events.expect_setup(
        true,
        "Created 'Scene Music'; added it to 2 scenes; select \"CABLE Output\" as the device for 'Scene Music' in OBS (Source Properties) if it is not set yet.",
    );

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn activity_timeout_keeps_the_session_responsive() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.silent_record_status = true;
    state.streaming = true;
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    // `GetRecordStatus` never answers; the short poll timeout keeps recording
    // inactive without losing the real stream flag or stalling startup.
    events.expect_activity(true, false);
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    let sent_at = Instant::now();
    mock.push(Action::ProgramSceneChanged("Scene 2".into()));
    events.expect_current_scene("Scene 2");
    assert!(
        sent_at.elapsed() < Duration::from_millis(500),
        "a timed-out status poll stalled scene events ({:?})",
        sent_at.elapsed()
    );

    obs.send(ObsCommand::Shutdown);
}
