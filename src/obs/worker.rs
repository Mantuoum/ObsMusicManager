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

use crate::api::{obs_source_name, AudioRoute};

use super::protocol::{self, Incoming, Response};
use super::{
    is_plugin_input_kind, CleanupSource, ObsCommand, ObsConfig, ObsEvent, INPUT_KIND_OBS_PLUGIN,
};

/// Socket read timeout while connected: also the worst-case command latency.
const READ_POLL: Duration = Duration::from_millis(100);
/// Source watch poll interval: input presence every poll while connected.
/// Deliberately modest and constant; nothing is polled while disconnected or during
/// reconnect backoff.
const SOURCE_POLL_INTERVAL: Duration = Duration::from_millis(1500);
/// How often the top-level scene-item presence scan runs (in source polls): the
/// first poll for a route, after route/scene/source changes, and every Nth poll.
const SOURCE_PRESENCE_SCAN_EVERY: u32 = 4;
/// Per-request timeout for one source-poll request (GetInputList or one scene
/// read), so a slow server cannot stall commands or scene events for long.
const SOURCE_POLL_TIMEOUT: Duration = Duration::from_millis(750);
/// Overall time budget for one source poll: scene scans stop once it is exhausted
/// and on the first failed/timed-out scene read, so N scenes cannot stall N × 750 ms.
const SOURCE_POLL_BUDGET: Duration = Duration::from_millis(2000);
/// How often the plugin kind availability is probed (`GetInputKindList`) while
/// connected. The first probe runs right after the initial scene fetch.
const PLUGIN_KIND_POLL_INTERVAL: Duration = Duration::from_millis(2000);
/// Per-request timeout for that best-effort plugin-kind probe, so a slow server
/// cannot stall commands or scene events for long.
const PLUGIN_KIND_REQUEST_TIMEOUT: Duration = Duration::from_millis(250);
/// TCP connect timeout per resolved address.
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long OBS gets to send Hello / Identified during the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a single request may wait for its response.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// How often streaming/recording state is refreshed while connected. Kept short
/// (500 ms) so the installer streaming/recording guard never lags long.
const ACTIVITY_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Per-request timeout for those best-effort status polls, so a server that does
/// not answer them cannot stall commands or scene events for long.
const ACTIVITY_REQUEST_TIMEOUT: Duration = Duration::from_millis(250);
const BACKOFF_START_MS: u64 = 500;
const BACKOFF_MAX_MS: u64 = 8_000;
const NOT_CONNECTED: &str = "Not connected to OBS";
/// Actionable error when OBS does not list the direct source plugin input kind.
const PLUGIN_MISSING_ERROR: &str = "OBS does not list the Obs Music Manager source plugin. Install/update the bundled plugin (Settings \u{2192} OBS) or copy obs-music-manager.dll for OBS 33+ to C:\\ProgramData\\obs-studio\\plugins\\obs-music-manager\\ (portable: <OBS folder>\\plugins\\obs-music-manager\\) and restart OBS.";

pub(crate) fn run(cmd_rx: Receiver<ObsCommand>, ev_tx: Sender<ObsEvent>) {
    let mut worker = Worker {
        cmd_rx,
        ev_tx,
        config: None,
        backoff_ms: BACKOFF_START_MS,
        deferred: VecDeque::new(),
        watch_route: None,
        known_scenes: Vec::new(),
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

/// Message for a queued `SetupSource` interrupted by a session exit. `None`
/// while the worker is shutting down (queued commands emit nothing then).
fn setup_exit_message(exit: &SessionExit) -> Option<String> {
    match exit {
        SessionExit::Lost(reason) => {
            Some(format!("Connection to OBS was lost during setup: {reason}"))
        }
        SessionExit::Disconnect => Some("Disconnected from OBS during setup".to_owned()),
        SessionExit::Reconnect(_) => {
            Some("Reconnecting to OBS; setup cancelled, try again".to_owned())
        }
        SessionExit::Shutdown => None,
    }
}

/// Message for a queued `RemoveSource` interrupted by a session exit. `None`
/// while the worker is shutting down (queued commands emit nothing then).
fn removal_exit_message(exit: &SessionExit) -> Option<String> {
    match exit {
        SessionExit::Lost(reason) => Some(format!(
            "Connection to OBS was lost during source removal: {reason}"
        )),
        SessionExit::Disconnect => Some("Disconnected from OBS during source removal".to_owned()),
        SessionExit::Reconnect(_) => {
            Some("Reconnecting to OBS; source removal cancelled, try again".to_owned())
        }
        SessionExit::Shutdown => None,
    }
}

/// Message for an automatic source sync interrupted by a session exit. `None` while
/// the worker is shutting down (queued commands emit nothing then).
fn source_action_exit_message(action: &str, exit: &SessionExit) -> Option<String> {
    match exit {
        SessionExit::Lost(reason) => Some(format!(
            "Connection to OBS was lost during {action}: {reason}"
        )),
        SessionExit::Disconnect => Some(format!("Disconnected from OBS during {action}")),
        SessionExit::Reconnect(_) => Some(format!(
            "Reconnecting to OBS; {action} cancelled, try again"
        )),
        SessionExit::Shutdown => None,
    }
}

/// Result of one `SyncAutoSources` step (`AutoSourcesSynced` fields minus
/// `generation`, `route` and `cleanup_failed`).
struct SyncReport {
    ok: bool,
    changed: bool,
    added_scenes: Vec<String>,
    removed_scenes: Vec<String>,
    cleanup_failed: bool,
    message: String,
}

impl SyncReport {
    fn failure(message: String) -> Self {
        SyncReport {
            ok: false,
            changed: false,
            added_scenes: Vec::new(),
            removed_scenes: Vec::new(),
            cleanup_failed: false,
            message,
        }
    }
}

/// Last observed state of the watched source: `SourceObserved` is only emitted when
/// this value changes, so identical polls emit nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservedSource {
    route: AudioRoute,
    source_found: bool,
    present_scenes: Vec<String>,
    disabled_scenes: Vec<String>,
}

/// Last successful top-level presence scan for the current watched route.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WatchedPresence {
    /// Resolved OBS input name the scan belongs to (plugin route may resolve an
    /// existing non-derived plugin input when the exact derived name is absent).
    source_name: String,
    source_found: bool,
    present_scenes: Vec<String>,
    disabled_scenes: Vec<String>,
}

/// Periodic source poll state for one session.
struct SourceWatch {
    next_poll: Instant,
    last_emitted: Option<ObservedSource>,
    /// Route the watch state belongs to (a route change resets the cadence/cache).
    route: Option<AudioRoute>,
    /// Polls since the last successful presence scan.
    polls_since_scan: u32,
    /// Force the next poll to rescan scene presence (source/scene changes, failed scan).
    force_scan: bool,
    /// Last successful presence scan for `route` (reused between scan cadence polls).
    cached_presence: Option<WatchedPresence>,
}

impl SourceWatch {
    fn new() -> Self {
        SourceWatch {
            next_poll: Instant::now(),
            last_emitted: None,
            route: None,
            polls_since_scan: 0,
            force_scan: true,
            cached_presence: None,
        }
    }

    /// True when this poll must run the scene-item presence scan.
    fn scan_due(&self) -> bool {
        presence_scan_due(
            self.force_scan,
            self.cached_presence.is_some(),
            self.polls_since_scan,
        )
    }
}

/// Pure cadence rule for the scene-item presence scan: forced scans, the first
/// scan without a cached presence, and every `SOURCE_PRESENCE_SCAN_EVERY`-th poll.
pub(super) fn presence_scan_due(force_scan: bool, has_cache: bool, polls_since_scan: u32) -> bool {
    force_scan || !has_cache || polls_since_scan >= SOURCE_PRESENCE_SCAN_EVERY
}

/// Timeout for the next source-poll request within `deadline`; `None` once the
/// poll's overall budget is exhausted.
pub(super) fn poll_timeout(deadline: Instant) -> Option<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        None
    } else {
        Some(SOURCE_POLL_TIMEOUT.min(remaining))
    }
}

/// Outcome of one scene-item presence scan.
enum PresenceScan {
    Ok(WatchedPresence),
    /// A scene read failed/timed out or the poll budget ran out: remaining scene
    /// reads are aborted and the scan is retried on the next poll.
    Failed,
    Exit(SessionExit),
}

/// User-facing result of a removal step (`SourceRemoved` fields).
struct RemovalReport {
    ok: bool,
    changed: bool,
    message: String,
}

impl RemovalReport {
    fn no_change(ok: bool, message: impl Into<String>) -> Self {
        RemovalReport {
            ok,
            changed: false,
            message: message.into(),
        }
    }
}

/// A removal step ended because the OBS session ended; `changed` records
/// whether any scene item had already been removed before the exit.
struct RemovalExit {
    exit: SessionExit,
    changed: bool,
}

impl RemovalExit {
    fn new(exit: SessionExit, changed: bool) -> Self {
        RemovalExit { exit, changed }
    }

    fn before_any_removal(exit: SessionExit) -> Self {
        RemovalExit::new(exit, false)
    }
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
    /// Set after a source-affecting command (setup/remove/sync): the next source
    /// poll runs right away so presence state reflects the change promptly.
    source_poll_now: bool,
    /// Force the next source poll to rescan scene-item presence.
    source_scan_now: bool,
}

/// Last known streaming/recording state for one session.
struct ActivityPoll {
    streaming: bool,
    recording: bool,
    /// Values last emitted to the engine; `None` until the first poll emits them.
    last_emitted: Option<(bool, bool)>,
    next_poll: Instant,
    /// Set after the server answers `UnknownRequestType`; avoids polling it forever.
    stream_unsupported: bool,
    record_unsupported: bool,
}

impl ActivityPoll {
    fn new() -> Self {
        ActivityPoll {
            streaming: false,
            recording: false,
            last_emitted: None,
            // The first poll runs during session startup and schedules the next one.
            next_poll: Instant::now(),
            stream_unsupported: false,
            record_unsupported: false,
        }
    }
}

/// Plugin-kind probe state for one session.
struct PluginKindPoll {
    /// Last emitted availability; `None` until the first probe emits.
    last_emitted: Option<bool>,
    next_poll: Instant,
    /// Set after `GetInputKindList` answered `UnknownRequestType`; no more probes
    /// this session.
    unsupported: bool,
}

impl PluginKindPoll {
    fn new() -> Self {
        PluginKindPoll {
            last_emitted: None,
            next_poll: Instant::now(),
            unsupported: false,
        }
    }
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
    /// `RefreshScenes` / `SetupSource` / `RemoveSource` / source-sync commands that
    /// arrived while a request was in flight.
    deferred: VecDeque<ObsCommand>,
    /// Active route whose source the periodic poll observes (`WatchSource`).
    watch_route: Option<AudioRoute>,
    /// Scene names from the session's last successful `GetSceneList` (OBS order),
    /// reused by the source poll instead of re-fetching the scene list every poll.
    known_scenes: Vec<String>,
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

    /// Drops every still-queued deferred command, emitting one failure result
    /// per queued `SetupSource` / `RemoveSource` so each command gets exactly
    /// one result. On `Shutdown` the queue is dropped silently.
    fn fail_deferred(&mut self, exit: &SessionExit) {
        while let Some(cmd) = self.deferred.pop_front() {
            match cmd {
                ObsCommand::SetupSource { .. } => {
                    if let Some(message) = setup_exit_message(exit) {
                        self.emit(ObsEvent::SetupResult { ok: false, message });
                    }
                }
                ObsCommand::RemoveSource { .. } => {
                    if let Some(message) = removal_exit_message(exit) {
                        self.emit(ObsEvent::SourceRemoved {
                            ok: false,
                            changed: false,
                            message,
                        });
                    }
                }
                ObsCommand::SyncAutoSources {
                    generation,
                    route,
                    cleanup_sources,
                    ..
                } => {
                    if let Some(message) = source_action_exit_message("OBS source auto-sync", exit)
                    {
                        self.emit(ObsEvent::AutoSourcesSynced {
                            generation,
                            route,
                            ok: false,
                            changed: false,
                            added_scenes: Vec::new(),
                            removed_scenes: Vec::new(),
                            cleanup_failed: !cleanup_sources.is_empty(),
                            message,
                        });
                    }
                }
                ObsCommand::WatchSource { route } => {
                    // A deferred watch survives the session exit: it becomes the
                    // active watch route for the next session.
                    self.watch_route = Some(route);
                }
                ObsCommand::Connect(_)
                | ObsCommand::Disconnect
                | ObsCommand::Shutdown
                | ObsCommand::RefreshScenes => {}
            }
        }
    }

    fn main_loop(&mut self) {
        loop {
            let Some(config) = self.config.clone() else {
                // Idle: sleep on the command channel until someone asks us to connect.
                match self.cmd_rx.recv() {
                    Ok(cmd) => {
                        if matches!(self.handle_idle_command(cmd), IdleResult::Exit) {
                            self.fail_deferred(&SessionExit::Shutdown);
                            return;
                        }
                        continue;
                    }
                    Err(_) => {
                        self.fail_deferred(&SessionExit::Shutdown);
                        return; // handle dropped
                    }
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
                        WaitResult::Shutdown => {
                            self.fail_deferred(&SessionExit::Shutdown);
                            return;
                        }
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
                SessionExit::Shutdown => {
                    self.fail_deferred(&SessionExit::Shutdown);
                    return;
                }
                SessionExit::Disconnect => {
                    self.fail_deferred(&SessionExit::Disconnect);
                    self.emit(ObsEvent::Disconnected {
                        reason: "Disconnected from OBS".to_owned(),
                    });
                    self.config = None;
                    self.backoff_ms = BACKOFF_START_MS;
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
                    self.fail_deferred(&SessionExit::Lost(reason.clone()));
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
                        WaitResult::Shutdown => {
                            self.fail_deferred(&SessionExit::Shutdown);
                            return;
                        }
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
            ObsCommand::SetupSource { .. } => {
                self.emit(ObsEvent::SetupResult {
                    ok: false,
                    message: NOT_CONNECTED.to_owned(),
                });
                IdleResult::Continue
            }
            ObsCommand::RemoveSource { .. } => {
                self.emit(ObsEvent::SourceRemoved {
                    ok: false,
                    changed: false,
                    message: NOT_CONNECTED.to_owned(),
                });
                IdleResult::Continue
            }
            ObsCommand::SyncAutoSources {
                generation,
                route,
                cleanup_sources,
                ..
            } => {
                self.emit(ObsEvent::AutoSourcesSynced {
                    generation,
                    route,
                    ok: false,
                    changed: false,
                    added_scenes: Vec::new(),
                    removed_scenes: Vec::new(),
                    cleanup_failed: !cleanup_sources.is_empty(),
                    message: NOT_CONNECTED.to_owned(),
                });
                IdleResult::Continue
            }
            ObsCommand::WatchSource { route } => {
                self.watch_route = Some(route);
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
                Ok(ObsCommand::SetupSource { .. }) => self.emit(ObsEvent::SetupResult {
                    ok: false,
                    message: NOT_CONNECTED.to_owned(),
                }),
                Ok(ObsCommand::RemoveSource { .. }) => self.emit(ObsEvent::SourceRemoved {
                    ok: false,
                    changed: false,
                    message: NOT_CONNECTED.to_owned(),
                }),
                Ok(ObsCommand::SyncAutoSources {
                    generation,
                    route,
                    cleanup_sources,
                    ..
                }) => {
                    self.emit(ObsEvent::AutoSourcesSynced {
                        generation,
                        route,
                        ok: false,
                        changed: false,
                        added_scenes: Vec::new(),
                        removed_scenes: Vec::new(),
                        cleanup_failed: !cleanup_sources.is_empty(),
                        message: NOT_CONNECTED.to_owned(),
                    });
                }
                Ok(ObsCommand::WatchSource { route }) => self.watch_route = Some(route),
                Ok(ObsCommand::RefreshScenes) => {}
                Err(RecvTimeoutError::Timeout) => return WaitResult::Timeout,
                Err(RecvTimeoutError::Disconnected) => return WaitResult::Shutdown,
            }
        }
    }

    /// Runs an identified session until it ends. Returns the exit reason and
    /// whether the session ever got a working snapshot (used to reset backoff).
    fn run_session(&mut self, session: &mut Session, config: &ObsConfig) -> (SessionExit, bool) {
        let mut flags = SessionFlags::default();
        let mut healthy = false;
        let mut source_watch = SourceWatch::new();
        self.known_scenes.clear();

        // Streaming/recording state: query and emit the real Activity BEFORE Connected,
        // so the core's Connected handler (installer streaming/recording guards) already
        // has the real flags and never sees a stale idle state after connect/reconnect.
        let mut activity = ActivityPoll::new();
        if let Err(exit) = self.poll_activity(session, &mut flags, &mut activity) {
            return (exit, healthy);
        }

        // `hello_version` is the obs-websocket protocol version from Hello, not the
        // OBS Studio version; the core/UI label it accordingly.
        self.emit(ObsEvent::Connected {
            version: session.hello_version.clone(),
        });

        // Initial scene snapshot.
        match self.fetch_scenes(session, &mut flags) {
            Ok(()) => healthy = true,
            Err(exit) => return (exit, healthy),
        }

        // First plugin-kind probe shortly after connect, then periodically in the loop.
        let mut plugin_kind = PluginKindPoll::new();
        if let Err(exit) = self.poll_plugin_kind(session, &mut flags, &mut plugin_kind) {
            return (exit, healthy);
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
            if flags.source_poll_now || Instant::now() >= source_watch.next_poll {
                flags.source_poll_now = false;
                if let Err(exit) =
                    self.poll_source_watch(session, config, &mut flags, &mut source_watch)
                {
                    return (exit, healthy);
                }
            }
            if Instant::now() >= activity.next_poll {
                if let Err(exit) = self.poll_activity(session, &mut flags, &mut activity) {
                    return (exit, healthy);
                }
            }
            if !plugin_kind.unsupported && Instant::now() >= plugin_kind.next_poll {
                if let Err(exit) = self.poll_plugin_kind(session, &mut flags, &mut plugin_kind) {
                    return (exit, healthy);
                }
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
                ObsCommand::SetupSource { route } => {
                    if let Err(exit) = self.setup_source(session, config, flags, route) {
                        return Some(exit);
                    }
                    flags.source_poll_now = true;
                    flags.source_scan_now = true;
                }
                ObsCommand::RemoveSource { route } => {
                    let ok = match self.remove_source(session, config, flags, route) {
                        Ok(ok) => ok,
                        Err(exit) => return Some(exit),
                    };
                    if ok {
                        // A successful manual removal is never undone by an older or
                        // in-flight auto-sync queued around it: drop/skip them.
                        self.skip_queued_auto_syncs_after_removal();
                    }
                    flags.source_poll_now = true;
                    flags.source_scan_now = true;
                }
                ObsCommand::SyncAutoSources {
                    generation,
                    route,
                    target_scenes,
                    cleanup_scenes,
                    cleanup_sources,
                    excluded_scenes,
                } => {
                    // A newer sync already queued behind this one supersedes it: skip
                    // executing the stale request (its result is still emitted once).
                    if self.deferred.iter().any(|queued| {
                        matches!(
                            queued,
                            ObsCommand::SyncAutoSources { generation: newer, .. }
                                if *newer > generation
                        )
                    }) {
                        self.emit(ObsEvent::AutoSourcesSynced {
                            generation,
                            route,
                            ok: true,
                            changed: false,
                            added_scenes: Vec::new(),
                            removed_scenes: Vec::new(),
                            cleanup_failed: false,
                            message: format!(
                                "Skipped stale auto-sync request {generation}; a newer request is queued."
                            ),
                        });
                        continue;
                    }
                    if let Err(exit) = self.sync_auto_sources(
                        session,
                        config,
                        flags,
                        generation,
                        route,
                        &target_scenes,
                        &cleanup_scenes,
                        &cleanup_sources,
                        &excluded_scenes,
                    ) {
                        return Some(exit);
                    }
                    flags.source_poll_now = true;
                    flags.source_scan_now = true;
                }
                ObsCommand::WatchSource { route } => {
                    self.watch_route = Some(route);
                    flags.source_poll_now = true;
                    flags.source_scan_now = true;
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
                } else if is_background_request(&response.request_type) {
                    // Best-effort background polls time out silently; drop late answers too.
                    None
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
    /// While waiting: events are processed as usual, `RefreshScenes`,
    /// `SetupSource` and `RemoveSource` are deferred until this request finishes, and
    /// `Connect` / `Disconnect` / `Shutdown` abort the wait immediately. Aborting
    /// drops the deferred queue: each queued `SetupSource` / `RemoveSource` still
    /// receives one failure result (nothing is emitted on `Shutdown`).
    /// `timeout` bounds how long the response may take (normal requests use
    /// `REQUEST_TIMEOUT`, best-effort activity polls use `ACTIVITY_REQUEST_TIMEOUT`).
    fn request_with_timeout(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        request_type: &str,
        data: Option<Value>,
        timeout: Duration,
    ) -> RequestOutcome {
        let request_id = session.next_request_id.to_string();
        session.next_request_id += 1;

        let message = protocol::build_request(request_type, &request_id, data);
        if let Err(error) = session.send_json(&message) {
            let exit = SessionExit::Lost(format!(
                "Connection to OBS was lost while sending {request_type}: {error}"
            ));
            self.fail_deferred(&exit);
            return RequestOutcome::Exit(exit);
        }

        let deadline = Instant::now() + timeout;
        loop {
            // Commands keep flowing while we wait.
            loop {
                match self.cmd_rx.try_recv() {
                    Ok(ObsCommand::Shutdown) => {
                        self.fail_deferred(&SessionExit::Shutdown);
                        return RequestOutcome::Exit(SessionExit::Shutdown);
                    }
                    Ok(ObsCommand::Disconnect) => {
                        self.fail_deferred(&SessionExit::Disconnect);
                        return RequestOutcome::Exit(SessionExit::Disconnect);
                    }
                    Ok(ObsCommand::Connect(cfg)) => {
                        let exit = SessionExit::Reconnect(cfg);
                        self.fail_deferred(&exit);
                        return RequestOutcome::Exit(exit);
                    }
                    Ok(cmd) => self.deferred.push_back(cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.fail_deferred(&SessionExit::Shutdown);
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
                    let exit = SessionExit::Lost(describe_close_frame(frame));
                    self.fail_deferred(&exit);
                    return RequestOutcome::Exit(exit);
                }
                Frame::Message(_) => {}
                Frame::Timeout => {}
                Frame::Closed(reason) | Frame::Error(reason) => {
                    let exit = SessionExit::Lost(reason);
                    self.fail_deferred(&exit);
                    return RequestOutcome::Exit(exit);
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
        self.call_with_timeout(session, flags, request_type, data, REQUEST_TIMEOUT)
    }

    fn call_with_timeout(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        request_type: &str,
        data: Option<Value>,
        timeout: Duration,
    ) -> CallResult {
        match self.request_with_timeout(session, flags, request_type, data, timeout) {
            RequestOutcome::Ok(response) => CallResult::Ok(response),
            RequestOutcome::Failed(response) => CallResult::Failed(response),
            RequestOutcome::Timeout => CallResult::Timeout,
            RequestOutcome::Exit(exit) => CallResult::Exit(exit),
        }
    }

    /// Refreshes `GetStreamStatus` / `GetRecordStatus` (`outputActive`) best effort.
    ///
    /// - A successful answer updates the known value.
    /// - `UnknownRequestType` disables that request for this session and forces its
    ///   value to `false`.
    /// - A timeout or other failure keeps the last known value, so a streaming or
    ///   recording OBS never briefly looks idle because one poll failed.
    /// - Emits `Activity` after the first poll and whenever either value changes.
    ///   Failures never end the session.
    fn poll_activity(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        activity: &mut ActivityPoll,
    ) -> Result<(), SessionExit> {
        if !activity.stream_unsupported {
            match self.call_with_timeout(
                session,
                flags,
                "GetStreamStatus",
                None,
                ACTIVITY_REQUEST_TIMEOUT,
            ) {
                CallResult::Ok(response) => activity.streaming = output_active(&response.data),
                CallResult::Failed(response)
                    if response.status.code == protocol::REQUEST_UNKNOWN_TYPE =>
                {
                    activity.stream_unsupported = true;
                    activity.streaming = false;
                }
                CallResult::Failed(_) | CallResult::Timeout => {}
                CallResult::Exit(exit) => return Err(exit),
            }
        }

        if !activity.record_unsupported {
            match self.call_with_timeout(
                session,
                flags,
                "GetRecordStatus",
                None,
                ACTIVITY_REQUEST_TIMEOUT,
            ) {
                CallResult::Ok(response) => activity.recording = output_active(&response.data),
                CallResult::Failed(response)
                    if response.status.code == protocol::REQUEST_UNKNOWN_TYPE =>
                {
                    activity.record_unsupported = true;
                    activity.recording = false;
                }
                CallResult::Failed(_) | CallResult::Timeout => {}
                CallResult::Exit(exit) => return Err(exit),
            }
        }

        activity.next_poll = Instant::now() + ACTIVITY_POLL_INTERVAL;

        let current = (activity.streaming, activity.recording);
        if activity.last_emitted != Some(current) {
            activity.last_emitted = Some(current);
            self.emit(ObsEvent::Activity {
                streaming: current.0,
                recording: current.1,
            });
        }
        Ok(())
    }

    /// Refreshes plugin-kind availability (`GetInputKindList`) best effort.
    ///
    /// - Emits `PluginKindObserved` only when the observed availability changes
    ///   (and once on the first probe of the session).
    /// - `UnknownRequestType` disables probing for this session and forces
    ///   `available: false` (emitted once if it changed or was never emitted).
    /// - Generic failures/timeouts are skipped silently and keep the last observed
    ///   value; they never end the session.
    fn poll_plugin_kind(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        plugin_kind: &mut PluginKindPoll,
    ) -> Result<(), SessionExit> {
        if !plugin_kind.unsupported {
            match self.call_with_timeout(
                session,
                flags,
                "GetInputKindList",
                None,
                PLUGIN_KIND_REQUEST_TIMEOUT,
            ) {
                CallResult::Ok(response) => {
                    let kinds = parse_input_kinds(&response.data);
                    let available = kinds.iter().any(|kind| is_plugin_input_kind(kind));
                    if plugin_kind.last_emitted != Some(available) {
                        plugin_kind.last_emitted = Some(available);
                        self.emit(ObsEvent::PluginKindObserved { available });
                    }
                }
                CallResult::Failed(response)
                    if response.status.code == protocol::REQUEST_UNKNOWN_TYPE =>
                {
                    plugin_kind.unsupported = true;
                    if plugin_kind.last_emitted != Some(false) {
                        plugin_kind.last_emitted = Some(false);
                        self.emit(ObsEvent::PluginKindObserved { available: false });
                    }
                }
                CallResult::Failed(_) | CallResult::Timeout => {}
                CallResult::Exit(exit) => return Err(exit),
            }
        }
        if !plugin_kind.unsupported {
            plugin_kind.next_poll = Instant::now() + PLUGIN_KIND_POLL_INTERVAL;
        }
        Ok(())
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
        // The source poll reuses this snapshot instead of re-fetching the scene list.
        self.known_scenes = scenes.clone();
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
        // A scene list refresh can change which scenes need the watched source (and
        // whether a newly added scene has source items): poll and rescan presence.
        flags.source_poll_now = true;
        flags.source_scan_now = true;
        Ok(())
    }

    /// `ObsCommand::SetupSource`: always emits exactly one `SetupResult` (unless
    /// the worker is shutting down). `Err(exit)` means the session ended.
    fn setup_source(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
        route: AudioRoute,
    ) -> Result<(), SessionExit> {
        let outcome = match route {
            AudioRoute::Cable => self.setup_steps(session, config, flags),
            AudioRoute::ObsPlugin => self.setup_plugin_steps(session, config, flags),
        };
        match outcome {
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
                if let Some(message) = setup_exit_message(&exit) {
                    self.emit(ObsEvent::SetupResult { ok: false, message });
                }
                Err(exit)
            }
        }
    }

    /// `ObsCommand::RemoveSource`: always emits exactly one `SourceRemoved`
    /// (unless the worker is shutting down). `Err(exit)` means the session ended;
    /// `Ok(ok)` reports whether the removal result was `ok` (used to suppress
    /// auto-syncs queued around a successful manual removal).
    fn remove_source(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
        route: AudioRoute,
    ) -> Result<bool, SessionExit> {
        let outcome = match route {
            AudioRoute::Cable => self.remove_cable_steps(session, config, flags),
            AudioRoute::ObsPlugin => self.remove_plugin_steps(session, config, flags),
        };
        match outcome {
            Ok(RemovalReport {
                ok,
                changed,
                message,
            }) => {
                self.emit(ObsEvent::SourceRemoved {
                    ok,
                    changed,
                    message,
                });
                Ok(ok)
            }
            Err(RemovalExit {
                exit: SessionExit::Shutdown,
                ..
            }) => Err(SessionExit::Shutdown),
            Err(RemovalExit { exit, changed }) => {
                if let Some(message) = removal_exit_message(&exit) {
                    self.emit(ObsEvent::SourceRemoved {
                        ok: false,
                        changed,
                        message,
                    });
                }
                Err(exit)
            }
        }
    }

    /// Drains any commands already queued in the session channel into the deferred
    /// queue and drops every queued `SyncAutoSources`, emitting a skipped result
    /// for each so every sync command still gets exactly one `AutoSourcesSynced`.
    /// Other commands keep their original relative order.
    fn skip_queued_auto_syncs_after_removal(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            self.deferred.push_back(cmd);
        }
        let mut kept = VecDeque::new();
        while let Some(cmd) = self.deferred.pop_front() {
            if let ObsCommand::SyncAutoSources {
                generation, route, ..
            } = cmd
            {
                self.emit(ObsEvent::AutoSourcesSynced {
                    generation,
                    route,
                    ok: true,
                    changed: false,
                    added_scenes: Vec::new(),
                    removed_scenes: Vec::new(),
                    cleanup_failed: false,
                    message: format!(
                        "Skipped auto-sync request {generation}; a manual source removal was performed."
                    ),
                });
            } else {
                kept.push_back(cmd);
            }
        }
        self.deferred = kept;
    }

    /// The setup sequence. `Ok(Ok(message))` = success, `Ok(Err(message))` = a
    /// reportable failure, `Err(exit)` = the session ended mid-way.
    fn setup_steps(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
    ) -> Result<Result<String, String>, SessionExit> {
        let source_name = obs_source_name(&config.source_name, AudioRoute::Cable);
        let name = source_name.as_str();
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
        self.set_monitor_none(session, flags, name)?;

        // --- 5. Make sure the source is an enabled scene item in every scene ---
        let coverage =
            self.cover_scenes(session, flags, name, &scenes, created_scene.as_deref())?;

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
        let (scene_parts, scenes_ok) = scene_coverage_parts(&coverage, total, created);
        parts.extend(scene_parts);
        if want_device.is_none() {
            parts.push(format!(
                "select \"CABLE Output\" as the device for '{name}' in OBS (Source Properties) if it is not set yet"
            ));
        }

        let ok = scenes_ok && device_error.is_none();
        let message = format!("{}.", parts.join("; "));
        Ok(if ok { Ok(message) } else { Err(message) })
    }

    /// `SetupSource` for `AudioRoute::ObsPlugin`: the direct OBS source plugin input.
    /// Never touches the cable `wasapi_input_capture` input or its scene items.
    fn setup_plugin_steps(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
    ) -> Result<Result<String, String>, SessionExit> {
        let cable_name = obs_source_name(&config.source_name, AudioRoute::Cable);
        let derived_name = obs_source_name(&config.source_name, AudioRoute::ObsPlugin);

        // --- 1. Is the plugin source kind available in OBS? ---
        // If the server does not know GetInputKindList at all, fall through and let
        // CreateInput surface its own error instead.
        match self.call(session, flags, "GetInputKindList", None) {
            CallResult::Ok(response) => {
                let kinds = parse_input_kinds(&response.data);
                if !kinds.iter().any(|kind| is_plugin_input_kind(kind)) {
                    return Ok(Err(PLUGIN_MISSING_ERROR.to_owned()));
                }
            }
            CallResult::Failed(response)
                if response.status.code == protocol::REQUEST_UNKNOWN_TYPE => {}
            CallResult::Failed(response) => {
                return Ok(Err(format!(
                    "Could not read the OBS input kind list: {}",
                    response.error_text()
                )));
            }
            CallResult::Timeout => {
                return Ok(Err("OBS did not answer GetInputKindList in time".to_owned()));
            }
            CallResult::Exit(exit) => return Err(exit),
        }

        // --- 2. Collision on the derived name, else reuse an existing plugin input ---
        let inputs = match self.call(session, flags, "GetInputList", None) {
            CallResult::Ok(response) => protocol::parse_input_list(&response.data),
            CallResult::Failed(response) => {
                return Ok(Err(format!(
                    "Could not read the OBS input list: {}",
                    response.error_text()
                )));
            }
            CallResult::Timeout => {
                return Ok(Err("OBS did not answer GetInputList in time".into()));
            }
            CallResult::Exit(exit) => return Err(exit),
        };
        let (name, existing) = match resolve_plugin_source(&inputs, &derived_name) {
            PluginSourceResolution::WrongKind { name, input } => {
                return Ok(Err(wrong_kind_message(
                    &name,
                    AudioRoute::ObsPlugin,
                    &input,
                )));
            }
            PluginSourceResolution::Resolved { name, existing } => (name, existing),
        };

        // --- 3. Scene list: needed both for the target scene and to cover every scene ---
        let scene_list = match self.call(session, flags, "GetSceneList", None) {
            CallResult::Ok(response) => response,
            CallResult::Failed(response) => {
                return Ok(Err(format!(
                    "Could not read the OBS scene list: {}",
                    response.error_text()
                )));
            }
            CallResult::Timeout => {
                return Ok(Err("OBS did not answer GetSceneList in time".into()));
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

        // --- 4. Create the plugin input, or reuse the existing one as-is ---
        let mut created = false;
        let mut created_scene: Option<String> = None;
        if !existing {
            let current = match self.call(session, flags, "GetCurrentProgramScene", None) {
                CallResult::Ok(response) => protocol::parse_current_scene(&response.data),
                CallResult::Failed(_) | CallResult::Timeout => None,
                CallResult::Exit(exit) => return Err(exit),
            };
            let target = current
                .or(list_current)
                .filter(|scene| scenes.iter().any(|known| known == scene))
                .unwrap_or_else(|| scenes[0].clone());

            let data = json!({
                "inputName": name,
                "inputKind": INPUT_KIND_OBS_PLUGIN,
                "sceneName": target,
                "sceneItemEnabled": true,
            });
            match self.call(session, flags, "CreateInput", Some(data)) {
                CallResult::Ok(_) => {
                    created = true;
                    created_scene = Some(target);
                }
                // Raced with someone else creating it; treat as existing.
                CallResult::Failed(response) if response.is_already_exists() => {}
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

        // --- 5. Monitor type NONE, best effort (plugin input has no device settings) ---
        self.set_monitor_none(session, flags, &name)?;

        // --- 6. Make sure the plugin input is an enabled scene item in every scene ---
        let coverage =
            self.cover_scenes(session, flags, &name, &scenes, created_scene.as_deref())?;

        // --- 7. One-line summary ---
        let total = scenes.len();
        let mut parts: Vec<String> = Vec::new();
        parts.push(if created {
            format!("Created plugin source '{name}'")
        } else {
            format!("Plugin source '{name}' already exists")
        });
        let (scene_parts, scenes_ok) = scene_coverage_parts(&coverage, total, created);
        parts.extend(scene_parts);
        parts.push(format!(
            "the VB-Cable source '{cable_name}' is left in place"
        ));
        let message = format!("{}.", parts.join("; "));
        Ok(if scenes_ok { Ok(message) } else { Err(message) })
    }

    /// `RemoveSource` for `AudioRoute::Cable`: resolve the exact
    /// `obs_source_name(config.source_name, Cable)` input; it must be a
    /// `wasapi_input_capture` input, otherwise report a wrong-kind collision
    /// without touching anything. Missing exact name is an ok no-op.
    fn remove_cable_steps(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
    ) -> Result<RemovalReport, RemovalExit> {
        let name = obs_source_name(&config.source_name, AudioRoute::Cable);
        let inputs = match self.fetch_inputs_for_removal(session, flags) {
            Ok(Ok(inputs)) => inputs,
            Ok(Err(message)) => return Ok(RemovalReport::no_change(false, message)),
            Err(exit) => return Err(RemovalExit::before_any_removal(exit)),
        };
        let Some(input) = inputs.iter().find(|input| input.name == name) else {
            return Ok(RemovalReport::no_change(
                true,
                format!(
                    "No source named \u{201c}{name}\u{201d} was found in OBS \u{2014} nothing to remove."
                ),
            ));
        };
        if !input.is_kind(protocol::INPUT_KIND_WASAPI) {
            return Ok(RemovalReport::no_change(
                false,
                format!(
                    "Source \u{201c}{name}\u{201d} is not the VB-Cable audio input capture \u{2014} nothing was removed."
                ),
            ));
        }
        self.remove_scene_items_for(session, flags, &name)
    }

    /// `RemoveSource` for `AudioRoute::ObsPlugin`: resolve the active plugin input
    /// with the same rule as setup (`resolve_plugin_source`: exact derived name
    /// preferred, otherwise the alphabetically first existing plugin-kind input)
    /// without requiring `GetInputKindList`. A wrong-kind exact derived name is a
    /// collision that removes nothing; no plugin-kind input at all is an ok no-op.
    fn remove_plugin_steps(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
    ) -> Result<RemovalReport, RemovalExit> {
        let derived_name = obs_source_name(&config.source_name, AudioRoute::ObsPlugin);
        let inputs = match self.fetch_inputs_for_removal(session, flags) {
            Ok(Ok(inputs)) => inputs,
            Ok(Err(message)) => return Ok(RemovalReport::no_change(false, message)),
            Err(exit) => return Err(RemovalExit::before_any_removal(exit)),
        };
        let name = match resolve_plugin_source(&inputs, &derived_name) {
            PluginSourceResolution::WrongKind { name, .. } => {
                return Ok(RemovalReport::no_change(
                    false,
                    format!(
                        "Source \u{201c}{name}\u{201d} is not the OBS plugin source \u{2014} nothing was removed."
                    ),
                ));
            }
            PluginSourceResolution::Resolved { name, existing } if existing => name,
            PluginSourceResolution::Resolved { .. } => {
                return Ok(RemovalReport::no_change(
                    true,
                    format!(
                        "No source named \u{201c}{derived_name}\u{201d} was found in OBS \u{2014} nothing to remove."
                    ),
                ));
            }
        };
        self.remove_scene_items_for(session, flags, &name)
    }

    /// `GetInputList` for the removal paths. Nested result mirrors the setup steps:
    /// `Ok(Ok(inputs))`, `Ok(Err(message))` = reportable failure, `Err(exit)`.
    fn fetch_inputs_for_removal(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
    ) -> Result<Result<Vec<protocol::InputInfo>, String>, SessionExit> {
        match self.call(session, flags, "GetInputList", None) {
            CallResult::Ok(response) => Ok(Ok(protocol::parse_input_list(&response.data))),
            CallResult::Failed(response) => Ok(Err(format!(
                "Could not read the OBS input list: {}",
                response.error_text()
            ))),
            CallResult::Timeout => Ok(Err("OBS did not answer GetInputList in time".into())),
            CallResult::Exit(exit) => Err(exit),
        }
    }

    /// Removes every top-level scene item whose `sourceName` equals `name` from
    /// every scene (disabled items and duplicates included) via `RemoveSceneItem`;
    /// never touches inputs or other sources. Group children are out of scope and
    /// left in place.
    ///
    /// `GetSceneItemList` failures and `RemoveSceneItem` failures are tracked
    /// separately so the message never calls a scene read failure a scene item;
    /// failures are collected while the other scenes/items are still attempted.
    /// `Ok(report)` covers success, zero-item/has-no-items no-op and partial or
    /// complete failure; `Err(RemovalExit)` means the session ended.
    fn remove_scene_items_for(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        name: &str,
    ) -> Result<RemovalReport, RemovalExit> {
        let scene_list = match self.call(session, flags, "GetSceneList", None) {
            CallResult::Ok(response) => response,
            CallResult::Failed(response) => {
                return Ok(RemovalReport::no_change(
                    false,
                    format!(
                        "Could not read the OBS scene list: {}",
                        response.error_text()
                    ),
                ));
            }
            CallResult::Timeout => {
                return Ok(RemovalReport::no_change(
                    false,
                    "OBS did not answer GetSceneList in time",
                ));
            }
            CallResult::Exit(exit) => return Err(RemovalExit::before_any_removal(exit)),
        };
        let scenes = protocol::parse_scene_names(&scene_list.data);

        let mut removed_items = 0usize;
        let mut removed_scenes: Vec<String> = Vec::new();
        let mut scene_failures: Vec<String> = Vec::new();
        let mut item_failures: Vec<String> = Vec::new();
        for scene in &scenes {
            let items = match self.call(
                session,
                flags,
                "GetSceneItemList",
                Some(json!({ "sceneName": scene })),
            ) {
                CallResult::Ok(response) => protocol::parse_scene_items(&response.data),
                CallResult::Failed(response) => {
                    scene_failures.push(format!(
                        "\u{201c}{scene}\u{201d}: {}",
                        response.error_text()
                    ));
                    continue;
                }
                CallResult::Timeout => {
                    scene_failures.push(format!(
                        "\u{201c}{scene}\u{201d}: OBS did not answer GetSceneItemList in time"
                    ));
                    continue;
                }
                CallResult::Exit(exit) => {
                    return Err(RemovalExit::new(exit, removed_items > 0));
                }
            };
            let mut scene_removed = false;
            for item in items.iter().filter(|item| item.source_name == name) {
                let data = json!({
                    "sceneName": scene,
                    "sceneItemId": item.scene_item_id,
                });
                match self.call(session, flags, "RemoveSceneItem", Some(data)) {
                    CallResult::Ok(_) => {
                        removed_items += 1;
                        if !scene_removed {
                            scene_removed = true;
                            removed_scenes.push(scene.clone());
                        }
                    }
                    CallResult::Failed(response) => {
                        item_failures.push(format!(
                            "\u{201c}{scene}\u{201d}: {}",
                            response.error_text()
                        ));
                    }
                    CallResult::Timeout => {
                        item_failures.push(format!(
                            "\u{201c}{scene}\u{201d}: OBS did not answer RemoveSceneItem in time"
                        ));
                    }
                    CallResult::Exit(exit) => {
                        return Err(RemovalExit::new(exit, removed_items > 0));
                    }
                }
            }
        }

        if scene_failures.is_empty() && item_failures.is_empty() {
            if removed_items == 0 {
                return Ok(RemovalReport::no_change(
                    true,
                    format!(
                        "\u{201c}{name}\u{201d} has no top-level scene items \u{2014} nothing to remove."
                    ),
                ));
            }
            return Ok(RemovalReport {
                ok: true,
                changed: true,
                message: format!(
                    "Removed \u{201c}{name}\u{201d} from {} ({}). Items inside OBS groups are left in place.",
                    scene_count(removed_scenes.len()),
                    scene_item_count(removed_items)
                ),
            });
        }

        let mut details: Vec<String> = Vec::new();
        for failure in &scene_failures {
            details.push(format!("could not check {failure}"));
        }
        for failure in &item_failures {
            details.push(format!("could not remove item in {failure}"));
        }
        Ok(RemovalReport {
            ok: false,
            changed: removed_items > 0,
            message: format!(
                "Could not fully remove \u{201c}{name}\u{201d}: removed from {} ({}); {}.",
                scene_count(removed_scenes.len()),
                scene_item_count(removed_items),
                details.join("; ")
            ),
        })
    }

    /// `ObsCommand::SyncAutoSources`: always emits exactly one `AutoSourcesSynced`
    /// (unless the worker is shutting down). `Err(exit)` means the session ended.
    #[allow(clippy::too_many_arguments)]
    fn sync_auto_sources(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
        generation: u64,
        route: AudioRoute,
        target_scenes: &[String],
        cleanup_scenes: &[String],
        cleanup_sources: &[CleanupSource],
        excluded_scenes: &[String],
    ) -> Result<(), SessionExit> {
        let outcome = self.sync_auto_steps(
            session,
            config,
            flags,
            route,
            target_scenes,
            cleanup_scenes,
            cleanup_sources,
            excluded_scenes,
        );
        match outcome {
            Ok(report) => {
                self.emit(ObsEvent::AutoSourcesSynced {
                    generation,
                    route,
                    ok: report.ok,
                    changed: report.changed,
                    added_scenes: report.added_scenes,
                    removed_scenes: report.removed_scenes,
                    cleanup_failed: report.cleanup_failed,
                    message: report.message,
                });
                Ok(())
            }
            Err(exit) => {
                if let Some(message) = source_action_exit_message("OBS source auto-sync", &exit) {
                    self.emit(ObsEvent::AutoSourcesSynced {
                        generation,
                        route,
                        ok: false,
                        changed: false,
                        added_scenes: Vec::new(),
                        removed_scenes: Vec::new(),
                        cleanup_failed: !cleanup_sources.is_empty(),
                        message,
                    });
                }
                Err(exit)
            }
        }
    }

    /// The automatic source management sequence. `Ok(report)` covers success, no-op and
    /// reportable failure; `Err(exit)` means the session ended.
    #[allow(clippy::too_many_arguments)]
    fn sync_auto_steps(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
        route: AudioRoute,
        target_scenes: &[String],
        cleanup_scenes: &[String],
        cleanup_sources: &[CleanupSource],
        excluded_scenes: &[String],
    ) -> Result<SyncReport, SessionExit> {
        let derived_name = obs_source_name(&config.source_name, route);

        // --- 1. Plugin route needs the plugin source kind in OBS ---
        if route == AudioRoute::ObsPlugin {
            match self.call(session, flags, "GetInputKindList", None) {
                CallResult::Ok(response) => {
                    let kinds = parse_input_kinds(&response.data);
                    if !kinds.iter().any(|kind| is_plugin_input_kind(kind)) {
                        return Ok(SyncReport::failure(PLUGIN_MISSING_ERROR.to_owned()));
                    }
                }
                CallResult::Failed(response)
                    if response.status.code == protocol::REQUEST_UNKNOWN_TYPE => {}
                CallResult::Failed(response) => {
                    return Ok(SyncReport::failure(format!(
                        "Could not read the OBS input kind list: {}",
                        response.error_text()
                    )));
                }
                CallResult::Timeout => {
                    return Ok(SyncReport::failure(
                        "OBS did not answer GetInputKindList in time".to_owned(),
                    ))
                }
                CallResult::Exit(exit) => return Err(exit),
            }
        }

        // --- 2. Resolve the active source: route-appropriate kind and name ---
        // Cable stays exact-name only. Plugin route uses the same resolution as
        // setup (exact derived name preferred, else the alphabetically first
        // existing plugin-kind input); a wrong-kind exact derived name is a
        // collision that modifies nothing.
        let inputs = match self.call(session, flags, "GetInputList", None) {
            CallResult::Ok(response) => protocol::parse_input_list(&response.data),
            CallResult::Failed(response) => {
                return Ok(SyncReport::failure(format!(
                    "Could not read the OBS input list: {}",
                    response.error_text()
                )));
            }
            CallResult::Timeout => {
                return Ok(SyncReport::failure(
                    "OBS did not answer GetInputList in time".to_owned(),
                ))
            }
            CallResult::Exit(exit) => return Err(exit),
        };
        let (name, existing) = match route {
            AudioRoute::ObsPlugin => match resolve_plugin_source(&inputs, &derived_name) {
                PluginSourceResolution::WrongKind { name, input } => {
                    return Ok(SyncReport::failure(wrong_kind_message(
                        &name, route, &input,
                    )));
                }
                PluginSourceResolution::Resolved { name, existing } => (name, existing),
            },
            AudioRoute::Cable => {
                let existing_input = inputs.iter().find(|input| input.name == derived_name);
                if let Some(input) = existing_input {
                    if !input_matches_route(input, route) {
                        return Ok(SyncReport::failure(wrong_kind_message(
                            &derived_name,
                            route,
                            input,
                        )));
                    }
                }
                (derived_name, existing_input.is_some())
            }
        };

        // Excluded scenes are never added to: ignore them even if a caller overlaps
        // the lists, and never create an input just to remove it from an excluded
        // scene.
        let targets: Vec<String> = target_scenes
            .iter()
            .filter(|scene| !excluded_scenes.contains(scene))
            .cloned()
            .collect();

        // --- 3. Never create an input without a target scene ---
        // `CreateInput` always adds the new input to a scene; with no managed target
        // scene (all excluded or empty) excluded scenes must stay untouched. The
        // active source has nothing to ensure then, but pending cleanup still runs.
        let ensure_active = !(!existing && targets.is_empty());

        // --- 4. Create the input when missing, inside a managed target scene only ---
        let mut created = false;
        let mut created_scene: Option<String> = None;
        let mut active_input_exists = existing;
        if ensure_active && !existing {
            let current = match self.call(session, flags, "GetCurrentProgramScene", None) {
                CallResult::Ok(response) => protocol::parse_current_scene(&response.data),
                CallResult::Failed(_) | CallResult::Timeout => None,
                CallResult::Exit(exit) => return Err(exit),
            };
            let target = current
                .filter(|scene| targets.iter().any(|known| known == scene))
                .unwrap_or_else(|| targets[0].clone());

            let mut data = Map::new();
            data.insert("inputName".into(), json!(name));
            data.insert(
                "inputKind".into(),
                json!(match route {
                    AudioRoute::Cable => protocol::INPUT_KIND_WASAPI,
                    AudioRoute::ObsPlugin => INPUT_KIND_OBS_PLUGIN,
                }),
            );
            data.insert("sceneName".into(), json!(target));
            data.insert("sceneItemEnabled".into(), json!(true));
            if route == AudioRoute::Cable {
                if let Some(device) = config
                    .capture_device_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|device| !device.is_empty())
                {
                    data.insert("inputSettings".into(), json!({ "device_id": device }));
                }
            }
            match self.call(session, flags, "CreateInput", Some(Value::Object(data))) {
                CallResult::Ok(_) => {
                    created = true;
                    active_input_exists = true;
                    created_scene = Some(target);
                }
                // Raced with someone else creating it; treat as existing.
                CallResult::Failed(response) if response.is_already_exists() => {
                    active_input_exists = true;
                }
                CallResult::Failed(response) => {
                    return Ok(SyncReport::failure(format!(
                        "Could not create '{name}' in OBS: {}",
                        response.error_text()
                    )));
                }
                CallResult::Timeout => {
                    return Ok(SyncReport::failure(format!(
                        "OBS did not answer CreateInput for '{name}' in time"
                    )));
                }
                CallResult::Exit(exit) => return Err(exit),
            }
        }

        let mut added_scenes: Vec<String> = Vec::new();
        let mut failures: Vec<String> = Vec::new();
        if ensure_active {
            // --- 5. Monitor type NONE, best effort (same as setup) ---
            self.set_monitor_none(session, flags, &name)?;

            // --- 6. Ensure an enabled top-level scene item in every target scene ---
            // Existing items (even disabled ones) are left alone; no duplicates are added.
            for scene in &targets {
                if created_scene.as_deref() == Some(scene.as_str()) {
                    // CreateInput already added an enabled item in this scene.
                    added_scenes.push(scene.clone());
                    continue;
                }
                let items = match self.call(
                    session,
                    flags,
                    "GetSceneItemList",
                    Some(json!({ "sceneName": scene })),
                ) {
                    CallResult::Ok(response) => protocol::parse_scene_items(&response.data),
                    CallResult::Failed(response) => {
                        failures.push(format!(
                            "could not check \u{201c}{scene}\u{201d}: {}",
                            response.error_text()
                        ));
                        continue;
                    }
                    CallResult::Timeout => {
                        failures.push(format!(
                            "could not check \u{201c}{scene}\u{201d}: OBS did not answer GetSceneItemList in time"
                        ));
                        continue;
                    }
                    CallResult::Exit(exit) => return Err(exit),
                };
                if items.iter().any(|item| item.source_name == name) {
                    continue;
                }
                let data = json!({
                    "sceneName": scene,
                    "sourceName": name,
                    "sceneItemEnabled": true,
                });
                match self.call(session, flags, "CreateSceneItem", Some(data)) {
                    CallResult::Ok(_) => added_scenes.push(scene.clone()),
                    CallResult::Failed(response) if response.is_already_exists() => {}
                    CallResult::Failed(response) => failures.push(format!(
                        "could not add it to \u{201c}{scene}\u{201d}: {}",
                        response.error_text()
                    )),
                    CallResult::Timeout => failures.push(format!(
                        "could not add it to \u{201c}{scene}\u{201d}: OBS did not answer CreateSceneItem in time"
                    )),
                    CallResult::Exit(exit) => return Err(exit),
                }
            }
        }

        // --- 7. Cleanup of pending previous/renamed sources ---
        // Runs even when target scenes are empty and no active source is needed; only
        // when the active source (if any was ensured) had no scene-item failure.
        let mut removed_scenes: Vec<String> = Vec::new();
        let mut removed_by_name: Vec<(String, Vec<String>)> = Vec::new();
        let mut cleanup_failed = false;
        if failures.is_empty() && !cleanup_sources.is_empty() {
            self.cleanup_sources(
                session,
                flags,
                route,
                &name,
                cleanup_sources,
                cleanup_scenes,
                &mut removed_scenes,
                &mut removed_by_name,
                &mut failures,
                &mut cleanup_failed,
            )?;
        }

        // --- 8. Excluded-scene cleanup: never leave active source items there ---
        // Only when the exact active input exists (existing or just created); the
        // input is never created just to remove it from excluded scenes.
        if active_input_exists && !excluded_scenes.is_empty() {
            self.cleanup_excluded_scenes(
                session,
                flags,
                &name,
                excluded_scenes,
                &mut removed_scenes,
                &mut removed_by_name,
                &mut failures,
                &mut cleanup_failed,
            )?;
        }

        // --- 9. Result ---
        let ok = failures.is_empty();
        let changed = !added_scenes.is_empty() || !removed_scenes.is_empty();
        let message = if !ok {
            format!("Could not auto-sync '{name}': {}.", failures.join("; "))
        } else {
            let mut parts: Vec<String> = Vec::new();
            if created {
                parts.push(format!("created '{name}'"));
            }
            if !added_scenes.is_empty() {
                parts.push(format!(
                    "added '{name}' to {} ({})",
                    scene_count(added_scenes.len()),
                    added_scenes.join(", ")
                ));
            }
            for (cleanup_name, scenes) in &removed_by_name {
                if !scenes.is_empty() {
                    parts.push(format!(
                        "removed '{cleanup_name}' from {} ({})",
                        scene_count(scenes.len()),
                        scenes.join(", ")
                    ));
                }
            }
            if !ensure_active && parts.is_empty() {
                format!("No managed scene needs '{name}' yet \u{2014} nothing was changed.")
            } else if parts.is_empty() {
                format!("'{name}' is already in place \u{2014} no changes.")
            } else {
                format!("{}.", capitalize_first(parts.join("; ")))
            }
        };
        Ok(SyncReport {
            ok,
            changed,
            added_scenes,
            removed_scenes,
            cleanup_failed,
            message,
        })
    }

    /// Removes top-level scene items of each pending cleanup source (`{ route, name }`)
    /// from `cleanup_scenes`. Never touches the active route+name; a missing input is
    /// confirmed (no-op); a foreign-kind input is left alone; any `GetInputList` /
    /// scene read / `RemoveSceneItem` failure sets `cleanup_failed` and is collected
    /// in `failures` for the caller to retry. Inputs are never deleted; excluded
    /// scenes are not in `cleanup_scenes`.
    #[allow(clippy::too_many_arguments)]
    fn cleanup_sources(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        active_route: AudioRoute,
        active_name: &str,
        cleanup_sources: &[CleanupSource],
        cleanup_scenes: &[String],
        removed_scenes: &mut Vec<String>,
        removed_by_name: &mut Vec<(String, Vec<String>)>,
        failures: &mut Vec<String>,
        cleanup_failed: &mut bool,
    ) -> Result<(), SessionExit> {
        // Never clean the active route's exact source.
        let targets: Vec<&CleanupSource> = cleanup_sources
            .iter()
            .filter(|source| !(source.route == active_route && source.name == active_name))
            .collect();
        if targets.is_empty() {
            return Ok(());
        }
        let inputs = match self.call(session, flags, "GetInputList", None) {
            CallResult::Ok(response) => protocol::parse_input_list(&response.data),
            CallResult::Failed(response) => {
                *cleanup_failed = true;
                failures.push(format!(
                    "could not read the OBS input list for cleanup: {}",
                    response.error_text()
                ));
                return Ok(());
            }
            CallResult::Timeout => {
                *cleanup_failed = true;
                failures.push(
                    "could not read the OBS input list for cleanup: OBS did not answer GetInputList in time"
                        .to_owned(),
                );
                return Ok(());
            }
            CallResult::Exit(exit) => return Err(exit),
        };
        for source in targets {
            let Some(input) = inputs.iter().find(|input| input.name == source.name) else {
                continue; // confirmed absent
            };
            if !input_matches_route(input, source.route) {
                continue; // a foreign-kind input is never adopted or modified
            }
            let mut source_removed: Vec<String> = Vec::new();
            for scene in cleanup_scenes {
                let items = match self.call(
                    session,
                    flags,
                    "GetSceneItemList",
                    Some(json!({ "sceneName": scene })),
                ) {
                    CallResult::Ok(response) => protocol::parse_scene_items(&response.data),
                    CallResult::Failed(response) => {
                        *cleanup_failed = true;
                        failures.push(format!(
                            "could not check \u{201c}{scene}\u{201d} for '{}': {}",
                            source.name,
                            response.error_text()
                        ));
                        continue;
                    }
                    CallResult::Timeout => {
                        *cleanup_failed = true;
                        failures.push(format!(
                            "could not check \u{201c}{scene}\u{201d} for '{}': OBS did not answer GetSceneItemList in time",
                            source.name
                        ));
                        continue;
                    }
                    CallResult::Exit(exit) => return Err(exit),
                };
                let mut scene_removed = false;
                for item in items.iter().filter(|item| item.source_name == source.name) {
                    let data = json!({
                        "sceneName": scene,
                        "sceneItemId": item.scene_item_id,
                    });
                    match self.call(session, flags, "RemoveSceneItem", Some(data)) {
                        CallResult::Ok(_) => {
                            if !scene_removed {
                                scene_removed = true;
                                source_removed.push(scene.clone());
                            }
                        }
                        CallResult::Failed(response) => {
                            *cleanup_failed = true;
                            failures.push(format!(
                                "could not remove '{}' from \u{201c}{scene}\u{201d}: {}",
                                source.name,
                                response.error_text()
                            ));
                        }
                        CallResult::Timeout => {
                            *cleanup_failed = true;
                            failures.push(format!(
                                "could not remove '{}' from \u{201c}{scene}\u{201d}: OBS did not answer RemoveSceneItem in time",
                                source.name
                            ));
                        }
                        CallResult::Exit(exit) => return Err(exit),
                    }
                }
            }
            if !source_removed.is_empty() {
                for scene in &source_removed {
                    if !removed_scenes.iter().any(|seen| seen == scene) {
                        removed_scenes.push(scene.clone());
                    }
                }
                removed_by_name.push((source.name.clone(), source_removed));
            }
        }
        Ok(())
    }

    /// Removes top-level scene items of the active source `name` from every excluded
    /// scene. Never creates an input or scene item and never deletes inputs; failures
    /// are collected in `failures` (making the sync not ok) and set `cleanup_failed`
    /// so the engine can retry automatically, while the remaining scenes/items are
    /// still attempted.
    #[allow(clippy::too_many_arguments)]
    fn cleanup_excluded_scenes(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        name: &str,
        excluded_scenes: &[String],
        removed_scenes: &mut Vec<String>,
        removed_by_name: &mut Vec<(String, Vec<String>)>,
        failures: &mut Vec<String>,
        cleanup_failed: &mut bool,
    ) -> Result<(), SessionExit> {
        let mut source_removed: Vec<String> = Vec::new();
        for scene in excluded_scenes {
            let items = match self.call(
                session,
                flags,
                "GetSceneItemList",
                Some(json!({ "sceneName": scene })),
            ) {
                CallResult::Ok(response) => protocol::parse_scene_items(&response.data),
                CallResult::Failed(response) => {
                    *cleanup_failed = true;
                    failures.push(format!(
                        "could not check excluded \u{201c}{scene}\u{201d}: {}",
                        response.error_text()
                    ));
                    continue;
                }
                CallResult::Timeout => {
                    *cleanup_failed = true;
                    failures.push(format!(
                        "could not check excluded \u{201c}{scene}\u{201d}: OBS did not answer GetSceneItemList in time"
                    ));
                    continue;
                }
                CallResult::Exit(exit) => return Err(exit),
            };
            let mut scene_removed = false;
            for item in items.iter().filter(|item| item.source_name == name) {
                let data = json!({
                    "sceneName": scene,
                    "sceneItemId": item.scene_item_id,
                });
                match self.call(session, flags, "RemoveSceneItem", Some(data)) {
                    CallResult::Ok(_) => {
                        if !scene_removed {
                            scene_removed = true;
                            source_removed.push(scene.clone());
                        }
                    }
                    CallResult::Failed(response) => {
                        *cleanup_failed = true;
                        failures.push(format!(
                            "could not remove '{name}' from excluded \u{201c}{scene}\u{201d}: {}",
                            response.error_text()
                        ));
                    }
                    CallResult::Timeout => {
                        *cleanup_failed = true;
                        failures.push(format!(
                            "could not remove '{name}' from excluded \u{201c}{scene}\u{201d}: OBS did not answer RemoveSceneItem in time"
                        ));
                    }
                    CallResult::Exit(exit) => return Err(exit),
                }
            }
        }
        if !source_removed.is_empty() {
            for scene in &source_removed {
                if !removed_scenes.iter().any(|seen| seen == scene) {
                    removed_scenes.push(scene.clone());
                }
            }
            removed_by_name.push((name.to_owned(), source_removed));
        }
        Ok(())
    }

    /// One cheap poll of the watched active-route source: input presence (exact name
    /// and route kind via `GetInputList`) every poll, and top-level scene-item
    /// presence per cached scene on the scan cadence (`presence_scan_due`). The next
    /// poll is scheduled only after this poll finishes. Scene scans share one bounded
    /// budget and abort remaining scenes on the first failure/timeout. Emits
    /// `SourceObserved` only when the observed state changed; OBS-level failures skip
    /// the update silently (no log spam).
    fn poll_source_watch(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
        watch: &mut SourceWatch,
    ) -> Result<(), SessionExit> {
        let result = self.poll_source_watch_inner(session, config, flags, watch);
        // Schedule the following poll after this one completes, not when it starts.
        watch.next_poll = Instant::now() + SOURCE_POLL_INTERVAL;
        result
    }

    fn poll_source_watch_inner(
        &mut self,
        session: &mut Session,
        config: &ObsConfig,
        flags: &mut SessionFlags,
        watch: &mut SourceWatch,
    ) -> Result<(), SessionExit> {
        if flags.source_scan_now {
            flags.source_scan_now = false;
            watch.force_scan = true;
        }
        let Some(route) = self.watch_route else {
            return Ok(());
        };
        if watch.route != Some(route) {
            // A different route: drop cached presence so the previous route's
            // observation is never reused, and scan the new route's presence right away.
            watch.route = Some(route);
            watch.last_emitted = None;
            watch.cached_presence = None;
            watch.force_scan = true;
            watch.polls_since_scan = 0;
        }
        let derived_name = obs_source_name(&config.source_name, route);
        if self.known_scenes.is_empty() {
            // No scene list yet: nothing to observe.
            return Ok(());
        }
        let scenes = self.known_scenes.clone();
        let deadline = Instant::now() + SOURCE_POLL_BUDGET;

        // 1. Input list: resolve the active source with the route's resolution rule
        // (Cable exact name; plugin route same rule as setup/auto-sync/remove).
        let Some(timeout) = poll_timeout(deadline) else {
            watch.force_scan = true;
            return Ok(());
        };
        let inputs = match self.call_with_timeout(session, flags, "GetInputList", None, timeout) {
            CallResult::Ok(response) => protocol::parse_input_list(&response.data),
            CallResult::Failed(_) | CallResult::Timeout => return Ok(()),
            CallResult::Exit(exit) => return Err(exit),
        };
        let resolved_name = match route {
            AudioRoute::Cable => inputs
                .iter()
                .find(|input| {
                    input.name == derived_name && input_matches_route(input, AudioRoute::Cable)
                })
                .map(|input| input.name.clone()),
            AudioRoute::ObsPlugin => match resolve_plugin_source(&inputs, &derived_name) {
                PluginSourceResolution::Resolved {
                    name,
                    existing: true,
                } => Some(name),
                PluginSourceResolution::Resolved {
                    existing: false, ..
                }
                | PluginSourceResolution::WrongKind { .. } => None,
            },
        };
        let Some(name) = resolved_name else {
            watch.cached_presence = Some(WatchedPresence {
                source_name: derived_name,
                source_found: false,
                present_scenes: Vec::new(),
                disabled_scenes: Vec::new(),
            });
            watch.force_scan = false;
            watch.polls_since_scan = 0;
            let observed = ObservedSource {
                route,
                source_found: false,
                present_scenes: Vec::new(),
                disabled_scenes: Vec::new(),
            };
            return self.emit_observed(watch, observed);
        };

        // 2. Top-level scene item presence: first poll / changes / every Nth poll.
        // A change in the resolved input name (e.g. a legacy plugin input replaced
        // by the exact derived one) also forces a fresh scan.
        if watch
            .cached_presence
            .as_ref()
            .is_none_or(|presence| !presence.source_found || presence.source_name != name)
        {
            watch.force_scan = true;
        }
        watch.polls_since_scan = watch.polls_since_scan.saturating_add(1);
        let presence = if watch.scan_due() {
            match self.scan_source_presence(session, flags, &name, &scenes, deadline) {
                PresenceScan::Ok(presence) => {
                    watch.cached_presence = Some(presence.clone());
                    watch.force_scan = false;
                    watch.polls_since_scan = 0;
                    presence
                }
                PresenceScan::Failed => {
                    // Abort the scan; keep the previous presence for this poll when it
                    // belongs to a found source, otherwise skip emitting and retry next.
                    watch.force_scan = true;
                    match &watch.cached_presence {
                        Some(presence) if presence.source_found => presence.clone(),
                        _ => return Ok(()),
                    }
                }
                PresenceScan::Exit(exit) => return Err(exit),
            }
        } else {
            match &watch.cached_presence {
                Some(presence) if presence.source_found => presence.clone(),
                _ => return Ok(()),
            }
        };
        let observed = ObservedSource {
            route,
            source_found: true,
            present_scenes: presence.present_scenes,
            disabled_scenes: presence.disabled_scenes,
        };
        self.emit_observed(watch, observed)
    }

    /// Scans top-level scene-item presence for `name` in every scene, bounded by
    /// `deadline`. A failed/timed-out scene read aborts the remaining scenes.
    fn scan_source_presence(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        name: &str,
        scenes: &[String],
        deadline: Instant,
    ) -> PresenceScan {
        let mut present_scenes = Vec::new();
        let mut disabled_scenes = Vec::new();
        for scene in scenes {
            let Some(timeout) = poll_timeout(deadline) else {
                return PresenceScan::Failed;
            };
            let items = match self.call_with_timeout(
                session,
                flags,
                "GetSceneItemList",
                Some(json!({ "sceneName": scene })),
                timeout,
            ) {
                CallResult::Ok(response) => protocol::parse_scene_items(&response.data),
                CallResult::Failed(_) | CallResult::Timeout => return PresenceScan::Failed,
                CallResult::Exit(exit) => return PresenceScan::Exit(exit),
            };
            let mut matching = items
                .iter()
                .filter(|item| item.source_name == name)
                .peekable();
            if matching.peek().is_none() {
                continue;
            }
            present_scenes.push(scene.clone());
            if matching.all(|item| !item.enabled) {
                disabled_scenes.push(scene.clone());
            }
        }
        PresenceScan::Ok(WatchedPresence {
            source_name: name.to_owned(),
            source_found: true,
            present_scenes,
            disabled_scenes,
        })
    }

    /// Emits `SourceObserved` only when `observed` differs from the last emitted state.
    fn emit_observed(
        &mut self,
        watch: &mut SourceWatch,
        observed: ObservedSource,
    ) -> Result<(), SessionExit> {
        if watch.last_emitted.as_ref() == Some(&observed) {
            return Ok(());
        }
        watch.last_emitted = Some(observed.clone());
        self.emit(ObsEvent::SourceObserved {
            route: observed.route,
            source_found: observed.source_found,
            present_scenes: observed.present_scenes,
            disabled_scenes: observed.disabled_scenes,
        });
        Ok(())
    }

    /// Monitor type NONE, so the source never plays back into the stream mix.
    /// Best effort: failures (older/newer servers) are ignored.
    fn set_monitor_none(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        name: &str,
    ) -> Result<(), SessionExit> {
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
        Ok(())
    }

    /// Makes sure `name` is an enabled scene item in every scene.
    ///
    /// Real OBS does NOT refuse duplicate scene items, so check GetSceneItemList
    /// first; "already exists" errors are still tolerated for other servers.
    /// An existing item can be disabled (the user unchecked it in OBS), in which
    /// case it produces no audio in that scene: re-enable every disabled copy with
    /// SetSceneItemEnabled before counting the scene as covered.
    fn cover_scenes(
        &mut self,
        session: &mut Session,
        flags: &mut SessionFlags,
        name: &str,
        scenes: &[String],
        created_scene: Option<&str>,
    ) -> Result<SceneCoverage, SessionExit> {
        let mut coverage = SceneCoverage::default();

        for scene in scenes {
            if created_scene == Some(scene.as_str()) {
                // CreateInput already added it as an enabled item in this scene.
                coverage.present += 1;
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
                coverage.present += 1;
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
                    coverage.reenabled += 1;
                }
                if let Some(reason) = scene_error {
                    coverage.reenable_failed.push(format!("{scene} ({reason})"));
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
                    coverage.added += 1;
                    coverage.present += 1;
                }
                CallResult::Failed(response) if response.is_already_exists() => {
                    coverage.present += 1;
                }
                CallResult::Failed(response)
                    if response.status.code == protocol::REQUEST_UNKNOWN_TYPE =>
                {
                    coverage.failed.push(format!(
                        "{scene} (this OBS WebSocket version lacks CreateSceneItem)"
                    ));
                }
                CallResult::Failed(response) => {
                    coverage
                        .failed
                        .push(format!("{scene} ({})", response.error_text()));
                }
                CallResult::Timeout => coverage
                    .failed
                    .push(format!("{scene} (no answer from OBS)")),
                CallResult::Exit(exit) => return Err(exit),
            }
        }
        Ok(coverage)
    }
}

#[derive(Default)]
struct SceneCoverage {
    added: usize,
    present: usize,
    reenabled: usize,
    failed: Vec<String>,
    reenable_failed: Vec<String>,
}

impl SceneCoverage {
    fn ok(&self) -> bool {
        self.failed.is_empty() && self.reenable_failed.is_empty()
    }
}

/// Scene-coverage wording shared by both setup routes: added / already in /
/// in X of Y scenes, re-enable counts and per-scene failures. Returns the
/// message parts and whether every scene succeeded.
fn scene_coverage_parts(
    coverage: &SceneCoverage,
    total: usize,
    created: bool,
) -> (Vec<String>, bool) {
    let mut parts = Vec::new();
    let ok = coverage.ok();
    if ok {
        let reenabled_note = if coverage.reenabled > 0 {
            Some(format!(
                "re-enabled it in {}",
                scene_count(coverage.reenabled)
            ))
        } else {
            None
        };
        if created || coverage.added == total {
            parts.push(format!("added it to {}", scene_count(total)));
        } else if coverage.added == 0 {
            if let Some(note) = reenabled_note {
                parts.push(format!("it is already in {}; {note}", scene_count(total)));
            } else {
                parts.push(format!("it is already in {}", scene_count(total)));
            }
        } else {
            let unit = if coverage.added == 1 {
                "scene"
            } else {
                "scenes"
            };
            let base = format!(
                "added it to {} more {unit} (now in all {total})",
                coverage.added
            );
            match reenabled_note {
                Some(note) => parts.push(format!("{base}; {note}")),
                None => parts.push(base),
            }
        }
    } else {
        parts.push(format!("it is in {} of {total} scenes", coverage.present));
        if !coverage.failed.is_empty() {
            parts.push(format!(
                "could not add it to {}: {}",
                coverage.failed.len(),
                coverage.failed.join(", ")
            ));
        }
        if !coverage.reenable_failed.is_empty() {
            parts.push(format!(
                "could not re-enable it in {}: {}",
                scene_count(coverage.reenable_failed.len()),
                coverage.reenable_failed.join(", ")
            ));
        }
    }
    (parts, ok)
}

/// OBS input kinds from `GetInputKindList`'s `responseData`.
fn parse_input_kinds(data: &Value) -> Vec<String> {
    data.get("inputKinds")
        .and_then(Value::as_array)
        .map(|kinds| {
            kinds
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// True when an OBS input is of the direct source plugin kind, versioned or not.
fn input_is_plugin_kind(input: &protocol::InputInfo) -> bool {
    is_plugin_input_kind(&input.kind)
        || input
            .unversioned_kind
            .as_deref()
            .is_some_and(is_plugin_input_kind)
}

/// Result of resolving the plugin-route source against the OBS input list.
enum PluginSourceResolution {
    /// Use `name`: an existing plugin-kind input when `existing` is true, otherwise
    /// the derived name to create.
    Resolved { name: String, existing: bool },
    /// The exact derived name exists in OBS with another kind: a collision that
    /// must not adopt anything or modify anything.
    WrongKind {
        name: String,
        input: protocol::InputInfo,
    },
}

/// Shared plugin-route source resolution used by setup, remove, automatic sync
/// and the source watch/presence poll: the exact derived name wins when it exists
/// (a wrong-kind input with that exact name is a collision); otherwise the
/// alphabetically first existing plugin-kind input is reused; otherwise the
/// derived name is the source to create / report missing. Cable route never uses
/// this fallback and stays exact-name only.
fn resolve_plugin_source(
    inputs: &[protocol::InputInfo],
    derived_name: &str,
) -> PluginSourceResolution {
    if let Some(input) = inputs.iter().find(|input| input.name == derived_name) {
        if !input_is_plugin_kind(input) {
            return PluginSourceResolution::WrongKind {
                name: derived_name.to_owned(),
                input: input.clone(),
            };
        }
        return PluginSourceResolution::Resolved {
            name: derived_name.to_owned(),
            existing: true,
        };
    }
    let mut plugin_inputs: Vec<&protocol::InputInfo> = inputs
        .iter()
        .filter(|input| input_is_plugin_kind(input))
        .collect();
    plugin_inputs.sort_by(|a, b| a.name.cmp(&b.name));
    match plugin_inputs.first() {
        Some(input) => PluginSourceResolution::Resolved {
            name: input.name.clone(),
            existing: true,
        },
        None => PluginSourceResolution::Resolved {
            name: derived_name.to_owned(),
            existing: false,
        },
    }
}

/// True when an OBS input matches the exact source kind of `route`.
fn input_matches_route(input: &protocol::InputInfo, route: AudioRoute) -> bool {
    match route {
        AudioRoute::Cable => input.is_kind(protocol::INPUT_KIND_WASAPI),
        AudioRoute::ObsPlugin => input_is_plugin_kind(input),
    }
}

/// Message for an exact-name collision with an input of another kind (same wording as
/// the manual setup collision errors).
fn wrong_kind_message(name: &str, route: AudioRoute, input: &protocol::InputInfo) -> String {
    let kind = input.unversioned_kind.as_deref().unwrap_or({
        if input.kind.is_empty() {
            "unknown kind"
        } else {
            &input.kind
        }
    });
    match route {
        AudioRoute::Cable => format!(
            "'{name}' already exists in OBS but is not an Audio Input Capture ({kind}). Rename or remove it, or choose another source name in Settings."
        ),
        AudioRoute::ObsPlugin => format!(
            "'{name}' already exists in OBS but is not an Obs Music Manager direct source ({kind}). Rename or remove it, or choose another source name in Settings."
        ),
    }
}

/// Uppercases the first character of `text` (for sentence-style status messages).
fn capitalize_first(text: String) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => text,
    }
}

fn output_active(data: &Value) -> bool {
    data.get("outputActive")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_background_request(request_type: &str) -> bool {
    matches!(
        request_type,
        "GetStreamStatus" | "GetRecordStatus" | "GetInputKindList"
    )
}

fn scene_count(count: usize) -> String {
    if count == 1 {
        "1 scene".to_owned()
    } else {
        format!("{count} scenes")
    }
}

fn scene_item_count(count: usize) -> String {
    if count == 1 {
        "1 scene item".to_owned()
    } else {
        format!("{count} scene items")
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
