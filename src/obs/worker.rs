//! The single background thread that owns the obs-websocket connection.
//!
//! Design:
//! - One blocking `tungstenite` client (`WebSocket<TcpStream>`) with a short
//!   (100 ms) socket read timeout. A read timeout means "no frame right now",
//!   never "disconnected", so commands from the main thread are picked up
//!   between polls (at worst ~100 ms of latency, and immediately while waiting
//!   out a reconnect backoff).
//! - Requests are answered synchronously: we send op 6 and pump the socket
//!   (handling events and commands) until the matching op 7 arrives. Events
//!   never trigger nested requests: they only set flags or emit events.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use serde_json::{json, Map, Value};
use tungstenite::error::ProtocolError;
use tungstenite::handshake::HandshakeError;
use tungstenite::protocol::CloseFrame;
use tungstenite::{Error as WsError, Message, WebSocket};

use super::protocol::{self, Incoming, Response};
use super::{ObsCommand, ObsConfig, ObsEvent};

/// Socket read timeout while connected: also the worst-case command latency.
const READ_POLL: Duration = Duration::from_millis(100);
/// TCP connect timeout per resolved address.
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long OBS gets to send Hello / Identified during the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a single request may wait for its response.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const BACKOFF_START_MS: u64 = 500;
const BACKOFF_MAX_MS: u64 = 8_000;
const NOT_CONNECTED: &str = "Not connected to OBS";

pub(crate) fn run(cmd_rx: Receiver<ObsCommand>, ev_tx: Sender<ObsEvent>) {
    let mut worker = Worker {
        cmd_rx,
        ev_tx,
        config: None,
        backoff_ms: BACKOFF_START_MS,
        deferred: VecDeque::new(),
    };
    worker.main_loop();
}

/// Why an active session ended.
enum SessionExit {
    /// Connection dropped or handshake failed; keep retrying with backoff.
    Lost(String),
    /// User asked to disconnect; stop retrying.
    Disconnect,
    /// A new `Connect` arrived; start over with this config.
    Reconnect(ObsConfig),
    /// Worker thread should exit.
    Shutdown,
}

enum RequestOutcome {
    Ok(Response),
    /// OBS answered with `requestStatus.result == false`.
    Failed(Response),
    Timeout,
    Exit(SessionExit),
}

/// Result of a request where an OBS-level refusal is a normal, recoverable outcome.
enum CallResult {
    Ok(Response),
    Failed(Response),
    Timeout,
    Exit(SessionExit),
}

#[derive(Default)]
struct SessionFlags {
    /// Set by `SceneListChanged` / `CurrentSceneCollectionChanged`; acted on by the session loop.
    refresh_scenes: bool,
}

struct Session {
    ws: WebSocket<TcpStream>,
    /// obs-websocket protocol version from the Hello message (`obsWebSocketVersion`,
    /// e.g. "5.5.0") — not the OBS Studio version. Reported as `Connected.version`.
    hello_version: String,
    next_request_id: u64,
}

impl Session {
    fn send_json(&mut self, value: &Value) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
        self.ws.send(Message::text(text)).map_err(|e| e.to_string())
    }

    fn close_best_effort(&mut self) {
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
    }
}

/// One `ws.read()` outcome, with the three error classes this worker cares about split out.
enum Frame {
    Message(Message),
    /// Socket read timeout: nothing arrived in this poll window.
    Timeout,
    /// Connection closed (clean close frame, or the peer went away).
    Closed(String),
    /// Any other connection error.
    Error(String),
}

fn is_poll_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

fn read_message(ws: &mut WebSocket<TcpStream>) -> Frame {
    match ws.read() {
        Ok(message) => Frame::Message(message),
        Err(WsError::Io(error)) if is_poll_timeout(&error) => Frame::Timeout,
        Err(WsError::ConnectionClosed) | Err(WsError::AlreadyClosed) => {
            Frame::Closed("OBS closed the connection".to_owned())
        }
        Err(WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => {
            Frame::Closed("OBS closed the connection".to_owned())
        }
        Err(WsError::Io(error)) => Frame::Error(format!("Connection to OBS lost: {error}")),
        Err(other) => Frame::Error(format!("Connection to OBS lost: {other}")),
    }
}

fn describe_close_frame(frame: Option<CloseFrame>) -> String {
    match frame {
        Some(frame) => protocol::describe_close(u16::from(frame.code), frame.reason.as_str()),
        None => "OBS closed the connection".to_owned(),
    }
}

enum WaitResult {
    Timeout,
    Reconnect(ObsConfig),
    Disconnected,
    Shutdown,
}

enum IdleResult {
    Continue,
    Exit,
}

struct Worker {
    cmd_rx: Receiver<ObsCommand>,
    ev_tx: Sender<ObsEvent>,
    /// Current connection target. `None` = idle, waiting for a `Connect`.
    config: Option<ObsConfig>,
    /// Delay before the next reconnect attempt (500 → 1000 → 2000 → 4000 → 8000 ms).
    backoff_ms: u64,
    /// `RefreshScenes` / `SetupSource` that arrived while a request was in flight.
    deferred: VecDeque<ObsCommand>,
}

impl Worker {
    fn emit(&self, event: ObsEvent) {
        let _ = self.ev_tx.send(event);
    }

    fn log(&self, message: impl Into<String>) {
        self.emit(ObsEvent::Log {
            message: message.into(),
        });
    }

    fn main_loop(&mut self) {
        loop {
            let Some(config) = self.config.clone() else {
                // Idle: sleep on the command channel until someone asks us to connect.
                match self.cmd_rx.recv() {
                    Ok(cmd) => {
                        if matches!(self.handle_idle_command(cmd), IdleResult::Exit) {
                            return;
                        }
                        continue;
                    }
                    Err(_) => return, // handle dropped
                }
            };

            // --- Connection attempt ---
            let mut session = match open_session(&config) {
                Ok(session) => session,
                Err(reason) => {
                    self.emit(ObsEvent::Disconnected { reason });
                    match self.wait_backoff() {
                        WaitResult::Timeout => {
                            self.backoff_ms = (self.backoff_ms * 2).min(BACKOFF_MAX_MS);
                        }
                        WaitResult::Reconnect(cfg) => {
                            self.config = Some(cfg);
                            self.backoff_ms = BACKOFF_START_MS;
                        }
                        WaitResult::Disconnected => {
                            self.config = None;
                            self.backoff_ms = BACKOFF_START_MS;
                        }
                        WaitResult::Shutdown => return,
                    }
                    continue;
                }
            };

            // --- Active session ---
            let (exit, healthy) = self.run_session(&mut session, &config);
            session.close_best_effort();
            drop(session);

            // Only a session that completed the handshake and the initial scene
            // fetch counts as healthy, so a server that accepts and immediately
            // drops us cannot cause a tight reconnect loop.
            if healthy {
                self.backoff_ms = BACKOFF_START_MS;
            }

            match exit {
                SessionExit::Shutdown => return,
                SessionExit::Disconnect => {
                    self.emit(ObsEvent::Disconnected {
                        reason: "Disconnected from OBS".to_owned(),
                    });
                    self.config = None;
                    self.backoff_ms = BACKOFF_START_MS;
                    self.deferred.clear();
                }
                SessionExit::Reconnect(cfg) => {
                    // Deferred commands survive: they are replayed in the new session.
                    self.emit(ObsEvent::Disconnected {
                        reason: "Reconnecting to OBS with new settings".to_owned(),
                    });
                    self.config = Some(cfg);
                    self.backoff_ms = BACKOFF_START_MS;
                }
                SessionExit::Lost(reason) => {
                    self.emit(ObsEvent::Disconnected { reason });
                    match self.wait_backoff() {
                        WaitResult::Timeout => {
                            self.backoff_ms = (self.backoff_ms * 2).min(BACKOFF_MAX_MS);
                        }
                        WaitResult::Reconnect(cfg) => {
                            self.config = Some(cfg);
                            self.backoff_ms = BACKOFF_START_MS;
                        }
                        WaitResult::Disconnected => {
                            self.config = None;
                            self.backoff_ms = BACKOFF_START_MS;
                        }
                        WaitResult::Shutdown => return,
                    }
                }
            }
        }
    }

    fn handle_idle_command(&mut self, cmd: ObsCommand) -> IdleResult {
        match cmd {
            ObsCommand::Connect(cfg) => {
                self.config = Some(cfg);
                self.backoff_ms = BACKOFF_START_MS;
                IdleResult::Continue
            }
            ObsCommand::Shutdown => IdleResult::Exit,
            ObsCommand::SetupSource => {
                self.emit(ObsEvent::SetupResult {
                    ok: false,
                    message: NOT_CONNECTED.to_owned(),
                });
                IdleResult::Continue
            }
            ObsCommand::Disconnect | ObsCommand::RefreshScenes => IdleResult::Continue,
        }
    }

    /// Waits out the current backoff delay while still reacting to commands.
    fn wait_backoff(&mut self) -> WaitResult {
        let deadline = Instant::now() + Duration::from_millis(self.backoff_ms);
        loop {
            let now = Instant::now();
            if now >= deadline {
                return WaitResult::Timeout;
            }
            match self.cmd_rx.recv_timeout(deadline - now) {
                Ok(ObsCommand::Connect(cfg)) => return WaitResult::Reconnect(cfg),
                Ok(ObsCommand::Disconnect) => return WaitResult::Disconnected,
                Ok(ObsCommand::Shutdown) => return WaitResult::Shutdown,
                Ok(ObsCommand::SetupSource) => self.emit(ObsEvent::SetupResult {
                    ok: false,
                    message: NOT_CONNECTED.to_owned(),
                }),
                Ok(ObsCommand::RefreshScenes) => {}
                Err(RecvTimeoutError::Timeout) => return WaitResult::Timeout,
                Err(RecvTimeoutError::Disconnected) => return WaitResult::Shutdown,
            }
        }
    }

    /// Runs an identified session until it ends. Returns the exit reason and
    /// whether the session ever got a working snapshot (used to reset backoff).
    fn run_session(&mut self, session: &mut Session, config: &ObsConfig) -> (SessionExit, bool) {
        // `hello_version` is the obs-websocket protocol version from Hello, not the
        // OBS Studio version; the core/UI label it accordingly.
        self.emit(ObsEvent::Connected {
            version: session.hello_version.clone(),
        });

        let mut flags = SessionFlags::default();
        let mut healthy = false;

        // Initial scene snapshot.
        match self.fetch_scenes(session, &mut flags) {
            Ok(()) => healthy = true,
            Err(exit) => return (exit, healthy),
        }

        loop {
            if let Some(exit) = self.handle_session_commands(session, config, &mut flags) {
                return (exit, healthy);
            }
            if flags.refresh_scenes {
                match self.fetch_scenes(session, &mut flags) {
                    Ok(()) => healthy = true,
                    Err(exit) => return (exit, healthy),
                }
                continue;
            }

            // Short read timeout: commands are polled ~10 times a second while idle.
            match read_message(&mut session.ws) {
                Frame::Message(Message::Text(text)) => {
                    self.handle_server_text(text.as_str(), None, &mut flags);
                }
                Frame::Message(Message::Close(frame)) => {
                    return (SessionExit::Lost(describe_close_frame(frame)), healthy);
                }
                Frame::Message(_) => {} // pings answered by tungstenite; pongs/binary ignored
                Frame::Timeout => {}
                Frame::Closed(reason) | Frame::Error(reason) => {
                    return (SessionExit::Lost(reason), healthy);
                }
            }
        }
    }

    /// Drains queued commands inside a session. Returns `Some(exit)` when the
    /// session must end, `None` to keep going.
    fn handle_session_commands(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
    ) -> Option<SessionExit> {
        loop {
            let cmd = match self.deferred.pop_front() {
                Some(cmd) => cmd,
                None => match self.cmd_rx.try_recv() {
                    Ok(cmd) => cmd,
                    Err(TryRecvError::Empty) => return None,
                    Err(TryRecvError::Disconnected) => return Some(SessionExit::Shutdown),
                },
            };
            match cmd {
                ObsCommand::Shutdown => return Some(SessionExit::Shutdown),
                ObsCommand::Disconnect => return Some(SessionExit::Disconnect),
                ObsCommand::Connect(cfg) => return Some(SessionExit::Reconnect(cfg)),
                ObsCommand::RefreshScenes => {
                    if let Err(exit) = self.fetch_scenes(session, flags) {
                        return Some(exit);
                    }
                }
                ObsCommand::SetupSource => {
                    if let Err(exit) = self.setup_source(session, config, flags) {
                        return Some(exit);
                    }
                }
            }
        }
    }

    /// Processes one text frame from OBS. Events are emitted/set as flags;
    /// a response is returned only when its id matches `awaited`.
    fn handle_server_text(
        &mut self,
        text: &str,
        awaited: Option<&str>,
        flags: &mut SessionFlags,
    ) -> Option<Response> {
        match protocol::parse_message(text) {
            Ok(Incoming::Response(response)) => {
                if awaited == Some(response.request_id.as_str()) {
                    Some(response)
                } else {
                    // Answer to a request that already timed out; nothing waits for it.
                    self.log(format!(
                        "Ignored a late {} response from OBS",
                        response.request_type
                    ));
                    None
                }
            }
            Ok(Incoming::Event {
                event_type,
                event_data,
            }) => {
                match event_type.as_str() {
                    protocol::EVENT_PROGRAM_SCENE_CHANGED => {
                        if let Some(scene) = protocol::parse_program_scene_changed(&event_data) {
                            self.emit(ObsEvent::CurrentScene { scene });
                        }
                    }
                    protocol::EVENT_SCENE_LIST_CHANGED
                    | protocol::EVENT_SCENE_COLLECTION_CHANGED => {
                        flags.refresh_scenes = true;
                    }
                    _ => {}
                }
                None
            }
            Ok(Incoming::Other { op }) => {
                self.log(format!("Ignored an unknown OBS message (op {op})"));
                None
            }
            Ok(_) => None, // stray Hello/Identified outside the handshake
            Err(error) => {
                self.log(format!("Ignored an unreadable message from OBS: {error}"));
                None
            }
        }
    }

    /// Sends one op 6 request and pumps the socket until its op 7 response arrives.
    ///
    /// While waiting: events are processed as usual, `RefreshScenes` /
    /// `SetupSource` are deferred until this request finishes, and
    /// `Connect` / `Disconnect` / `Shutdown` abort the wait immediately.
    fn request(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        request_type: &str,
        data: Option<Value>,
    ) -> RequestOutcome {
        let request_id = session.next_request_id.to_string();
        session.next_request_id += 1;

        let message = protocol::build_request(request_type, &request_id, data);
        if let Err(error) = session.send_json(&message) {
            self.deferred.clear();
            return RequestOutcome::Exit(SessionExit::Lost(format!(
                "Connection to OBS was lost while sending {request_type}: {error}"
            )));
        }

        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            // Commands keep flowing while we wait.
            loop {
                match self.cmd_rx.try_recv() {
                    Ok(ObsCommand::Shutdown) => {
                        self.deferred.clear();
                        return RequestOutcome::Exit(SessionExit::Shutdown);
                    }
                    Ok(ObsCommand::Disconnect) => {
                        self.deferred.clear();
                        return RequestOutcome::Exit(SessionExit::Disconnect);
                    }
                    Ok(ObsCommand::Connect(cfg)) => {
                        self.deferred.clear();
                        return RequestOutcome::Exit(SessionExit::Reconnect(cfg));
                    }
                    Ok(cmd) => self.deferred.push_back(cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.deferred.clear();
                        return RequestOutcome::Exit(SessionExit::Shutdown);
                    }
                }
            }

            if Instant::now() >= deadline {
                return RequestOutcome::Timeout;
            }

            match read_message(&mut session.ws) {
                Frame::Message(Message::Text(text)) => {
                    if let Some(response) =
                        self.handle_server_text(text.as_str(), Some(&request_id), flags)
                    {
                        return if response.is_ok() {
                            RequestOutcome::Ok(response)
                        } else {
                            RequestOutcome::Failed(response)
                        };
                    }
                }
                Frame::Message(Message::Close(frame)) => {
                    self.deferred.clear();
                    return RequestOutcome::Exit(SessionExit::Lost(describe_close_frame(frame)));
                }
                Frame::Message(_) => {}
                Frame::Timeout => {}
                Frame::Closed(reason) | Frame::Error(reason) => {
                    self.deferred.clear();
                    return RequestOutcome::Exit(SessionExit::Lost(reason));
                }
            }
        }
    }

    fn call(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        request_type: &str,
        data: Option<Value>,
    ) -> CallResult {
        match self.request(session, flags, request_type, data) {
            RequestOutcome::Ok(response) => CallResult::Ok(response),
            RequestOutcome::Failed(response) => CallResult::Failed(response),
            RequestOutcome::Timeout => CallResult::Timeout,
            RequestOutcome::Exit(exit) => CallResult::Exit(exit),
        }
    }

    /// `GetSceneList` + `GetCurrentProgramScene` → `ObsEvent::Scenes`.
    ///
    /// OBS-level failures are logged and do not end the session; only
    /// `Err(exit)` means the session is over.
    fn fetch_scenes(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
    ) -> Result<(), SessionExit> {
        flags.refresh_scenes = false;

        let list = match self.call(session, flags, "GetSceneList", None) {
            CallResult::Ok(response) => response,
            CallResult::Failed(response) => {
                self.log(format!(
                    "Could not get the OBS scene list: {}",
                    response.error_text()
                ));
                return Ok(());
            }
            CallResult::Timeout => {
                self.log("OBS did not answer GetSceneList in time");
                return Ok(());
            }
            CallResult::Exit(exit) => return Err(exit),
        };
        let scenes = protocol::parse_scene_names(&list.data);
        let list_current = list
            .data
            .get("currentProgramSceneName")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let mut current = None;
        match self.call(session, flags, "GetCurrentProgramScene", None) {
            CallResult::Ok(response) => current = protocol::parse_current_scene(&response.data),
            CallResult::Failed(response) => self.log(format!(
                "Could not get the current OBS scene: {}",
                response.error_text()
            )),
            CallResult::Timeout => self.log("OBS did not answer GetCurrentProgramScene in time"),
            CallResult::Exit(exit) => {
                // Publish the list we already have before the session ends.
                self.emit(ObsEvent::Scenes {
                    scenes,
                    current: list_current,
                });
                return Err(exit);
            }
        }

        self.emit(ObsEvent::Scenes {
            scenes,
            current: current.or(list_current),
        });
        Ok(())
    }

    /// `ObsCommand::SetupSource`: always emits exactly one `SetupResult` (unless
    /// the worker is shutting down). `Err(exit)` means the session ended.
    fn setup_source(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
    ) -> Result<(), SessionExit> {
        match self.setup_steps(session, config, flags) {
            Ok(Ok(message)) => {
                self.emit(ObsEvent::SetupResult { ok: true, message });
                Ok(())
            }
            Ok(Err(message)) => {
                self.emit(ObsEvent::SetupResult { ok: false, message });
                Ok(())
            }
            Err(SessionExit::Shutdown) => Err(SessionExit::Shutdown),
            Err(exit) => {
                let message = match &exit {
                    SessionExit::Lost(reason) => {
                        format!("Connection to OBS was lost during setup: {reason}")
                    }
                    SessionExit::Disconnect => "Disconnected from OBS during setup".to_owned(),
                    SessionExit::Reconnect(_) => {
                        "Reconnecting to OBS; setup cancelled, try again".to_owned()
                    }
                    SessionExit::Shutdown => unreachable!("handled above"),
                };
                self.emit(ObsEvent::SetupResult { ok: false, message });
                Err(exit)
            }
        }
    }

    /// The setup sequence. `Ok(Ok(message))` = success, `Ok(Err(message))` = a
    /// reportable failure, `Err(exit)` = the session ended mid-way.
    fn setup_steps(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
    ) -> Result<Result<String, String>, SessionExit> {
        let source_name = config.source_name.trim();
        let name = if source_name.is_empty() {
            "Scene Music"
        } else {
            source_name
        };
        let want_device = config
            .capture_device_id
            .as_deref()
            .map(str::trim)
            .filter(|device| !device.is_empty());

        // --- 1. Does the input already exist, and is it the right kind? ---
        let inputs = match self.call(session, flags, "GetInputList", None) {
            CallResult::Ok(response) => protocol::parse_input_list(&response.data),
            CallResult::Failed(response) => {
                return Ok(Err(format!(
                    "Could not read the OBS input list: {}",
                    response.error_text()
                )));
            }
            CallResult::Timeout => {
                return Ok(Err("OBS did not answer GetInputList in time".into()))
            }
            CallResult::Exit(exit) => return Err(exit),
        };
        let existing = inputs.iter().find(|input| input.name == name).cloned();
        if let Some(input) = &existing {
            if !input.is_kind(protocol::INPUT_KIND_WASAPI) {
                let kind = input.unversioned_kind.as_deref().unwrap_or({
                    if input.kind.is_empty() {
                        "unknown kind"
                    } else {
                        &input.kind
                    }
                });
                return Ok(Err(format!(
                    "'{name}' already exists in OBS but is not an Audio Input Capture ({kind}). Rename or remove it, or choose another source name in Settings."
                )));
            }
        }

        // --- 2. Scene list: needed both for the target scene and to cover every scene ---
        let scene_list = match self.call(session, flags, "GetSceneList", None) {
            CallResult::Ok(response) => response,
            CallResult::Failed(response) => {
                return Ok(Err(format!(
                    "Could not read the OBS scene list: {}",
                    response.error_text()
                )));
            }
            CallResult::Timeout => {
                return Ok(Err("OBS did not answer GetSceneList in time".into()))
            }
            CallResult::Exit(exit) => return Err(exit),
        };
        let scenes = protocol::parse_scene_names(&scene_list.data);
        if scenes.is_empty() {
            return Ok(Err(format!("OBS has no scenes to put '{name}' in.")));
        }
        let list_current = scene_list
            .data
            .get("currentProgramSceneName")
            .and_then(Value::as_str)
            .map(str::to_owned);

        // --- 3. Create the input, or select the capture device on the existing one ---
        let mut created = false;
        let mut created_scene: Option<String> = None;
        let mut should_set_device = false;

        match &existing {
            None => {
                // Create the input in the current program scene (falling back to a scene that exists).
                let current = match self.call(session, flags, "GetCurrentProgramScene", None) {
                    CallResult::Ok(response) => protocol::parse_current_scene(&response.data),
                    CallResult::Failed(_) | CallResult::Timeout => None,
                    CallResult::Exit(exit) => return Err(exit),
                };
                let target = current
                    .or(list_current)
                    .filter(|scene| scenes.iter().any(|known| known == scene))
                    .unwrap_or_else(|| scenes[0].clone());

                let mut data = Map::new();
                data.insert("inputName".into(), json!(name));
                data.insert("inputKind".into(), json!(protocol::INPUT_KIND_WASAPI));
                data.insert("sceneName".into(), json!(target));
                data.insert("sceneItemEnabled".into(), json!(true));
                if let Some(device) = want_device {
                    data.insert("inputSettings".into(), json!({ "device_id": device }));
                }

                match self.call(session, flags, "CreateInput", Some(Value::Object(data))) {
                    CallResult::Ok(_) => {
                        created = true;
                        created_scene = Some(target);
                    }
                    CallResult::Failed(response) if response.is_already_exists() => {
                        // Raced with someone else creating it; treat as existing.
                        should_set_device = want_device.is_some();
                    }
                    CallResult::Failed(response) => {
                        return Ok(Err(format!(
                            "Could not create '{name}' in OBS: {}",
                            response.error_text()
                        )));
                    }
                    CallResult::Timeout => {
                        return Ok(Err(format!(
                            "OBS did not answer CreateInput for '{name}' in time"
                        )));
                    }
                    CallResult::Exit(exit) => return Err(exit),
                }
            }
            Some(_) => {
                should_set_device = want_device.is_some();
            }
        }

        let mut device_updated = false;
        let mut device_error: Option<String> = None;
        if should_set_device {
            if let Some(device) = want_device {
                let data = json!({
                    "inputName": name,
                    "inputSettings": { "device_id": device },
                    "overlay": true,
                });
                match self.call(session, flags, "SetInputSettings", Some(data)) {
                    CallResult::Ok(_) => device_updated = true,
                    CallResult::Failed(response) => device_error = Some(response.error_text()),
                    CallResult::Timeout => {
                        device_error = Some("OBS did not answer SetInputSettings in time".into())
                    }
                    CallResult::Exit(exit) => return Err(exit),
                }
            }
        }

        // --- 4. Monitor type NONE, so the source never plays back into the stream mix ---
        // Best effort: failures (older/newer servers) are ignored.
        match self.call(
            session,
            flags,
            "SetInputAudioMonitorType",
            Some(json!({ "inputName": name, "monitorType": protocol::MONITOR_NONE })),
        ) {
            CallResult::Failed(response)
                if response.status.code == protocol::REQUEST_UNKNOWN_TYPE =>
            {
                // Some obs-websocket builds may only know the newer boolean variant.
                if let CallResult::Exit(exit) = self.call(
                    session,
                    flags,
                    "SetInputAudioMonitorEnabled",
                    Some(json!({ "inputName": name, "monitorEnabled": false })),
                ) {
                    return Err(exit);
                }
            }
            CallResult::Exit(exit) => return Err(exit),
            _ => {}
        }

        // --- 5. Make sure the source is an enabled scene item in every scene ---
        // Real OBS does NOT refuse duplicate scene items, so check GetSceneItemList
        // first; "already exists" errors are still tolerated for other servers.
        // An existing item can be disabled (the user unchecked it in OBS), in which
        // case it produces no audio in that scene: re-enable every disabled copy with
        // SetSceneItemEnabled before counting the scene as covered.
        let mut added = 0usize;
        let mut present = 0usize;
        let mut reenabled = 0usize;
        let mut failed: Vec<String> = Vec::new();
        let mut reenable_failed: Vec<String> = Vec::new();

        for scene in &scenes {
            if created_scene.as_deref() == Some(scene.as_str()) {
                // CreateInput already added it as an enabled item in this scene.
                present += 1;
                continue;
            }
            let items = match self.call(
                session,
                flags,
                "GetSceneItemList",
                Some(json!({ "sceneName": scene })),
            ) {
                CallResult::Ok(response) => protocol::parse_scene_items(&response.data),
                CallResult::Failed(_) | CallResult::Timeout => Vec::new(),
                CallResult::Exit(exit) => return Err(exit),
            };
            let matching: Vec<_> = items
                .iter()
                .filter(|item| item.source_name == name)
                .collect();
            if !matching.is_empty() {
                present += 1;
                let mut scene_reenabled = false;
                let mut scene_error: Option<String> = None;
                for item in matching.iter().filter(|item| !item.enabled) {
                    let data = json!({
                        "sceneName": scene,
                        "sceneItemId": item.scene_item_id,
                        "sceneItemEnabled": true,
                    });
                    match self.call(session, flags, "SetSceneItemEnabled", Some(data)) {
                        CallResult::Ok(_) => scene_reenabled = true,
                        CallResult::Failed(response)
                            if response.status.code == protocol::REQUEST_UNKNOWN_TYPE =>
                        {
                            scene_error.get_or_insert_with(|| {
                                "this OBS WebSocket version lacks SetSceneItemEnabled".to_owned()
                            });
                        }
                        CallResult::Failed(response) => {
                            scene_error.get_or_insert_with(|| response.error_text());
                        }
                        CallResult::Timeout => {
                            scene_error.get_or_insert_with(|| {
                                "OBS did not answer SetSceneItemEnabled in time".to_owned()
                            });
                        }
                        CallResult::Exit(exit) => return Err(exit),
                    }
                }
                if scene_reenabled {
                    reenabled += 1;
                }
                if let Some(reason) = scene_error {
                    reenable_failed.push(format!("{scene} ({reason})"));
                }
                continue;
            }

            let data = json!({
                "sceneName": scene,
                "sourceName": name,
                "sceneItemEnabled": true,
            });
            match self.call(session, flags, "CreateSceneItem", Some(data)) {
                CallResult::Ok(_) => {
                    added += 1;
                    present += 1;
                }
                CallResult::Failed(response) if response.is_already_exists() => present += 1,
                CallResult::Failed(response)
                    if response.status.code == protocol::REQUEST_UNKNOWN_TYPE =>
                {
                    failed.push(format!(
                        "{scene} (this OBS WebSocket version lacks CreateSceneItem)"
                    ));
                }
                CallResult::Failed(response) => {
                    failed.push(format!("{scene} ({})", response.error_text()));
                }
                CallResult::Timeout => failed.push(format!("{scene} (no answer from OBS)")),
                CallResult::Exit(exit) => return Err(exit),
            }
        }

        // --- 6. One-line summary ---
        let total = scenes.len();
        let mut parts: Vec<String> = Vec::new();
        parts.push(if created {
            if want_device.is_some() {
                format!("Created '{name}' on the selected capture device")
            } else {
                format!("Created '{name}'")
            }
        } else if device_updated {
            format!("Updated '{name}' on the selected capture device")
        } else {
            format!("'{name}' already exists")
        });
        if let Some(error) = &device_error {
            parts.push(format!("could not set the capture device ({error})"));
        }
        if failed.is_empty() && reenable_failed.is_empty() {
            let reenabled_note = if reenabled > 0 {
                Some(format!("re-enabled it in {}", scene_count(reenabled)))
            } else {
                None
            };
            if created || added == total {
                parts.push(format!("added it to {}", scene_count(total)));
            } else if added == 0 {
                if let Some(note) = reenabled_note {
                    parts.push(format!("it is already in {}; {note}", scene_count(total)));
                } else {
                    parts.push(format!("it is already in {}", scene_count(total)));
                }
            } else {
                let unit = if added == 1 { "scene" } else { "scenes" };
                let base = format!("added it to {added} more {unit} (now in all {total})");
                match reenabled_note {
                    Some(note) => parts.push(format!("{base}; {note}")),
                    None => parts.push(base),
                }
            }
        } else {
            parts.push(format!("it is in {present} of {total} scenes"));
            if !failed.is_empty() {
                parts.push(format!(
                    "could not add it to {}: {}",
                    failed.len(),
                    failed.join(", ")
                ));
            }
            if !reenable_failed.is_empty() {
                parts.push(format!(
                    "could not re-enable it in {}: {}",
                    scene_count(reenable_failed.len()),
                    reenable_failed.join(", ")
                ));
            }
        }
        if want_device.is_none() {
            parts.push(format!(
                "select \"CABLE Output\" as the device for '{name}' in OBS (Source Properties) if it is not set yet"
            ));
        }

        let ok = failed.is_empty() && reenable_failed.is_empty() && device_error.is_none();
        let message = format!("{}.", parts.join("; "));
        Ok(if ok { Ok(message) } else { Err(message) })
    }
}

fn scene_count(count: usize) -> String {
    if count == 1 {
        "1 scene".to_owned()
    } else {
        format!("{count} scenes")
    }
}

fn tcp_connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let addresses: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("Could not resolve OBS host '{host}': {error}"))?
        .collect();
    if addresses.is_empty() {
        return Err(format!("OBS host '{host}' resolved to no addresses"));
    }
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, TCP_CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    let detail = last_error
        .map(|error| error.to_string())
        .unwrap_or_else(|| "unknown error".to_owned());
    Err(format!(
        "Could not connect to OBS at {host}:{port} ({detail})"
    ))
}

/// TCP connect + WebSocket handshake + Hello/Identify/Identified, all bounded in time.
/// The returned socket has the short poll read timeout already applied.
fn open_session(config: &ObsConfig) -> Result<Session, String> {
    let host = config.host.trim();
    let host = if host.is_empty() { "127.0.0.1" } else { host };
    let url_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let url = format!("ws://{url_host}:{}", config.port);

    let stream = tcp_connect(host, config.port)?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));

    let (mut ws, _response) = match tungstenite::client(url.as_str(), stream) {
        Ok(pair) => pair,
        Err(HandshakeError::Failure(error)) => {
            return Err(format!(
                "OBS at {host}:{} refused the WebSocket handshake: {error}",
                config.port
            ));
        }
        Err(HandshakeError::Interrupted(_)) => {
            return Err(format!(
                "Timed out during the WebSocket handshake with OBS at {host}:{}",
                config.port
            ));
        }
    };
    // From here on every read times out after READ_POLL instead of blocking.
    let _ = ws.get_mut().set_read_timeout(Some(READ_POLL));

    // --- Hello (op 0) ---
    let hello_deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let hello = loop {
        match read_message(&mut ws) {
            Frame::Message(Message::Text(text)) => match protocol::parse_message(text.as_str()) {
                Ok(Incoming::Hello(hello)) => break hello,
                Ok(_) => continue,
                Err(error) => return Err(format!("OBS sent an unreadable Hello message: {error}")),
            },
            Frame::Message(Message::Close(frame)) => return Err(describe_close_frame(frame)),
            Frame::Message(_) => continue, // ping/pong/binary
            Frame::Timeout => {
                if Instant::now() >= hello_deadline {
                    return Err("Timed out waiting for the Hello message from OBS".to_owned());
                }
            }
            Frame::Closed(reason) | Frame::Error(reason) => return Err(reason),
        }
    };

    if hello.authentication.is_some() && config.password.is_empty() {
        ws.close(None).ok();
        return Err(
            "OBS requires a WebSocket password. Enter it in Settings (OBS → Tools → WebSocket Server Settings)."
                .to_owned(),
        );
    }

    let identify = protocol::build_identify(&hello, &config.password);
    let text = serde_json::to_string(&identify).map_err(|e| e.to_string())?;
    if let Err(error) = ws.send(Message::text(text)) {
        return Err(format!("Could not send Identify to OBS: {error}"));
    }

    // --- Identified (op 2) ---
    let identified_deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        match read_message(&mut ws) {
            Frame::Message(Message::Text(text)) => match protocol::parse_message(text.as_str()) {
                Ok(Incoming::Identified {
                    negotiated_rpc_version,
                }) => {
                    if negotiated_rpc_version != protocol::RPC_VERSION {
                        return Err(format!(
                            "OBS negotiated RPC version {negotiated_rpc_version}, but this app only speaks {}",
                            protocol::RPC_VERSION
                        ));
                    }
                    break;
                }
                Ok(Incoming::IdentifyRejected { message }) => {
                    return Err(format!("OBS rejected the connection: {message}"));
                }
                Ok(_) => continue,
                Err(error) => {
                    return Err(format!(
                        "OBS sent an unreadable message during Identify: {error}"
                    ));
                }
            },
            Frame::Message(Message::Close(frame)) => return Err(describe_close_frame(frame)),
            Frame::Message(_) => continue,
            Frame::Timeout => {
                if Instant::now() >= identified_deadline {
                    return Err(
                        "Timed out waiting for OBS to confirm the connection (Identified)"
                            .to_owned(),
                    );
                }
            }
            Frame::Closed(_) => {
                return Err(
                    "OBS closed the connection during authentication: check the WebSocket password"
                        .to_owned(),
                );
            }
            Frame::Error(reason) => return Err(reason),
        }
    }

    Ok(Session {
        ws,
        hello_version: hello.obs_web_socket_version,
        next_request_id: 1,
    })
}
