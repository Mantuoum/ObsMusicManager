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
    is_plugin_input_kind, spawn, unversioned_input_kind, CleanupSource, ObsCommand, ObsConfig,
    ObsEvent, INPUT_KIND_OBS_PLUGIN,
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

/// One scene item with a stable id (like OBS: ids never renumber after another
/// item is removed). Duplicates of the same source are separate items.
#[derive(Clone, Debug)]
struct MockSceneItem {
    id: i64,
    source: String,
    enabled: bool,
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
    /// Scene name → scene items with stable ids. Duplicates allowed, like real OBS.
    scene_items: HashMap<String, Vec<MockSceneItem>>,
    /// Next stable `sceneItemId` handed out.
    next_scene_item_id: i64,
    /// Injected `GetInputList` failure on the Nth call (1-based, counting all calls
    /// in this mock instance): `(call, code, comment)`.
    input_list_error_on_call: Option<(usize, i64, String)>,
    /// When set, `SetSceneItemEnabled` fails with this code/comment instead of
    /// updating the item state.
    set_scene_item_enabled_error: Option<(i64, String)>,
    /// Per-scene failure injected for `RemoveSceneItem` (code/comment).
    remove_scene_item_errors: HashMap<String, (i64, String)>,
    /// Per-scene failure injected for `GetSceneItemList` (code/comment).
    scene_item_list_errors: HashMap<String, (i64, String)>,
    /// Request types that are recorded but never answered, so a test can queue
    /// commands behind a request that stays in flight.
    silent_requests: Vec<String>,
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
    /// One-shot server-side response delay: the next request with this type sleeps
    /// for the given milliseconds before the reply is sent (keeps a request in flight
    /// while the worker queues following commands as deferred).
    slow_request_once: Option<(String, u64)>,
}

impl MockState {
    /// Adds an item with a fresh stable id to `scene`; returns its id.
    fn add_scene_item(&mut self, scene: &str, source: &str) -> i64 {
        self.next_scene_item_id += 1;
        let id = self.next_scene_item_id;
        self.scene_items
            .entry(scene.to_owned())
            .or_default()
            .push(MockSceneItem {
                id,
                source: source.to_owned(),
                enabled: true,
            });
        id
    }

    /// Replaces a scene's items with fresh stable ids (all enabled).
    fn insert_scene_items(&mut self, scene: &str, sources: &[&str]) {
        self.scene_items.remove(scene);
        for source in sources {
            self.add_scene_item(scene, source);
        }
    }

    /// Source names in the scene, in OBS item order.
    fn scene_sources(&self, scene: &str) -> Vec<String> {
        self.scene_items
            .get(scene)
            .map(|items| items.iter().map(|item| item.source.clone()).collect())
            .unwrap_or_default()
    }

    fn count_source(&self, scene: &str, source: &str) -> usize {
        self.scene_items
            .get(scene)
            .map(|items| items.iter().filter(|item| item.source == source).count())
            .unwrap_or(0)
    }

    fn item_id(&self, scene: &str, source: &str) -> i64 {
        self.scene_items
            .get(scene)
            .and_then(|items| items.iter().find(|item| item.source == source))
            .map(|item| item.id)
            .unwrap_or_else(|| panic!("scene {scene} has no item {source}"))
    }

    /// Marks the first item named `source` in `scene` as disabled; returns its
    /// stable `sceneItemId`.
    fn disable_item(&mut self, scene: &str, source: &str) -> i64 {
        let id = self.item_id(scene, source);
        self.set_item_enabled(scene, id, false);
        id
    }

    /// Disables the item at `index` in `scene`; returns its stable id.
    fn disable_item_at(&mut self, scene: &str, index: usize) -> i64 {
        let id = self
            .scene_items
            .get(scene)
            .and_then(|items| items.get(index))
            .unwrap_or_else(|| panic!("scene {scene} has no item at index {index}"))
            .id;
        self.set_item_enabled(scene, id, false);
        id
    }

    fn set_item_enabled(&mut self, scene: &str, id: i64, enabled: bool) {
        if let Some(item) = self
            .scene_items
            .get_mut(scene)
            .and_then(|items| items.iter_mut().find(|item| item.id == id))
        {
            item.enabled = enabled;
        }
    }

    fn item_disabled(&self, scene: &str, id: i64) -> bool {
        self.scene_items
            .get(scene)
            .and_then(|items| items.iter().find(|item| item.id == id))
            .map(|item| !item.enabled)
            .unwrap_or(true)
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
                let silent = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .silent_requests
                    .iter()
                    .any(|kind| kind == &request_type);
                if silent {
                    continue;
                }

                let delay = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if st
                        .slow_request_once
                        .as_ref()
                        .is_some_and(|(kind, _)| kind == &request_type)
                    {
                        st.slow_request_once.take().map(|(_, ms)| ms)
                    } else {
                        None
                    }
                };
                if let Some(ms) = delay {
                    std::thread::sleep(Duration::from_millis(ms));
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
                "CreateSceneItem", "RemoveSceneItem", "GetSceneItemList"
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
            let call = st
                .requests
                .iter()
                .filter(|(kind, _)| kind == "GetInputList")
                .count();
            if let Some((at, code, comment)) = st.input_list_error_on_call.clone() {
                if call == at {
                    return MockReply::err(code, &comment);
                }
            }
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
            let scene_item_id = st.add_scene_item(&scene, &name);
            MockReply::ok(Some(
                json!({ "inputUuid": "input-uuid", "sceneItemId": scene_item_id }),
            ))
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
            if let Some((code, comment)) = st.scene_item_list_errors.get(&scene).cloned() {
                return MockReply::err(code, &comment);
            }
            let scene_items = st.scene_items.get(&scene).cloned().unwrap_or_default();
            let items: Vec<Value> = scene_items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let kind = st
                        .inputs
                        .iter()
                        .find(|input| input.name == item.source)
                        .map(|input| input.kind.clone())
                        .unwrap_or_else(|| "wasapi_input_capture".to_owned());
                    json!({
                        "inputKind": kind,
                        "isGroup": false,
                        "sceneItemId": item.id,
                        "sceneItemIndex": index,
                        "sceneItemEnabled": item.enabled,
                        "sceneItemLocked": false,
                        "sourceName": item.source,
                        "sourceType": "Input",
                        "sourceUuid": format!("uuid-{}", item.source),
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
            if !st.scene_items.contains_key(&scene) {
                return MockReply::err(600, "The specified scene does not exist.");
            }
            let Some(item_id) = data.get("sceneItemId").and_then(Value::as_i64) else {
                return MockReply::err(600, "sceneItemId is required.");
            };
            let Some(enabled) = data.get("sceneItemEnabled").and_then(Value::as_bool) else {
                return MockReply::err(600, "sceneItemEnabled is required.");
            };
            let Some(item) = st
                .scene_items
                .get_mut(&scene)
                .and_then(|items| items.iter_mut().find(|item| item.id == item_id))
            else {
                return MockReply::err(600, "The specified scene item does not exist.");
            };
            item.enabled = enabled;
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
            let scene_item_id = st.add_scene_item(&scene, &source);
            MockReply::ok(Some(json!({ "sceneItemId": scene_item_id })))
        }
        "RemoveSceneItem" => {
            let scene = data["sceneName"].as_str().unwrap_or("").to_owned();
            if !st.scenes.iter().any(|known| known == &scene) {
                return MockReply::err(600, "The specified scene does not exist.");
            }
            if let Some((code, comment)) = st.remove_scene_item_errors.get(&scene).cloned() {
                return MockReply::err(code, &comment);
            }
            let Some(item_id) = data.get("sceneItemId").and_then(Value::as_i64) else {
                return MockReply::err(600, "sceneItemId is required.");
            };
            let Some(items) = st.scene_items.get_mut(&scene) else {
                return MockReply::err(600, "The specified scene item does not exist.");
            };
            let Some(index) = items.iter().position(|item| item.id == item_id) else {
                return MockReply::err(600, "The specified scene item does not exist.");
            };
            items.remove(index);
            MockReply::ok(None)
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

    /// Next event other than ambient background events (streaming/recording
    /// `Activity` polls, `SourceObserved` source poll updates and `PluginKindObserved`
    /// probes), so tests that do not care about periodic polling are not disturbed by
    /// them.
    fn next_non_activity(&self, timeout: Duration) -> ObsEvent {
        loop {
            match self.next(timeout) {
                ObsEvent::Activity { .. }
                | ObsEvent::SourceObserved { .. }
                | ObsEvent::PluginKindObserved { .. } => continue,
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

    fn expect_removal(&self, ok: bool, changed: bool, message: &str) {
        match self.next_non_activity(Duration::from_secs(5)) {
            ObsEvent::SourceRemoved {
                ok: got_ok,
                changed: got_changed,
                message: got_message,
            } => {
                assert_eq!(got_ok, ok, "SourceRemoved message: {got_message}");
                assert_eq!(
                    got_changed, changed,
                    "SourceRemoved changed flag: {got_message}"
                );
                assert_eq!(got_message, message);
            }
            other => panic!("expected SourceRemoved, got {other:?}"),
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
        loop {
            match self.next(Duration::from_secs(3)) {
                ObsEvent::Activity {
                    streaming: got_streaming,
                    recording: got_recording,
                } => {
                    assert_eq!(got_streaming, streaming, "streaming flag");
                    assert_eq!(got_recording, recording, "recording flag");
                    return;
                }
                ObsEvent::SourceObserved { .. } | ObsEvent::PluginKindObserved { .. } => continue,
                other => panic!("expected Activity, got {other:?}"),
            }
        }
    }

    fn expect_plugin_kind(&self, available: bool) {
        loop {
            match self.next(Duration::from_secs(5)) {
                ObsEvent::PluginKindObserved { available: got } => {
                    assert_eq!(got, available, "plugin kind availability");
                    return;
                }
                ObsEvent::Activity { .. } | ObsEvent::SourceObserved { .. } => continue,
                other => panic!("expected PluginKindObserved, got {other:?}"),
            }
        }
    }

    /// Fails if a `PluginKindObserved` event arrives within `wait` (ambient
    /// Activity/SourceObserved events are ignored).
    fn assert_no_plugin_kind_observed(&self, wait: Duration) {
        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            match self.rx.recv_timeout(remaining) {
                Err(_) => return,
                Ok(ObsEvent::PluginKindObserved { available }) => {
                    panic!("unexpected PluginKindObserved {{ available: {available} }}")
                }
                Ok(ObsEvent::Activity { .. }) | Ok(ObsEvent::SourceObserved { .. }) => continue,
                Ok(other) => panic!("unexpected OBS event while waiting: {other:?}"),
            }
        }
    }

    fn expect_auto_sync(
        &self,
        ok: bool,
        changed: bool,
        added: &[&str],
        removed: &[&str],
        message_contains: &str,
    ) {
        match self.next_non_activity(Duration::from_secs(5)) {
            ObsEvent::AutoSourcesSynced {
                generation: _,
                route: _,
                ok: got_ok,
                changed: got_changed,
                added_scenes,
                removed_scenes,
                cleanup_failed: _,
                message,
            } => {
                assert_eq!(got_ok, ok, "AutoSourcesSynced message: {message}");
                assert_eq!(got_changed, changed, "AutoSourcesSynced changed: {message}");
                let want_added: Vec<String> = added.iter().map(|s| (*s).to_owned()).collect();
                let want_removed: Vec<String> = removed.iter().map(|s| (*s).to_owned()).collect();
                assert_eq!(added_scenes, want_added, "added scenes: {message}");
                assert_eq!(removed_scenes, want_removed, "removed scenes: {message}");
                assert!(
                    message.contains(message_contains),
                    "message '{message}' should contain '{message_contains}'"
                );
            }
            other => panic!("expected AutoSourcesSynced, got {other:?}"),
        }
    }

    fn expect_source_observed(&self) -> (AudioRoute, bool, Vec<String>, Vec<String>) {
        loop {
            match self.next(Duration::from_secs(5)) {
                ObsEvent::SourceObserved {
                    route,
                    source_found,
                    present_scenes,
                    disabled_scenes,
                } => return (route, source_found, present_scenes, disabled_scenes),
                ObsEvent::Activity { .. } | ObsEvent::PluginKindObserved { .. } => continue,
                other => panic!("expected SourceObserved, got {other:?}"),
            }
        }
    }

    /// Fails if a `SourceObserved` event arrives within `wait` (ambient Activity and
    /// PluginKindObserved events are ignored).
    fn assert_no_source_observed(&self, wait: Duration) {
        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            match self.rx.recv_timeout(remaining) {
                Err(_) => return,
                Ok(ObsEvent::SourceObserved { .. }) => {
                    panic!("unexpected SourceObserved event")
                }
                Ok(ObsEvent::Activity { .. }) | Ok(ObsEvent::PluginKindObserved { .. }) => continue,
                Ok(other) => panic!("unexpected OBS event while waiting: {other:?}"),
            }
        }
    }

    fn assert_quiet(&self, wait: Duration) {
        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            match self.rx.recv_timeout(remaining) {
                Err(_) => return,
                Ok(ObsEvent::Activity { .. })
                | Ok(ObsEvent::SourceObserved { .. })
                | Ok(ObsEvent::PluginKindObserved { .. }) => continue,
                Ok(event) => panic!("unexpected OBS event: {event:?}"),
            }
        }
    }
}

fn scene_names(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn plugin_state(scenes: &[&str], current: &str) -> MockState {
    let mut state = mock_state(scenes, current);
    state.input_kinds = vec!["wasapi_input_capture".into(), INPUT_KIND_OBS_PLUGIN.into()];
    state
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
            let items = state.scene_sources(scene);
            assert_eq!(
                items
                    .iter()
                    .filter(|item| item.as_str() == "Scene Music")
                    .count(),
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
            let items = state.scene_sources(scene);
            assert_eq!(
                items
                    .iter()
                    .filter(|item| item.as_str() == "Scene Music")
                    .count(),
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
            let items = state.scene_sources(scene);
            assert_eq!(
                items
                    .iter()
                    .filter(|item| item.as_str() == "Scene Music")
                    .count(),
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
    state.insert_scene_items("Scene 1", &["Display Capture", "Scene Music"]);
    state.insert_scene_items("Scene 3", &["Scene Music"]);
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
        assert_eq!(state.scene_sources("Scene 2"), vec!["Scene Music"]);
        assert_eq!(state.count_source("Scene 1", "Scene Music"), 1);
        assert_eq!(state.count_source("Scene 3", "Scene Music"), 1);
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
    state.insert_scene_items("Scene 1", &["Display Capture", "Scene Music"]);
    state.insert_scene_items("Scene 2", &["Scene Music"]);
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
            !state.item_disabled("Scene 1", disabled_id),
            "the disabled Scene Music item must be enabled again"
        );
        for scene in ["Scene 1", "Scene 2"] {
            assert_eq!(
                state.count_source(scene, "Scene Music"),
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
    state.insert_scene_items("Scene 1", &["Scene Music", "Scene Music"]);
    let first_id = state.disable_item_at("Scene 1", 0);
    let second_id = state.disable_item_at("Scene 1", 1);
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
        assert!(!state.item_disabled("Scene 1", first_id));
        assert!(!state.item_disabled("Scene 1", second_id));
        let enables: Vec<_> = state
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == "SetSceneItemEnabled")
            .collect();
        assert_eq!(enables.len(), 2, "every disabled copy must be enabled");
        assert_eq!(enables[0].1["sceneItemId"], first_id);
        assert_eq!(enables[1].1["sceneItemId"], second_id);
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
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let disabled_id = state.disable_item_at("Scene 1", 0);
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
            state.item_disabled("Scene 1", disabled_id),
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
            2,
            "one background plugin-kind probe after connect plus the setup check"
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
    state.insert_scene_items("Scene 1", &["Scene Music"]);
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
                state.count_source(scene, "Scene Music (Direct)"),
                1,
                "scene {scene} should have exactly one plugin source item"
            );
        }
        // The cable input's scene items are untouched: still only in Scene 1.
        assert_eq!(state.count_source("Scene 1", "Scene Music"), 1);
        assert_eq!(state.count_source("Scene 2", "Scene Music"), 0);
        assert_eq!(state.count_source("Scene 3", "Scene Music"), 0);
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
    state.insert_scene_items("Scene 1", &["Scene Music (Direct)"]);
    state.insert_scene_items("Scene 2", &["Scene Music (Direct)"]);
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
                state.count_source(scene, "AAA Plugin"),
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
    state.insert_scene_items("Scene 1", &["Alpha Direct"]);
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
        assert_eq!(state.count_source("Scene 2", "Alpha Direct"), 1);
        assert_eq!(state.count_source("Scene 1", "Zeta Direct"), 0);
        assert_eq!(state.count_source("Scene 2", "Zeta Direct"), 0);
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
    state.insert_scene_items("Scene 1", &["Display Capture", "Scene Music (Direct)"]);
    state.insert_scene_items("Scene 2", &["Scene Music (Direct)"]);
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
            !state.item_disabled("Scene 1", disabled_id),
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
    state.insert_scene_items("Scene 1", &["Scene Music (Direct)"]);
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
// Source removal (`ObsCommand::RemoveSource`)
// ---------------------------------------------------------------------------

#[test]
fn remove_cable_source_removes_all_matching_items_across_scenes_and_leaves_others() {
    let mut state = mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("cable".into()),
    });
    state.inputs.push(MockInput {
        name: "Mic".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("mic".into()),
    });
    // Duplicate item in Scene 1 (one disabled), one in Scene 2, none in Scene 3.
    state.insert_scene_items(
        "Scene 1",
        &["Display Capture", "Scene Music", "Scene Music"],
    );
    state.insert_scene_items("Scene 2", &["Scene Music", "Webcam"]);
    state.insert_scene_items("Scene 3", &["Mic"]);
    let disabled_id = state.disable_item_at("Scene 1", 2);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        true,
        true,
        "Removed \u{201c}Scene Music\u{201d} from 2 scenes (3 scene items). Items inside OBS groups are left in place.",
    );
    {
        let state = mock.state();
        // Disabled item and duplicates are all removed; other items stay.
        assert_eq!(state.scene_sources("Scene 1"), vec!["Display Capture"]);
        assert_eq!(state.scene_sources("Scene 2"), vec!["Webcam"]);
        assert_eq!(state.scene_sources("Scene 3"), vec!["Mic"]);
        assert!(
            !state.scene_items["Scene 1"]
                .iter()
                .any(|item| item.id == disabled_id),
            "the disabled duplicate item is removed too"
        );
        // Inputs are never deleted, and the other source's items are untouched.
        assert!(state.inputs.iter().any(|input| input.name == "Scene Music"));
        assert!(state.inputs.iter().any(|input| input.name == "Mic"));
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "RemoveSceneItem")
                .count(),
            3
        );
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveInput"));
    }

    // Second removal resolves the still-existing input with zero scene items.
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        true,
        false,
        "\u{201c}Scene Music\u{201d} has no top-level scene items \u{2014} nothing to remove.",
    );
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Display Capture"]);
        assert_eq!(state.scene_sources("Scene 2"), vec!["Webcam"]);
        assert_eq!(state.scene_sources("Scene 3"), vec!["Mic"]);
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_cable_source_without_input_is_ok_noop() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Mic".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Mic"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        true,
        false,
        "No source named \u{201c}Scene Music\u{201d} was found in OBS \u{2014} nothing to remove.",
    );
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Mic"]);
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveSceneItem"
                && request_type != "RemoveInput"));
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_cable_source_wrong_kind_collision_removes_nothing() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "ffmpeg_source".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        false,
        false,
        "Source \u{201c}Scene Music\u{201d} is not the VB-Cable audio input capture \u{2014} nothing was removed.",
    );
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Scene Music"]);
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveSceneItem"
                && request_type != "RemoveInput"));
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_plugin_source_resolves_derived_name_and_leaves_cable_untouched() {
    // No GetInputKindList configured: plugin removal must not depend on it.
    let mut state = mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("cable".into()),
    });
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "AAA Plugin".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music", "Scene Music (Direct)"]);
    state.insert_scene_items("Scene 2", &["Scene Music (Direct)", "AAA Plugin"]);
    state.insert_scene_items("Scene 3", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));
    // The background plugin-kind probe calls GetInputKindList once after connect;
    // removal itself must not depend on or issue another GetInputKindList call.
    wait_for_requests(&mock, "GetInputKindList", 1);
    let kind_requests_before_removal = mock
        .state()
        .requests
        .iter()
        .filter(|(request_type, _)| request_type == "GetInputKindList")
        .count();

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_removal(
        true,
        true,
        "Removed \u{201c}Scene Music (Direct)\u{201d} from 2 scenes (2 scene items). Items inside OBS groups are left in place.",
    );
    {
        let state = mock.state();
        // Only the exact derived name is targeted; the other plugin input stays.
        assert_eq!(state.scene_sources("Scene 1"), vec!["Scene Music"]);
        assert_eq!(state.scene_sources("Scene 2"), vec!["AAA Plugin"]);
        assert_eq!(state.scene_sources("Scene 3"), vec!["Scene Music"]);
        assert!(state.inputs.iter().any(|input| input.name == "Scene Music"));
        assert!(state
            .inputs
            .iter()
            .any(|input| input.name == "Scene Music (Direct)"));
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "GetInputKindList")
                .count(),
            kind_requests_before_removal,
            "removal must not call GetInputKindList"
        );
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveInput"));
    }

    // Second plugin removal: the input still exists but has no scene items.
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_removal(
        true,
        false,
        "\u{201c}Scene Music (Direct)\u{201d} has no top-level scene items \u{2014} nothing to remove.",
    );

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_plugin_source_falls_back_to_sorted_first_plugin_input_when_derived_absent() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Zeta Direct".into(),
        kind: "obs_music_manager_source_v2".into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Alpha Direct".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Zeta Direct", "Alpha Direct", "Alpha Direct"]);
    state.insert_scene_items("Scene 2", &["Zeta Direct"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    // The derived name "Scene Music (Direct)" does not exist: removal resolves the
    // same deterministic plugin input as setup (alphabetically first plugin input).
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_removal(
        true,
        true,
        "Removed \u{201c}Alpha Direct\u{201d} from 1 scene (2 scene items). Items inside OBS groups are left in place.",
    );
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Zeta Direct"]);
        assert_eq!(state.scene_sources("Scene 2"), vec!["Zeta Direct"]);
        assert!(
            state
                .inputs
                .iter()
                .all(|input| input.name != "Scene Music (Direct)"),
            "removal never creates the derived input"
        );
        assert!(state
            .inputs
            .iter()
            .any(|input| input.name == "Alpha Direct"));
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveInput"));
    }
    obs.send(ObsCommand::Shutdown);

    // No plugin input at all (only the cable input): same ok no-op.
    let mut dir_state = mock_state(&["Scene 1"], "Scene 1");
    dir_state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    dir_state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock2 = MockObs::start(None, dir_state);
    let obs2 = spawn();
    let events2 = Events::new(obs2.events.clone());
    obs2.send(ObsCommand::Connect(mock2.config("", "Scene Music", None)));
    events2.expect_connected("5.5.0");
    events2.expect_scenes(&["Scene 1"], Some("Scene 1"));
    obs2.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events2.expect_removal(
        true,
        false,
        "No source named \u{201c}Scene Music (Direct)\u{201d} was found in OBS \u{2014} nothing to remove.",
    );
    {
        let state = mock2.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Scene Music"]);
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveSceneItem"
                && request_type != "RemoveInput"));
    }
    obs2.send(ObsCommand::Shutdown);
}

#[test]
fn remove_plugin_source_removes_legacy_non_derived_plugin_input() {
    let mut state = plugin_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: Some("cable".into()),
    });
    state.inputs.push(MockInput {
        name: "Obs Music Manager (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music", "Obs Music Manager (Direct)"]);
    state.insert_scene_items("Scene 2", &["Obs Music Manager (Direct)"]);
    state.insert_scene_items("Scene 3", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    // Base name is "Scene Music" (derived "Scene Music (Direct)"), but OBS has the
    // legacy "Obs Music Manager (Direct)" plugin input: removal targets the actual
    // resolved plugin source instead of reporting a no-op.
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_removal(
        true,
        true,
        "Removed \u{201c}Obs Music Manager (Direct)\u{201d} from 2 scenes (2 scene items). Items inside OBS groups are left in place.",
    );
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Scene Music"]);
        assert!(state.scene_sources("Scene 2").is_empty());
        assert_eq!(state.scene_sources("Scene 3"), vec!["Scene Music"]);
        assert!(state
            .inputs
            .iter()
            .any(|input| input.name == "Obs Music Manager (Direct)"));
        assert!(state
            .inputs
            .iter()
            .all(|input| input.name != "Scene Music (Direct)"));
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveInput"));
    }

    // Second removal resolves the same legacy input with zero scene items left.
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_removal(
        true,
        false,
        "\u{201c}Obs Music Manager (Direct)\u{201d} has no top-level scene items \u{2014} nothing to remove.",
    );

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_plugin_source_exact_name_wrong_kind_removes_nothing() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: "ffmpeg_source".into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Alpha Direct".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music (Direct)", "Alpha Direct"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    // Exact derived name exists with the wrong kind: collision, nothing removed
    // even though another plugin-kind input exists.
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_removal(
        false,
        false,
        "Source \u{201c}Scene Music (Direct)\u{201d} is not the OBS plugin source \u{2014} nothing was removed.",
    );
    {
        let state = mock.state();
        assert_eq!(
            state.scene_sources("Scene 1"),
            vec!["Scene Music (Direct)", "Alpha Direct"]
        );
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveSceneItem"
                && request_type != "RemoveInput"));
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_source_reports_partial_failure_and_continues() {
    let mut state = mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    state.insert_scene_items("Scene 2", &["Scene Music"]);
    state.insert_scene_items("Scene 3", &["Scene Music"]);
    state
        .remove_scene_item_errors
        .insert("Scene 2".into(), (608, "scene item is locked".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        false,
        true,
        "Could not fully remove \u{201c}Scene Music\u{201d}: removed from 2 scenes (2 scene items); could not remove item in \u{201c}Scene 2\u{201d}: scene item is locked (code 608).",
    );
    {
        let state = mock.state();
        assert!(state.scene_sources("Scene 1").is_empty());
        assert_eq!(state.scene_sources("Scene 2"), vec!["Scene Music"]);
        assert!(state.scene_sources("Scene 3").is_empty());
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "RemoveSceneItem")
                .count(),
            3,
            "the failing scene must not stop the remaining scenes"
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_source_reports_scene_list_read_failure_separately_from_items() {
    let mut state = mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    state.insert_scene_items("Scene 2", &["Scene Music"]);
    state.insert_scene_items("Scene 3", &["Scene Music"]);
    state.scene_item_list_errors.insert(
        "Scene 2".into(),
        (500, "scene item list unavailable".into()),
    );
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        false,
        true,
        "Could not fully remove \u{201c}Scene Music\u{201d}: removed from 2 scenes (2 scene items); could not check \u{201c}Scene 2\u{201d}: scene item list unavailable (code 500).",
    );
    {
        let state = mock.state();
        assert!(state.scene_sources("Scene 1").is_empty());
        assert_eq!(
            state.scene_sources("Scene 2"),
            vec!["Scene Music"],
            "an unreadable scene keeps its items (never reported as removal failures)"
        );
        assert!(state.scene_sources("Scene 3").is_empty());
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "RemoveSceneItem")
                .count(),
            2,
            "only the readable scenes' items are targeted"
        );
        assert!(
            !state
                .requests
                .iter()
                .any(|(request_type, data)| request_type == "RemoveSceneItem"
                    && data["sceneName"] == "Scene 2"),
            "no RemoveSceneItem is sent for a scene that could not be read"
        );
    }

    obs.send(ObsCommand::Shutdown);

    // When every scene read fails, nothing was removed and changed stays false.
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    state.scene_item_list_errors.insert(
        "Scene 1".into(),
        (500, "scene item list unavailable".into()),
    );
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        false,
        false,
        "Could not fully remove \u{201c}Scene Music\u{201d}: removed from 0 scenes (0 scene items); could not check \u{201c}Scene 1\u{201d}: scene item list unavailable (code 500).",
    );
    assert_eq!(mock.state().scene_sources("Scene 1"), vec!["Scene Music"]);

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_source_all_removals_failing_reports_zero_removed() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    state.insert_scene_items("Scene 2", &["Scene Music", "Scene Music"]);
    state
        .remove_scene_item_errors
        .insert("Scene 1".into(), (608, "scene item is locked".into()));
    state
        .remove_scene_item_errors
        .insert("Scene 2".into(), (608, "scene item is locked".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(
        false,
        false,
        "Could not fully remove \u{201c}Scene Music\u{201d}: removed from 0 scenes (0 scene items); could not remove item in \u{201c}Scene 1\u{201d}: scene item is locked (code 608); could not remove item in \u{201c}Scene 2\u{201d}: scene item is locked (code 608); could not remove item in \u{201c}Scene 2\u{201d}: scene item is locked (code 608).",
    );
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Scene Music"]);
        assert_eq!(
            state.scene_sources("Scene 2"),
            vec!["Scene Music", "Scene Music"]
        );
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(request_type, _)| request_type == "RemoveSceneItem")
                .count(),
            3,
            "every matching item is still attempted"
        );
    }

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn remove_source_while_disconnected_and_during_backoff_reports_not_connected() {
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    // Idle: no Connect sent yet.
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    events.expect_removal(false, false, "Not connected to OBS");

    // Port with nothing listening: worker enters reconnect backoff.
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
    obs.send(ObsCommand::Connect(bad_config));
    match events.next(Duration::from_secs(3)) {
        ObsEvent::Disconnected { reason } => assert!(
            reason.contains("Could not connect to OBS"),
            "reason: {reason}"
        ),
        other => panic!("expected Disconnected, got {other:?}"),
    }
    // Still inside the 0.5 s backoff: RemoveSource reports "Not connected" at once.
    let sent_at = Instant::now();
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    events.expect_removal(false, false, "Not connected to OBS");
    assert!(
        sent_at.elapsed() < Duration::from_millis(400),
        "removal during backoff must answer immediately ({:?})",
        sent_at.elapsed()
    );

    obs.send(ObsCommand::Shutdown);
}

/// Waits until the mock has recorded at least `count` requests of `kind`.
fn wait_for_requests(mock: &MockObs, kind: &str, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let seen = mock
            .state()
            .requests
            .iter()
            .filter(|(request_type, _)| request_type == kind)
            .count();
        if seen >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} {kind} request(s)"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn deferred_commands_fail_once_when_disconnect_aborts_an_in_flight_request() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    // Make the next GetSceneList stay in flight for the 5 s request timeout.
    mock.state().silent_requests.push("GetSceneList".into());
    let before = mock
        .state()
        .requests
        .iter()
        .filter(|(request_type, _)| request_type == "GetSceneList")
        .count();
    obs.send(ObsCommand::RefreshScenes);
    wait_for_requests(&mock, "GetSceneList", before + 1);

    // These two commands arrive while the refresh request is still awaiting
    // OBS, so they are deferred behind it.
    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    // Give the worker time to pick both up into its deferred queue.
    std::thread::sleep(Duration::from_millis(250));
    obs.send(ObsCommand::Disconnect);

    // Each queued command still gets exactly one failure result, then the
    // session ends.
    events.expect_setup(false, "Disconnected from OBS during setup");
    events.expect_removal(false, false, "Disconnected from OBS during source removal");
    events.expect_disconnected_containing("Disconnected from OBS");
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Scene Music"]);
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveSceneItem"
                && request_type != "CreateInput"));
    }
    events.assert_quiet(Duration::from_millis(150));

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn deferred_remove_source_fails_once_when_connect_aborts_an_in_flight_request() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    mock.state().silent_requests.push("GetSceneList".into());
    let before = mock
        .state()
        .requests
        .iter()
        .filter(|(request_type, _)| request_type == "GetSceneList")
        .count();
    obs.send(ObsCommand::RefreshScenes);
    wait_for_requests(&mock, "GetSceneList", before + 1);

    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    std::thread::sleep(Duration::from_millis(250));

    // A new Connect aborts the in-flight request: the queued removal still gets
    // one failure result and is not replayed in the new session.
    mock.state().silent_requests.clear();
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_removal(
        false,
        false,
        "Reconnecting to OBS; source removal cancelled, try again",
    );
    events.expect_disconnected_containing("Reconnecting to OBS with new settings");
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    {
        let state = mock.state();
        assert_eq!(state.scene_sources("Scene 1"), vec!["Scene Music"]);
        assert!(state
            .requests
            .iter()
            .all(|(request_type, _)| request_type != "RemoveSceneItem"));
    }
    events.assert_quiet(Duration::from_millis(150));

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn deferred_commands_emit_nothing_on_shutdown() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    mock.state().silent_requests.push("GetSceneList".into());
    let before = mock
        .state()
        .requests
        .iter()
        .filter(|(request_type, _)| request_type == "GetSceneList")
        .count();
    obs.send(ObsCommand::RefreshScenes);
    wait_for_requests(&mock, "GetSceneList", before + 1);

    obs.send(ObsCommand::SetupSource {
        route: AudioRoute::Cable,
    });
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    std::thread::sleep(Duration::from_millis(250));
    obs.send(ObsCommand::Shutdown);

    // Shutdown drops queued commands silently: no result events at all.
    events.assert_quiet(Duration::from_millis(300));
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

// ---------------------------------------------------------------------------
// Automatic source management and two-way source polling
// ---------------------------------------------------------------------------

#[test]
fn sync_auto_sources_creates_source_in_a_target_scene_and_adds_missing_scenes() {
    let mock = MockObs::start(
        None,
        mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1"),
    );
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config(
        "",
        "Scene Music",
        Some("dev-cable"),
    )));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    // Scene 1 is not a target (empty playlist): the input is created in the first
    // target scene (Scene 2) and never touches Scene 1.
    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::Cable,
        generation: 1,
        cleanup_sources: Vec::new(),
        target_scenes: scene_names(&["Scene 2", "Scene 3"]),
        cleanup_scenes: scene_names(&["Scene 1", "Scene 2", "Scene 3"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        true,
        &["Scene 2", "Scene 3"],
        &[],
        "added 'Scene Music' to 2 scenes (Scene 2, Scene 3)",
    );
    {
        let state = mock.state();
        let input = state
            .inputs
            .iter()
            .find(|input| input.name == "Scene Music")
            .expect("input created");
        assert_eq!(input.kind, "wasapi_input_capture");
        assert_eq!(input.device_id.as_deref(), Some("dev-cable"));
        let (_, create) = state
            .requests
            .iter()
            .find(|(kind, _)| kind == "CreateInput")
            .expect("CreateInput sent");
        assert_eq!(create["sceneName"], "Scene 2");
        assert_eq!(create["sceneItemEnabled"], true);
        assert_eq!(
            state.monitor_types.get("Scene Music").map(String::as_str),
            Some("OBS_MONITORING_TYPE_NONE")
        );
        assert_eq!(state.scene_sources("Scene 1"), Vec::<String>::new());
        assert_eq!(state.count_source("Scene 2", "Scene Music"), 1);
        assert_eq!(state.count_source("Scene 3", "Scene Music"), 1);
    }

    // Idempotent: the same sync again changes nothing.
    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::Cable,
        generation: 1,
        cleanup_sources: Vec::new(),
        target_scenes: scene_names(&["Scene 2", "Scene 3"]),
        cleanup_scenes: scene_names(&["Scene 1", "Scene 2", "Scene 3"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(true, false, &[], &[], "already in place");
    {
        let state = mock.state();
        assert_eq!(state.count_source("Scene 2", "Scene Music"), 1);
        assert_eq!(state.count_source("Scene 3", "Scene Music"), 1);
        assert_eq!(state.scene_sources("Scene 1"), Vec::<String>::new());
        let create_items = state
            .requests
            .iter()
            .filter(|(kind, _)| kind == "CreateSceneItem")
            .count();
        assert_eq!(create_items, 1, "only Scene 3 needed CreateSceneItem");
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_leaves_disabled_items_and_duplicates_alone() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music", "Scene Music"]);
    let disabled_id = state.disable_item_at("Scene 1", 1);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::Cable,
        generation: 1,
        cleanup_sources: Vec::new(),
        target_scenes: scene_names(&["Scene 1", "Scene 2"]),
        cleanup_scenes: scene_names(&["Scene 1", "Scene 2"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        true,
        &["Scene 2"],
        &[],
        "Added 'Scene Music' to 1 scene (Scene 2)",
    );
    {
        let state = mock.state();
        // Scene 1 keeps its two items exactly as they were (the disabled copy is not
        // re-enabled and no third copy is added).
        assert_eq!(state.count_source("Scene 1", "Scene Music"), 2);
        assert!(
            state.item_disabled("Scene 1", disabled_id),
            "a disabled item is never re-enabled automatically"
        );
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(kind, _)| kind == "SetSceneItemEnabled")
                .count(),
            0
        );
        assert_eq!(state.count_source("Scene 2", "Scene Music"), 1);
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_reuses_legacy_plugin_input_without_creating_derived() {
    let mut state = plugin_state(&["Scene 1", "Scene 2"], "Scene 2");
    state.inputs.push(MockInput {
        name: "Obs Music Manager (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Obs Music Manager (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 2"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 1,
        cleanup_sources: Vec::new(),
        target_scenes: scene_names(&["Scene 1", "Scene 2"]),
        cleanup_scenes: scene_names(&["Scene 1", "Scene 2"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        true,
        &["Scene 2"],
        &[],
        "Added 'Obs Music Manager (Direct)' to 1 scene (Scene 2)",
    );
    {
        let state = mock.state();
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(kind, _)| kind == "CreateInput")
                .count(),
            0,
            "an existing legacy plugin input must be reused, not duplicated"
        );
        assert!(
            state
                .inputs
                .iter()
                .all(|input| input.name != "Scene Music (Direct)"),
            "no derived input is created while a plugin input exists"
        );
        let create_items: Vec<_> = state
            .requests
            .iter()
            .filter(|(kind, _)| kind == "CreateSceneItem")
            .collect();
        assert_eq!(create_items.len(), 1);
        assert_eq!(create_items[0].1["sceneName"], "Scene 2");
        assert_eq!(
            create_items[0].1["sourceName"],
            "Obs Music Manager (Direct)"
        );
        assert_eq!(create_items[0].1["sceneItemEnabled"], true);
        assert_eq!(
            state.count_source("Scene 1", "Obs Music Manager (Direct)"),
            1
        );
        assert_eq!(
            state.count_source("Scene 2", "Obs Music Manager (Direct)"),
            1
        );
        assert_eq!(
            state
                .monitor_types
                .get("Obs Music Manager (Direct)")
                .map(String::as_str),
            Some("OBS_MONITORING_TYPE_NONE")
        );
    }

    // Idempotent second sync uses the resolved legacy input too.
    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 2,
        cleanup_sources: Vec::new(),
        target_scenes: scene_names(&["Scene 1", "Scene 2"]),
        cleanup_scenes: scene_names(&["Scene 1", "Scene 2"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        false,
        &[],
        &[],
        "'Obs Music Manager (Direct)' is already in place",
    );
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_exact_derived_name_wins_over_legacy_plugin_input() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Obs Music Manager (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Obs Music Manager (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 1,
        cleanup_sources: Vec::new(),
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        true,
        &["Scene 1"],
        &[],
        "Added 'Scene Music (Direct)' to 1 scene (Scene 1)",
    );
    {
        let state = mock.state();
        assert_eq!(state.count_source("Scene 1", "Scene Music (Direct)"), 1);
        assert_eq!(
            state.count_source("Scene 1", "Obs Music Manager (Direct)"),
            1,
            "the non-derived input is not touched"
        );
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(kind, _)| kind == "CreateInput")
                .count(),
            0
        );
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_plugin_wrong_kind_derived_collision_fails_without_changes() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: "ffmpeg_source".into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Obs Music Manager (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Obs Music Manager (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 1,
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::Cable,
            name: "Scene Music".into(),
        }],
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        excluded_scenes: Vec::new(),
    });
    match events.next_non_activity(Duration::from_secs(5)) {
        ObsEvent::AutoSourcesSynced {
            ok,
            changed,
            added_scenes,
            removed_scenes,
            message,
            ..
        } => {
            assert!(!ok, "wrong-kind derived collision must fail: {message}");
            assert!(!changed);
            assert!(added_scenes.is_empty());
            assert!(removed_scenes.is_empty());
            assert!(
                message.contains("not an Obs Music Manager direct source"),
                "{message}"
            );
            assert!(message.contains("ffmpeg_source"), "{message}");
        }
        other => panic!("expected AutoSourcesSynced, got {other:?}"),
    }
    {
        let state = mock.state();
        assert_eq!(
            state.count_source("Scene 1", "Obs Music Manager (Direct)"),
            1
        );
        assert!(state.requests.iter().all(|(kind, _)| !matches!(
            kind.as_str(),
            "CreateInput"
                | "CreateSceneItem"
                | "RemoveSceneItem"
                | "SetInputAudioMonitorType"
                | "SetInputAudioMonitorEnabled"
        )));
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_plugin_missing_fails_and_removes_nothing() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state); // no plugin kind listed
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 1,
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::Cable,
            name: "Scene Music".into(),
        }],
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        false,
        false,
        &[],
        &[],
        "OBS does not list the Obs Music Manager source plugin",
    );
    {
        let state = mock.state();
        assert_eq!(state.count_source("Scene 1", "Scene Music"), 1);
        assert!(state
            .requests
            .iter()
            .all(|(kind, _)| kind != "CreateInput" && kind != "RemoveSceneItem"));
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_wrong_kind_collision_fails_without_changes() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "ffmpeg_source".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::Cable,
        generation: 1,
        cleanup_sources: Vec::new(),
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        excluded_scenes: Vec::new(),
    });
    match events.next_non_activity(Duration::from_secs(5)) {
        ObsEvent::AutoSourcesSynced {
            ok,
            changed,
            added_scenes,
            removed_scenes,
            message,
            ..
        } => {
            assert!(!ok, "wrong-kind collision must fail: {message}");
            assert!(!changed);
            assert!(added_scenes.is_empty());
            assert!(removed_scenes.is_empty());
            assert!(message.contains("not an Audio Input Capture"), "{message}");
            assert!(message.contains("ffmpeg_source"), "{message}");
        }
        other => panic!("expected AutoSourcesSynced, got {other:?}"),
    }
    {
        let state = mock.state();
        assert_eq!(state.count_source("Scene 1", "Scene Music"), 1);
        assert!(state
            .requests
            .iter()
            .all(|(kind, _)| kind != "CreateInput" && kind != "CreateSceneItem"));
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_route_swap_cleans_previous_source_outside_excluded_scenes() {
    let mut state = plugin_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    for scene in ["Scene 1", "Scene 2", "Scene 3"] {
        state.insert_scene_items(scene, &["Scene Music"]);
    }
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    // Switched Cable -> OBS plugin: Scene 3 is excluded (not in cleanup_scenes
    // and listed in excluded_scenes; it holds only the previous route's source).
    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 1,
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::Cable,
            name: "Scene Music".into(),
        }],
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1", "Scene 2"]),
        excluded_scenes: scene_names(&["Scene 3"]),
    });
    events.expect_auto_sync(
        true,
        true,
        &["Scene 1"],
        &["Scene 1", "Scene 2"],
        "removed 'Scene Music' from 2 scenes (Scene 1, Scene 2)",
    );
    {
        let state = mock.state();
        // Both inputs still exist (inputs are never deleted).
        assert_eq!(state.inputs.len(), 2);
        assert!(state.inputs.iter().any(|i| i.name == "Scene Music"));
        assert!(state
            .inputs
            .iter()
            .any(|i| i.name == "Scene Music (Direct)"));
        // New route source exists in Scene 1.
        assert_eq!(state.count_source("Scene 1", "Scene Music (Direct)"), 1);
        // Previous route's items are gone from cleanup scenes, kept in excluded Scene 3.
        assert_eq!(state.count_source("Scene 1", "Scene Music"), 0);
        assert_eq!(state.count_source("Scene 2", "Scene Music"), 0);
        assert_eq!(state.count_source("Scene 3", "Scene Music"), 1);
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_route_swap_failure_leaves_previous_source_alone() {
    let mut state = mock_state(&["Scene 1"], "Scene 1"); // plugin kind missing
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 1,
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::Cable,
            name: "Scene Music".into(),
        }],
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        false,
        false,
        &[],
        &[],
        "OBS does not list the Obs Music Manager source plugin",
    );
    {
        let state = mock.state();
        assert_eq!(
            state.count_source("Scene 1", "Scene Music"),
            1,
            "previous source items must survive a failed route swap"
        );
        assert!(state
            .requests
            .iter()
            .all(|(kind, _)| kind != "RemoveSceneItem"));
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_cleanup_ignores_a_foreign_input_with_the_previous_name() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "ffmpeg_source".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::ObsPlugin,
        generation: 1,
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::Cable,
            name: "Scene Music".into(),
        }],
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        true,
        &["Scene 1"],
        &[],
        "added 'Scene Music (Direct)' to 1 scene (Scene 1)",
    );
    {
        let state = mock.state();
        assert_eq!(
            state.count_source("Scene 1", "Scene Music"),
            1,
            "a wrong-kind input with the previous route's name is never removed"
        );
        assert_eq!(state.count_source("Scene 1", "Scene Music (Direct)"), 1);
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_auto_sources_without_target_scenes_does_not_create_an_input() {
    let mock = MockObs::start(None, mock_state(&["Scene 1"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        route: AudioRoute::Cable,
        generation: 1,
        cleanup_sources: Vec::new(),
        target_scenes: Vec::new(),
        cleanup_scenes: scene_names(&["Scene 1"]),
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(true, false, &[], &[], "nothing was changed");
    {
        let state = mock.state();
        assert!(
            state.inputs.is_empty(),
            "no input is created without a target"
        );
        assert!(state
            .requests
            .iter()
            .all(|(kind, _)| kind != "CreateInput" && kind != "CreateSceneItem"));
    }
    obs.send(ObsCommand::Shutdown);
}

// ---------------------------------------------------------------------------
// Source watch cadence / scan budget / presence state
// ---------------------------------------------------------------------------

#[test]
fn presence_scan_cadence_pure_rule() {
    let due = super::worker::presence_scan_due;
    assert!(due(true, false, 0), "forced scan is always due");
    assert!(due(false, false, 0), "first scan without cache is due");
    assert!(!due(false, true, 0), "cached poll 1 skips the scan");
    assert!(!due(false, true, 3));
    assert!(due(false, true, 4), "4th poll rescans presence");

    // Overall budget: per-request timeout is clamped to the remaining poll budget
    // and the poll is skipped once the budget is exhausted.
    let timeout_for = super::worker::poll_timeout;
    assert!(timeout_for(Instant::now()).is_none(), "expired budget");
    let squeezed = timeout_for(Instant::now() + Duration::from_millis(25)).unwrap();
    assert!(squeezed <= Duration::from_millis(25));
    let full = timeout_for(Instant::now() + Duration::from_millis(5000)).unwrap();
    assert!(full <= Duration::from_millis(750));
}

#[test]
fn source_watch_scan_aborts_remaining_scenes_and_retries_next_poll() {
    let mut state = mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    state.insert_scene_items("Scene 2", &["Scene Music"]);
    state
        .scene_item_list_errors
        .insert("Scene 1".into(), (600, "Scene 1 busy".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    let before = mock
        .state()
        .requests
        .iter()
        .filter(|(kind, _)| kind == "GetSceneItemList")
        .count();
    obs.send(ObsCommand::WatchSource {
        route: AudioRoute::Cable,
    });
    wait_for_requests(&mock, "GetSceneItemList", before + 1);
    std::thread::sleep(Duration::from_millis(200));
    {
        let st = mock.state();
        let scene_reads: Vec<_> = st
            .requests
            .iter()
            .filter(|(kind, _)| kind == "GetSceneItemList")
            .collect();
        assert_eq!(
            scene_reads.len(),
            before + 1,
            "a failed scene read aborts the remaining scene scan: {:?}",
            st.requests
        );
        assert_eq!(
            scene_reads.last().unwrap().1["sceneName"],
            "Scene 1",
            "Scene 1 was the failed read that aborted the scan"
        );
    }
    events.assert_no_source_observed(Duration::from_millis(100));

    // Clearing the error lets the next scheduled poll rescan and emit presence.
    mock.state().scene_item_list_errors.clear();
    let (route, found, present, disabled) = events.expect_source_observed();
    assert_eq!(route, AudioRoute::Cable);
    assert!(found);
    assert_eq!(present, scene_names(&["Scene 1", "Scene 2"]));
    assert!(disabled.is_empty());
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn deferred_watch_source_survives_disconnect_and_reconnect() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    let config = mock.config("", "Scene Music", None);
    obs.send(ObsCommand::Connect(config.clone()));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    // Keep a GetSceneList in flight, queue WatchSource behind it, then disconnect
    // before the deferred command runs.
    mock.state().silent_requests.push("GetSceneList".into());
    let before = mock
        .state()
        .requests
        .iter()
        .filter(|(kind, _)| kind == "GetSceneList")
        .count();
    obs.send(ObsCommand::RefreshScenes);
    wait_for_requests(&mock, "GetSceneList", before + 1);
    obs.send(ObsCommand::WatchSource {
        route: AudioRoute::ObsPlugin,
    });
    std::thread::sleep(Duration::from_millis(200));
    obs.send(ObsCommand::Disconnect);
    events.expect_disconnected_containing("Disconnected from OBS");

    // The deferred watch survived: after reconnecting the poll observes ObsPlugin.
    mock.state().silent_requests.clear();
    obs.send(ObsCommand::Connect(config));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    let (route, found, present, _) = events.expect_source_observed();
    assert_eq!(route, AudioRoute::ObsPlugin);
    assert!(found);
    assert_eq!(present, scene_names(&["Scene 1"]));
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn source_watch_observes_legacy_non_derived_plugin_input() {
    let mut state = plugin_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Obs Music Manager (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Obs Music Manager (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::WatchSource {
        route: AudioRoute::ObsPlugin,
    });
    let (route, found, present, disabled) = events.expect_source_observed();
    assert_eq!(route, AudioRoute::ObsPlugin);
    assert!(found, "the legacy plugin input is the app's plugin source");
    assert_eq!(present, scene_names(&["Scene 1"]));
    assert!(disabled.is_empty());
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn source_watch_prefers_exact_derived_plugin_input_over_legacy_input() {
    let mut state = plugin_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Obs Music Manager (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Obs Music Manager (Direct)"]);
    state.insert_scene_items("Scene 2", &["Scene Music (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::WatchSource {
        route: AudioRoute::ObsPlugin,
    });
    let (route, found, present, _) = events.expect_source_observed();
    assert_eq!(route, AudioRoute::ObsPlugin);
    assert!(found);
    assert_eq!(
        present,
        scene_names(&["Scene 2"]),
        "the exact derived name wins over the legacy plugin input"
    );
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn new_scene_list_refresh_updates_watched_source_presence() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    obs.send(ObsCommand::WatchSource {
        route: AudioRoute::Cable,
    });
    let (route, found, present, _) = events.expect_source_observed();
    assert_eq!(route, AudioRoute::Cable);
    assert!(found);
    assert_eq!(present, scene_names(&["Scene 1"]));

    // A new OBS scene with the source item: SceneListChanged refetches the list and
    // the next source poll rescans presence including the new scene.
    {
        let mut st = mock.state();
        st.scenes.push("Scene 2".into());
        st.insert_scene_items("Scene 2", &["Scene Music"]);
    }
    mock.push(Action::ScenesReplaced(vec![
        "Scene 1".into(),
        "Scene 2".into(),
    ]));
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));
    let (route, found, present, _) = events.expect_source_observed();
    assert_eq!(route, AudioRoute::Cable);
    assert!(found);
    assert_eq!(present, scene_names(&["Scene 1", "Scene 2"]));
    obs.send(ObsCommand::Shutdown);
}

// ---------------------------------------------------------------------------
// Auto-sync cleanup / generation behavior
// ---------------------------------------------------------------------------

#[test]
fn sync_empty_targets_still_cleans_previous_source_without_creating() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 7,
        route: AudioRoute::ObsPlugin,
        target_scenes: Vec::new(),
        cleanup_scenes: scene_names(&["Scene 1"]),
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::Cable,
            name: "Scene Music".into(),
        }],
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        true,
        &[],
        &["Scene 1"],
        "Removed 'Scene Music' from 1 scene (Scene 1)",
    );
    {
        let st = mock.state();
        assert_eq!(
            st.count_source("Scene 1", "Scene Music"),
            0,
            "previous source items are removed even with no target scenes"
        );
        assert_eq!(
            st.inputs.len(),
            1,
            "old input is kept, no active input created"
        );
        assert!(
            st.requests
                .iter()
                .all(|(kind, _)| kind != "CreateInput" && kind != "CreateSceneItem"),
            "no active source is created without targets: {:?}",
            st.requests
        );
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_cleanup_never_touches_the_active_source() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 1,
        route: AudioRoute::ObsPlugin,
        target_scenes: Vec::new(),
        cleanup_scenes: scene_names(&["Scene 1"]),
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::ObsPlugin,
            name: "Scene Music (Direct)".into(),
        }],
        excluded_scenes: Vec::new(),
    });
    events.expect_auto_sync(
        true,
        false,
        &[],
        &[],
        "'Scene Music (Direct)' is already in place",
    );
    {
        let st = mock.state();
        assert_eq!(
            st.count_source("Scene 1", "Scene Music (Direct)"),
            1,
            "cleanup must skip the active route+name"
        );
        assert!(st
            .requests
            .iter()
            .all(|(kind, _)| kind != "RemoveSceneItem"));
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_cleanup_input_list_failure_is_reported_for_retry() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music", "Scene Music (Direct)"]);
    // 1st GetInputList = active source lookup; 2nd = cleanup lookup (fails).
    state.input_list_error_on_call = Some((2, 600, "Input list busy".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 1,
        route: AudioRoute::ObsPlugin,
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        cleanup_sources: vec![CleanupSource {
            route: AudioRoute::Cable,
            name: "Scene Music".into(),
        }],
        excluded_scenes: Vec::new(),
    });
    match events.next_non_activity(Duration::from_secs(5)) {
        ObsEvent::AutoSourcesSynced {
            generation,
            ok,
            changed,
            cleanup_failed,
            message,
            ..
        } => {
            assert_eq!(generation, 1);
            assert!(!ok, "cleanup input-list failure fails the sync: {message}");
            assert!(!changed);
            assert!(cleanup_failed, "failure must be flagged for pending retry");
            assert!(message.contains("Input list busy"), "{message}");
            assert!(message.contains("cleanup"), "{message}");
        }
        other => panic!("expected AutoSourcesSynced, got {other:?}"),
    }
    {
        let st = mock.state();
        assert_eq!(
            st.count_source("Scene 1", "Scene Music"),
            1,
            "unconfirmed cleanup leaves the previous source items in place"
        );
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_cleans_multiple_pending_sources_and_renamed_old_name() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Scene Music (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.inputs.push(MockInput {
        name: "Chill (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music", "Scene Music (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    // Config base renamed to "Chill" with the new exact plugin source already in
    // OBS: the exact derived name wins as active and both old exact sources are
    // cleaned in the same sync.
    obs.send(ObsCommand::Connect(mock.config("", "Chill", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 3,
        route: AudioRoute::ObsPlugin,
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        cleanup_sources: vec![
            CleanupSource {
                route: AudioRoute::Cable,
                name: "Scene Music".into(),
            },
            CleanupSource {
                route: AudioRoute::ObsPlugin,
                name: "Scene Music (Direct)".into(),
            },
        ],
        excluded_scenes: Vec::new(),
    });
    match events.next_non_activity(Duration::from_secs(5)) {
        ObsEvent::AutoSourcesSynced {
            ok,
            changed,
            added_scenes,
            removed_scenes,
            cleanup_failed,
            message,
            ..
        } => {
            assert!(ok, "rename cleanup should succeed: {message}");
            assert!(changed);
            assert_eq!(added_scenes, scene_names(&["Scene 1"]));
            assert_eq!(removed_scenes, scene_names(&["Scene 1"]));
            assert!(!cleanup_failed);
            assert!(
                message.contains("Added 'Chill (Direct)' to 1 scene"),
                "{message}"
            );
            assert!(message.contains("removed 'Scene Music'"), "{message}");
            assert!(
                message.contains("removed 'Scene Music (Direct)'"),
                "{message}"
            );
        }
        other => panic!("expected AutoSourcesSynced, got {other:?}"),
    }
    {
        let st = mock.state();
        assert_eq!(st.count_source("Scene 1", "Scene Music"), 0);
        assert_eq!(st.count_source("Scene 1", "Scene Music (Direct)"), 0);
        assert_eq!(st.count_source("Scene 1", "Chill (Direct)"), 1);
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn superseded_queued_sync_is_skipped_on_the_worker() {
    let mock = MockObs::start(None, mock_state(&["Scene 1"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    // Hold a RefreshScenes request in flight while queueing two auto-syncs behind it.
    mock.state().slow_request_once = Some(("GetSceneList".into(), 400));
    obs.send(ObsCommand::RefreshScenes);
    std::thread::sleep(Duration::from_millis(80));
    obs.send(ObsCommand::SyncAutoSources {
        generation: 1,
        route: AudioRoute::Cable,
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        cleanup_sources: Vec::new(),
        excluded_scenes: Vec::new(),
    });
    obs.send(ObsCommand::SyncAutoSources {
        generation: 2,
        route: AudioRoute::Cable,
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        cleanup_sources: Vec::new(),
        excluded_scenes: Vec::new(),
    });

    // Collect both AutoSourcesSynced results plus the refreshed Scenes event.
    let mut synced = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while synced.len() < 2 && Instant::now() < deadline {
        match obs.events.recv_timeout(Duration::from_millis(200)) {
            Ok(ObsEvent::AutoSourcesSynced {
                generation,
                ok,
                changed,
                added_scenes,
                message,
                ..
            }) => synced.push((generation, ok, changed, added_scenes, message)),
            Ok(_) => {}
            Err(_) => {}
        }
    }
    assert_eq!(synced.len(), 2, "one result per sync command");
    assert_eq!(synced[0].0, 1);
    assert!(synced[0].4.contains("Skipped stale"), "{}", synced[0].4);
    assert_eq!(synced[1].0, 2);
    assert!(synced[1].1, "newest sync succeeds: {}", synced[1].4);
    assert!(synced[1].2, "newest sync created the source/scene item");
    assert_eq!(synced[1].3, scene_names(&["Scene 1"]));
    {
        let st = mock.state();
        let creates = st
            .requests
            .iter()
            .filter(|(kind, _)| kind == "CreateInput")
            .count();
        assert_eq!(creates, 1, "stale sync never creates an input");
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_arriving_during_manual_removal_is_skipped_and_does_not_readd_source() {
    let mut state = plugin_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Obs Music Manager (Direct)".into(),
        kind: INPUT_KIND_OBS_PLUGIN.into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Obs Music Manager (Direct)"]);
    state.insert_scene_items("Scene 2", &["Obs Music Manager (Direct)"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    // Hold the removal's GetSceneList request in flight while an auto-sync arrives.
    mock.state().slow_request_once = Some(("GetSceneList".into(), 300));
    let before = mock
        .state()
        .requests
        .iter()
        .filter(|(kind, _)| kind == "GetSceneList")
        .count();
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::ObsPlugin,
    });
    wait_for_requests(&mock, "GetSceneList", before + 1);
    obs.send(ObsCommand::SyncAutoSources {
        generation: 7,
        route: AudioRoute::ObsPlugin,
        target_scenes: scene_names(&["Scene 1", "Scene 2"]),
        cleanup_scenes: scene_names(&["Scene 1", "Scene 2"]),
        cleanup_sources: Vec::new(),
        excluded_scenes: Vec::new(),
    });

    events.expect_removal(
        true,
        true,
        "Removed \u{201c}Obs Music Manager (Direct)\u{201d} from 2 scenes (2 scene items). Items inside OBS groups are left in place.",
    );
    events.expect_auto_sync(true, false, &[], &[], "Skipped auto-sync request 7");
    {
        let state = mock.state();
        assert!(
            state.scene_sources("Scene 1").is_empty(),
            "queued auto-sync must not re-add the removed source"
        );
        assert!(state.scene_sources("Scene 2").is_empty());
        assert!(state.requests.iter().all(|(kind, _)| kind != "CreateInput"
            && kind != "CreateSceneItem"
            && kind != "RemoveInput"));
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn deferred_sync_queued_behind_manual_removal_is_skipped() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music"]);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    // Both the removal and a following sync are deferred behind a slow scene refresh.
    mock.state().slow_request_once = Some(("GetSceneList".into(), 300));
    let before = mock
        .state()
        .requests
        .iter()
        .filter(|(kind, _)| kind == "GetSceneList")
        .count();
    obs.send(ObsCommand::RefreshScenes);
    wait_for_requests(&mock, "GetSceneList", before + 1);
    obs.send(ObsCommand::RemoveSource {
        route: AudioRoute::Cable,
    });
    obs.send(ObsCommand::SyncAutoSources {
        generation: 9,
        route: AudioRoute::Cable,
        target_scenes: scene_names(&["Scene 1"]),
        cleanup_scenes: scene_names(&["Scene 1"]),
        cleanup_sources: Vec::new(),
        excluded_scenes: Vec::new(),
    });

    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    events.expect_removal(
        true,
        true,
        "Removed \u{201c}Scene Music\u{201d} from 1 scene (1 scene item). Items inside OBS groups are left in place.",
    );
    events.expect_auto_sync(true, false, &[], &[], "Skipped auto-sync request 9");
    {
        let state = mock.state();
        assert!(state.scene_sources("Scene 1").is_empty());
        assert!(state.requests.iter().all(|(kind, _)| kind != "CreateInput"
            && kind != "CreateSceneItem"
            && kind != "RemoveInput"));
    }
    obs.send(ObsCommand::Shutdown);
}

// ---------------------------------------------------------------------------
// Excluded-scene cleanup
// ---------------------------------------------------------------------------

#[test]
fn sync_excluded_scenes_remove_active_source_without_targets() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    state.insert_scene_items("Scene 1", &["Scene Music", "Display Capture"]);
    state.insert_scene_items("Scene 2", &["Scene Music", "Scene Music"]);
    let disabled_id = state.disable_item_at("Scene 2", 1);
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 1,
        route: AudioRoute::Cable,
        target_scenes: Vec::new(),
        cleanup_scenes: Vec::new(),
        cleanup_sources: Vec::new(),
        excluded_scenes: scene_names(&["Scene 2"]),
    });
    events.expect_auto_sync(
        true,
        true,
        &[],
        &["Scene 2"],
        "Removed 'Scene Music' from 1 scene (Scene 2)",
    );
    {
        let st = mock.state();
        assert_eq!(
            st.scene_sources("Scene 1"),
            vec!["Scene Music", "Display Capture"],
            "non-excluded, non-target scenes are left untouched"
        );
        assert_eq!(
            st.scene_sources("Scene 2"),
            Vec::<String>::new(),
            "enabled, disabled and duplicate items are all removed from excluded scenes"
        );
        assert!(
            !st.scene_items["Scene 2"]
                .iter()
                .any(|item| item.id == disabled_id),
            "the disabled duplicate item is removed too"
        );
        assert!(
            st.inputs.iter().any(|input| input.name == "Scene Music"),
            "inputs are never deleted"
        );
        assert!(
            st.requests.iter().all(|(kind, _)| kind != "CreateInput"
                && kind != "CreateSceneItem"
                && kind != "SetSceneItemEnabled"
                && kind != "RemoveInput"),
            "excluded cleanup only removes top-level items: {:?}",
            st.requests
        );
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_excluded_scenes_never_create_an_input() {
    let mock = MockObs::start(None, mock_state(&["Scene 1"], "Scene 1"));
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 1,
        route: AudioRoute::Cable,
        target_scenes: Vec::new(),
        cleanup_scenes: Vec::new(),
        cleanup_sources: Vec::new(),
        excluded_scenes: scene_names(&["Scene 1"]),
    });
    events.expect_auto_sync(true, false, &[], &[], "nothing was changed");
    {
        let st = mock.state();
        assert!(
            st.inputs.is_empty(),
            "no input is created just to clean up excluded scenes"
        );
        assert!(
            st.requests.iter().all(|(kind, _)| kind != "CreateInput"
                && kind != "RemoveSceneItem"
                && kind != "GetSceneItemList"),
            "missing active input skips excluded-scene cleanup: {:?}",
            st.requests
        );
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_excluded_scene_failures_make_sync_not_ok_and_continue() {
    let mut state = mock_state(&["Scene 1", "Scene 2", "Scene 3"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    for scene in ["Scene 1", "Scene 2", "Scene 3"] {
        state.insert_scene_items(scene, &["Scene Music"]);
    }
    state
        .scene_item_list_errors
        .insert("Scene 1".into(), (500, "scene item list busy".into()));
    state
        .remove_scene_item_errors
        .insert("Scene 2".into(), (608, "scene item is locked".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2", "Scene 3"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 1,
        route: AudioRoute::Cable,
        target_scenes: Vec::new(),
        cleanup_scenes: Vec::new(),
        cleanup_sources: Vec::new(),
        excluded_scenes: scene_names(&["Scene 1", "Scene 2", "Scene 3"]),
    });
    match events.next_non_activity(Duration::from_secs(5)) {
        ObsEvent::AutoSourcesSynced {
            ok,
            changed,
            added_scenes,
            removed_scenes,
            cleanup_failed,
            message,
            ..
        } => {
            assert!(!ok, "excluded-scene failures must fail the sync: {message}");
            assert!(changed, "Scene 3 was still cleaned: {message}");
            assert!(added_scenes.is_empty());
            assert_eq!(removed_scenes, scene_names(&["Scene 3"]));
            assert!(
                cleanup_failed,
                "excluded-scene cleanup failures must flag cleanup_failed for automatic retry"
            );
            assert!(
                message.contains("could not check excluded \u{201c}Scene 1\u{201d}"),
                "{message}"
            );
            assert!(
                message.contains(
                    "could not remove 'Scene Music' from excluded \u{201c}Scene 2\u{201d}"
                ),
                "{message}"
            );
            assert!(message.contains("scene item is locked"), "{message}");
        }
        other => panic!("expected AutoSourcesSynced, got {other:?}"),
    }
    {
        let st = mock.state();
        assert_eq!(st.count_source("Scene 1", "Scene Music"), 1);
        assert_eq!(st.count_source("Scene 2", "Scene Music"), 1);
        assert_eq!(st.count_source("Scene 3", "Scene Music"), 0);
        let removals = st
            .requests
            .iter()
            .filter(|(kind, _)| kind == "RemoveSceneItem")
            .count();
        assert_eq!(
            removals, 2,
            "Scene 2 and Scene 3 removals are attempted; Scene 1 read failed"
        );
    }
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn sync_excluded_scene_is_never_added_to_even_if_listed_as_target() {
    let mut state = mock_state(&["Scene 1", "Scene 2"], "Scene 1");
    state.inputs.push(MockInput {
        name: "Scene Music".into(),
        kind: "wasapi_input_capture".into(),
        device_id: None,
    });
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));

    obs.send(ObsCommand::SyncAutoSources {
        generation: 1,
        route: AudioRoute::Cable,
        target_scenes: scene_names(&["Scene 1", "Scene 2"]),
        cleanup_scenes: Vec::new(),
        cleanup_sources: Vec::new(),
        excluded_scenes: scene_names(&["Scene 2"]),
    });
    events.expect_auto_sync(
        true,
        true,
        &["Scene 1"],
        &[],
        "Added 'Scene Music' to 1 scene (Scene 1)",
    );
    {
        let st = mock.state();
        assert_eq!(st.count_source("Scene 1", "Scene Music"), 1);
        assert_eq!(
            st.count_source("Scene 2", "Scene Music"),
            0,
            "excluded scenes are never added to"
        );
        let creates: Vec<_> = st
            .requests
            .iter()
            .filter(|(kind, _)| kind == "CreateSceneItem")
            .collect();
        assert_eq!(creates.len(), 1);
        assert_eq!(creates[0].1["sceneName"], "Scene 1");
    }
    obs.send(ObsCommand::Shutdown);
}

// ---------------------------------------------------------------------------
// Periodic plugin-kind probing
// ---------------------------------------------------------------------------

#[test]
fn plugin_kind_probe_emits_on_first_probe_and_changes_only() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.input_kinds = vec!["wasapi_input_capture".into()];
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    events.expect_plugin_kind(false);

    // The plugin becomes available in OBS: next periodic probe reports the change.
    mock.state().input_kinds = vec!["wasapi_input_capture".into(), INPUT_KIND_OBS_PLUGIN.into()];
    events.expect_plugin_kind(true);
    // Identical periodic probes emit nothing.
    events.assert_no_plugin_kind_observed(Duration::from_millis(2300));
    let probes = mock
        .state()
        .requests
        .iter()
        .filter(|(kind, _)| kind == "GetInputKindList")
        .count();
    assert!(probes >= 3, "periodic probes should keep running: {probes}");

    // Availability disappears again: reported once after the next probe.
    mock.state().input_kinds = vec!["wasapi_input_capture".into()];
    events.expect_plugin_kind(false);
    events.assert_no_plugin_kind_observed(Duration::from_millis(100));
    assert!(
        mock.state()
            .requests
            .iter()
            .filter(|(kind, _)| kind == "GetInputKindList")
            .count()
            >= 4
    );

    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_kind_probe_unknown_request_type_disables_probe_after_false_once() {
    let state = plugin_state(&["Scene 1", "Scene 2"], "Scene 1");
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1", "Scene 2"], Some("Scene 1"));
    events.expect_plugin_kind(true);

    mock.state().input_kind_list_error = Some((
        204,
        "Your request type 'GetInputKindList' is not supported.".into(),
    ));
    events.expect_plugin_kind(false);
    std::thread::sleep(Duration::from_millis(2300));
    events.assert_no_plugin_kind_observed(Duration::from_millis(100));
    {
        let st = mock.state();
        assert_eq!(
            st.requests
                .iter()
                .filter(|(kind, _)| kind == "GetInputKindList")
                .count(),
            2,
            "UnknownRequestType disables further probes this session"
        );
    }
    // The session stays alive and responsive.
    mock.push(Action::ProgramSceneChanged("Scene 2".into()));
    events.expect_current_scene("Scene 2");
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_kind_probe_unknown_on_first_probe_emits_false_once() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.input_kind_list_error = Some((
        204,
        "Your request type 'GetInputKindList' is not supported.".into(),
    ));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    events.expect_plugin_kind(false);
    std::thread::sleep(Duration::from_millis(2300));
    events.assert_no_plugin_kind_observed(Duration::from_millis(100));
    assert_eq!(
        mock.state()
            .requests
            .iter()
            .filter(|(kind, _)| kind == "GetInputKindList")
            .count(),
        1
    );
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_kind_probe_generic_failure_is_silent_and_retries() {
    let mut state = plugin_state(&["Scene 1"], "Scene 1");
    state.input_kind_list_error = Some((500, "temporary failure".into()));
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());
    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    wait_for_requests(&mock, "GetInputKindList", 1);
    events.assert_no_plugin_kind_observed(Duration::from_millis(300));

    // Once the request succeeds, availability is reported.
    mock.state().input_kind_list_error = None;
    events.expect_plugin_kind(true);
    obs.send(ObsCommand::Shutdown);
}

#[test]
fn plugin_kind_probe_is_silent_while_disconnected() {
    let mut state = mock_state(&["Scene 1"], "Scene 1");
    state.input_kinds = vec![INPUT_KIND_OBS_PLUGIN.into()];
    let mock = MockObs::start(None, state);
    let obs = spawn();
    let events = Events::new(obs.events.clone());

    // Idle before Connect: no probe is emitted.
    events.assert_no_plugin_kind_observed(Duration::from_millis(150));

    obs.send(ObsCommand::Connect(mock.config("", "Scene Music", None)));
    events.expect_connected("5.5.0");
    events.expect_scenes(&["Scene 1"], Some("Scene 1"));
    events.expect_plugin_kind(true);
    obs.send(ObsCommand::Disconnect);
    events.expect_disconnected_containing("Disconnected from OBS");
    let probes_after_disconnect = mock
        .state()
        .requests
        .iter()
        .filter(|(kind, _)| kind == "GetInputKindList")
        .count();
    std::thread::sleep(Duration::from_millis(2300));
    assert_eq!(
        mock.state()
            .requests
            .iter()
            .filter(|(kind, _)| kind == "GetInputKindList")
            .count(),
        probes_after_disconnect,
        "no plugin-kind probes while disconnected"
    );
    events.assert_no_plugin_kind_observed(Duration::from_millis(100));
    obs.send(ObsCommand::Shutdown);
}
