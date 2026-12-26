//! Pure obs-websocket v5 protocol helpers: auth, message building, parsing.
//!
//! Nothing here touches a socket or a thread, so the wire format and the auth
//! maths can be unit-tested directly. `worker.rs` is the only caller.

use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

// OpCodes (protocol.md → Message Types).
pub const OP_HELLO: u64 = 0;
pub const OP_IDENTIFY: u64 = 1;
pub const OP_IDENTIFIED: u64 = 2;
pub const OP_EVENT: u64 = 5;
pub const OP_REQUEST: u64 = 6;
pub const OP_REQUEST_RESPONSE: u64 = 7;

/// The only RPC version obs-websocket v5 has ever shipped.
pub const RPC_VERSION: u64 = 1;

/// `EventSubscription` bitmask sent in Identify:
/// General | Config | Scenes | Inputs | Transitions | Filters | Outputs |
/// SceneItems | MediaInputs | Vendors (bits 0..=9).
///
/// Covers every category OBS 28+ (obs-websocket 5.0) knows, leaves out the
/// high-volume events and the later `Ui` / `Canvases` categories. Config (bit 1)
/// and Scenes (bit 2) are the ones this app needs for `CurrentProgramSceneChanged`,
/// `SceneListChanged` and `CurrentSceneCollectionChanged`.
pub const EVENT_SUBSCRIPTIONS: u64 = 1023;

/// `RequestStatus::Success`
pub const REQUEST_SUCCESS: i64 = 100;
/// `RequestStatus::UnknownRequestType`
pub const REQUEST_UNKNOWN_TYPE: i64 = 204;
/// `RequestStatus::ResourceAlreadyExists`
pub const RESOURCE_ALREADY_EXISTS: i64 = 601;
/// `WebSocketCloseCode::AuthenticationFailed`
pub const CLOSE_AUTH_FAILED: u16 = 4009;
/// `WebSocketCloseCode::UnsupportedRpcVersion`
pub const CLOSE_UNSUPPORTED_RPC: u16 = 4010;
/// `WebSocketCloseCode::SessionInvalidated`
pub const CLOSE_SESSION_INVALIDATED: u16 = 4011;

pub const INPUT_KIND_WASAPI: &str = "wasapi_input_capture";
pub const MONITOR_NONE: &str = "OBS_MONITORING_TYPE_NONE";

pub const EVENT_PROGRAM_SCENE_CHANGED: &str = "CurrentProgramSceneChanged";
pub const EVENT_SCENE_LIST_CHANGED: &str = "SceneListChanged";
pub const EVENT_SCENE_COLLECTION_CHANGED: &str = "CurrentSceneCollectionChanged";

/// obs-websocket v5 authentication string:
/// `base64(sha256(base64(sha256(password + salt)) + challenge))`.
///
/// Both hashes are SHA-256 (protocol.md → "Creating an authentication string").
pub fn compute_auth(password: &str, salt: &str, challenge: &str) -> String {
    let secret = base64_sha256(&[password, salt]);
    base64_sha256(&[&secret, challenge])
}

fn base64_sha256(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthChallenge {
    pub challenge: String,
    pub salt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    /// The obs-websocket protocol version (`obsWebSocketVersion`, e.g. "5.5.0"),
    /// not the OBS Studio version.
    pub obs_web_socket_version: String,
    pub rpc_version: u64,
    pub authentication: Option<AuthChallenge>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseStatus {
    pub result: bool,
    pub code: i64,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub request_type: String,
    pub request_id: String,
    pub status: ResponseStatus,
    /// `responseData`, or `Value::Null` when OBS sent none.
    pub data: Value,
}

impl Response {
    /// True when OBS reports the request succeeded (`result: true`, code 100).
    pub fn is_ok(&self) -> bool {
        self.status.result && self.status.code == REQUEST_SUCCESS
    }

    /// Human-readable failure text: OBS's comment when there is one, plus the code.
    pub fn error_text(&self) -> String {
        match self
            .status
            .comment
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            Some(comment) => format!("{comment} (code {})", self.status.code),
            None => format!("OBS error code {}", self.status.code),
        }
    }

    /// True when OBS refused because the resource already exists. Some OBS builds
    /// only say so in the comment, so both the code and the text are checked.
    pub fn is_already_exists(&self) -> bool {
        !self.status.result
            && (self.status.code == RESOURCE_ALREADY_EXISTS
                || self
                    .status
                    .comment
                    .as_deref()
                    .is_some_and(|c| c.to_ascii_lowercase().contains("already exist")))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Hello(Hello),
    Identified {
        negotiated_rpc_version: u64,
    },
    /// Op 2 without a negotiated RPC version, or carrying an error text.
    IdentifyRejected {
        message: String,
    },
    Event {
        event_type: String,
        event_data: Value,
    },
    Response(Response),
    Other {
        op: u64,
    },
}

/// Parses one text frame received from OBS.
pub fn parse_message(text: &str) -> Result<Incoming, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let op = value
        .get("op")
        .and_then(Value::as_u64)
        .ok_or("missing numeric 'op'")?;
    let d = value.get("d").cloned().unwrap_or(Value::Null);

    match op {
        OP_HELLO => Ok(Incoming::Hello(parse_hello(&d))),
        OP_IDENTIFIED => match d.get("negotiatedRpcVersion").and_then(Value::as_u64) {
            Some(negotiated_rpc_version) => Ok(Incoming::Identified {
                negotiated_rpc_version,
            }),
            None => {
                let message = ["message", "error", "comment"]
                    .iter()
                    .find_map(|key| d.get(*key).and_then(Value::as_str))
                    .map(str::to_owned)
                    .unwrap_or_else(|| "OBS did not accept the Identify message".to_owned());
                Ok(Incoming::IdentifyRejected { message })
            }
        },
        OP_EVENT => {
            let event_type = d
                .get("eventType")
                .and_then(Value::as_str)
                .ok_or("event without 'eventType'")?
                .to_owned();
            let event_data = d.get("eventData").cloned().unwrap_or(Value::Null);
            Ok(Incoming::Event {
                event_type,
                event_data,
            })
        }
        OP_REQUEST_RESPONSE => {
            let request_type = d
                .get("requestType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let request_id = d
                .get("requestId")
                .and_then(Value::as_str)
                .ok_or("response without 'requestId'")?
                .to_owned();
            let status_value = d
                .get("requestStatus")
                .ok_or("response without 'requestStatus'")?;
            let status = ResponseStatus {
                result: status_value
                    .get("result")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                code: status_value
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                comment: status_value
                    .get("comment")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            let data = d.get("responseData").cloned().unwrap_or(Value::Null);
            Ok(Incoming::Response(Response {
                request_type,
                request_id,
                status,
                data,
            }))
        }
        other => Ok(Incoming::Other { op: other }),
    }
}

fn parse_hello(d: &Value) -> Hello {
    let authentication = d.get("authentication").and_then(|auth| {
        let challenge = auth.get("challenge").and_then(Value::as_str)?;
        let salt = auth.get("salt").and_then(Value::as_str)?;
        Some(AuthChallenge {
            challenge: challenge.to_owned(),
            salt: salt.to_owned(),
        })
    });
    Hello {
        obs_web_socket_version: d
            .get("obsWebSocketVersion")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        rpc_version: d
            .get("rpcVersion")
            .and_then(Value::as_u64)
            .unwrap_or(RPC_VERSION),
        authentication,
    }
}

/// Op 1 Identify for a Hello. Includes `authentication` only when OBS asked for it.
pub fn build_identify(hello: &Hello, password: &str) -> Value {
    let mut d = Map::new();
    // Protocol: when the server speaks a newer RPC version, answer with our closest
    // supported one. This client only speaks RPC 1, so that is 1 for every real server.
    let rpc_version = hello.rpc_version.clamp(1, RPC_VERSION);
    d.insert("rpcVersion".into(), json!(rpc_version));
    d.insert("eventSubscriptions".into(), json!(EVENT_SUBSCRIPTIONS));
    if let Some(auth) = &hello.authentication {
        d.insert(
            "authentication".into(),
            Value::String(compute_auth(password, &auth.salt, &auth.challenge)),
        );
    }
    json!({ "op": OP_IDENTIFY, "d": Value::Object(d) })
}

/// Op 6 Request. `request_data` is omitted when `None`.
pub fn build_request(request_type: &str, request_id: &str, request_data: Option<Value>) -> Value {
    let mut d = Map::new();
    d.insert("requestType".into(), Value::String(request_type.to_owned()));
    d.insert("requestId".into(), Value::String(request_id.to_owned()));
    if let Some(data) = request_data {
        d.insert("requestData".into(), data);
    }
    json!({ "op": OP_REQUEST, "d": Value::Object(d) })
}

/// Scene names from `GetSceneList`'s `responseData`, in OBS UI order.
///
/// obs-websocket lists scenes in reverse of the UI list (the bottom scene first),
/// so this reverses them to match what the streamer sees in OBS.
pub fn parse_scene_names(scene_list_data: &Value) -> Vec<String> {
    let mut names: Vec<String> = scene_list_data
        .get("scenes")
        .and_then(Value::as_array)
        .map(|scenes| {
            scenes
                .iter()
                .filter_map(|scene| {
                    scene
                        .get("sceneName")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    names.reverse();
    names
}

/// Current program scene name from `GetCurrentProgramScene` (or, as a fallback,
/// from `GetSceneList`, which carries `currentProgramSceneName` too).
pub fn parse_current_scene(data: &Value) -> Option<String> {
    data.get("sceneName")
        .or_else(|| data.get("currentProgramSceneName"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Number of audio tracks OBS offers for an input (`1..=6`).
pub const AUDIO_TRACK_COUNT: u8 = 6;

/// `SetInputAudioTracks` `inputAudioTracks` map for all six OBS track keys:
/// `{"1": true, "2": false, ..., "6": false}`. Only tracks in `1..=6` can be true.
pub fn audio_tracks_payload(tracks: &[u8]) -> Value {
    let mut map = Map::new();
    for track in 1..=AUDIO_TRACK_COUNT {
        map.insert(track.to_string(), Value::Bool(tracks.contains(&track)));
    }
    Value::Object(map)
}

/// Parses `GetInputAudioTracks`'s `responseData.inputAudioTracks` map (`{"1": true, ...}`)
/// into the sorted list of enabled tracks (`1..=6`). Returns `None` when the response
/// has no `inputAudioTracks` object (malformed / unsupported server).
pub fn parse_input_audio_tracks(data: &Value) -> Option<Vec<u8>> {
    let map = data.get("inputAudioTracks")?.as_object()?;
    let mut tracks: Vec<u8> = Vec::new();
    for (key, value) in map {
        let Ok(track) = key.parse::<u8>() else {
            continue;
        };
        if (1..=AUDIO_TRACK_COUNT).contains(&track) && value.as_bool() == Some(true) {
            tracks.push(track);
        }
    }
    tracks.sort_unstable();
    tracks.dedup();
    Some(tracks)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputInfo {
    pub name: String,
    pub kind: String,
    pub unversioned_kind: Option<String>,
}

impl InputInfo {
    /// True when the input is of `kind`, whether OBS reported the versioned
    /// (`wasapi_input_capture_v2`) or unversioned kind.
    pub fn is_kind(&self, kind: &str) -> bool {
        self.kind == kind || self.unversioned_kind.as_deref() == Some(kind)
    }
}

/// Inputs from `GetInputList`'s `responseData`.
pub fn parse_input_list(data: &Value) -> Vec<InputInfo> {
    data.get("inputs")
        .and_then(Value::as_array)
        .map(|inputs| {
            inputs
                .iter()
                .filter_map(|input| {
                    let name = input.get("inputName").and_then(Value::as_str)?;
                    Some(InputInfo {
                        name: name.to_owned(),
                        kind: input
                            .get("inputKind")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        unversioned_kind: input
                            .get("unversionedInputKind")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One scene item from `GetSceneItemList`'s `responseData`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneItemInfo {
    pub source_name: String,
    pub scene_item_id: i64,
    /// `sceneItemEnabled`; defaults to `true` when OBS omits the field.
    pub enabled: bool,
}

/// Scene items from `GetSceneItemList`'s `responseData`.
///
/// Entries without a string `sourceName` or a numeric `sceneItemId` are skipped:
/// without an id an item can neither be addressed nor re-enabled, and without a
/// name it cannot be recognized. A missing `sceneItemEnabled` counts as enabled.
pub fn parse_scene_items(data: &Value) -> Vec<SceneItemInfo> {
    data.get("sceneItems")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let source_name = item.get("sourceName").and_then(Value::as_str)?;
                    let scene_item_id = item.get("sceneItemId").and_then(Value::as_i64)?;
                    Some(SceneItemInfo {
                        source_name: source_name.to_owned(),
                        scene_item_id,
                        enabled: item
                            .get("sceneItemEnabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(true),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `sceneName` of a `CurrentProgramSceneChanged` event.
pub fn parse_program_scene_changed(event_data: &Value) -> Option<String> {
    event_data
        .get("sceneName")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Friendly text for a WebSocket close frame sent by OBS.
pub fn describe_close(code: u16, reason: &str) -> String {
    let reason = reason.trim();
    match code {
        CLOSE_AUTH_FAILED => "Authentication failed: check the OBS WebSocket password".to_owned(),
        CLOSE_UNSUPPORTED_RPC => "OBS rejected the WebSocket RPC version (unsupported)".to_owned(),
        CLOSE_SESSION_INVALIDATED => "OBS closed the connection: session invalidated".to_owned(),
        _ if reason.is_empty() => format!("OBS closed the connection (code {code})"),
        _ => format!("OBS closed the connection (code {code}: {reason})"),
    }
}
