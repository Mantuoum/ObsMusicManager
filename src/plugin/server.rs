//! Windows named-pipe server for the direct OBS audio source plugin (F-01).
//!
//! One server thread owns the listening pipe instance and re-posts it immediately after each
//! connection. Each accepted plugin connection gets a reader thread and a writer thread:
//!
//! * the writer is the sole writer (app HELLO, ERROR, STATE, AUDIO, PING);
//! * the reader handles CREDIT, STATUS, PONG, PING (ignored) and ERROR frames and enforces the
//!   peer liveness timeout;
//! * [`LinkHandle::offer_audio`] only touches a short-held mutex and a bounded queue (never pipe
//!   I/O), so the audio pump can never block on the pipe or a stalled plugin.
//!
//! All pipe I/O uses overlapped I/O with per-operation events, a stop event and a per-connection
//! cancel event. Handles close only after both connection threads have been joined.

use std::mem::{size_of, zeroed};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Receiver, RecvTimeoutError, Sender};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::api::{AudioRoute, PluginLinkState, PluginLinkView, PluginStats};
use crate::plugin::protocol::{
    build_audio_payload, build_error, build_hello, build_ping, build_state, compare_spoken_version,
    encode_frame, kind_name, parse_credit, parse_error, parse_hello_lenient, parse_nonce,
    parse_status, parse_wire_header, validate_hello, Compatibility, EnqueueResult, HelloInfo,
    OutboundQueue, StatusInfo, APP_VERSION, AUDIO_SAMPLES, FRAME_HEADER_BYTES, KIND_AUDIO,
    KIND_CREDIT, KIND_ERROR, KIND_HELLO, KIND_PING, KIND_PONG, KIND_STATE, KIND_STATUS,
    PACKET_FRAMES, PIPE_NAME, PLUGIN_VERSION, PROTOCOL_VERSION, RING_PACKETS, ROLE_APP,
    ROLE_PLUGIN, ROUTE_CABLE, ROUTE_PLUGIN,
};

const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
const STATS_MIN_INTERVAL: Duration = Duration::from_millis(950);
const WRITER_IDLE_SLICE: Duration = Duration::from_millis(50);

/// Server settings. Tests inject a unique pipe name and short liveness/ping timeouts.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub pipe_name: String,
    pub require_obs_client: bool,
    pub liveness_timeout: Duration,
    pub ping_interval: Duration,
    pub write_timeout: Duration,
    /// Quiet period after the last rejected handshake before the link view returns to
    /// `Listening` (each new rejection restarts it, so a retrying incompatible plugin stays
    /// `Incompatible`/`Error` continuously).
    pub reject_quiet_period: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            pipe_name: PIPE_NAME.to_string(),
            require_obs_client: true,
            liveness_timeout: Duration::from_secs(3),
            ping_interval: Duration::from_secs(1),
            write_timeout: Duration::from_millis(250),
            reject_quiet_period: Duration::from_millis(1500),
        }
    }
}

/// Events emitted by the plugin link for the engine/UI.
#[derive(Clone, Debug, PartialEq)]
pub enum PluginEvent {
    /// State/version/detail changes and throttled (~1 Hz) stats refreshes while connected.
    Link(PluginLinkView),
    /// Diagnostic log line; `level` is `"info"`, `"warn"` or `"error"`.
    Log { level: String, text: String },
}

/// Cloneable handle to the plugin pipe server and outbound audio queue.
#[derive(Clone)]
pub struct LinkHandle {
    token: Arc<HandleToken>,
}

impl LinkHandle {
    /// Non-blocking. `packet` = 480 interleaved stereo f32 frames (960 samples).
    /// Queues only when connected + audio allowed + credits > 0, into a bounded 3-packet queue
    /// (drop-oldest, returning that packet's credit locally). Never blocks on the pipe.
    pub fn offer_audio(&self, packet: &[f32; AUDIO_SAMPLES]) -> bool {
        let shared = &self.token.shared;
        let mut st = shared.lock();
        if !st.connected || !st.audio_allowed {
            st.outbound.note_dropped();
            return false;
        }
        let sample_pos = st.sample_pos;
        match st.outbound.enqueue(packet, sample_pos) {
            EnqueueResult::DroppedNoCredit => false,
            EnqueueResult::Queued | EnqueueResult::QueuedAfterDrop => {
                st.sample_pos = st.sample_pos.wrapping_add(PACKET_FRAMES as u64);
                Shared::notify_writer_locked(&st);
                true
            }
        }
    }

    /// State reported to the plugin in STATE frames (sent on handshake and on change).
    pub fn set_state(&self, streaming: bool, route: AudioRoute) {
        let shared = &self.token.shared;
        let mut st = shared.lock();
        if st.streaming == streaming && st.route == route {
            return;
        }
        st.streaming = streaming;
        st.route = route;
        st.sample_pos = 0;
        st.state_dirty = true;
        if st.connected {
            st.emit_current_locked(&shared.events);
        }
        Shared::notify_writer_locked(&st);
    }

    /// True when connected with protocol 1 and spoken version >= expected
    /// (`Current` or `NewerCompatible`).
    pub fn audio_allowed(&self) -> bool {
        let st = self.token.shared.lock();
        st.connected && st.audio_allowed
    }

    /// Latest link view (same value emitted in [`PluginEvent::Link`]).
    pub fn view(&self) -> PluginLinkView {
        self.token.shared.lock().build_view()
    }

    /// Stops the server thread, cancels any active connection and waits for the threads to exit.
    /// Idempotent. Dropping the last [`LinkHandle`] does this automatically.
    pub fn shutdown(&self) {
        self.token.stop_and_join();
    }
}

struct HandleToken {
    shared: Arc<Shared>,
    manager: Mutex<Option<JoinHandle<()>>>,
}

impl HandleToken {
    fn stop_and_join(&self) {
        self.shared.request_stop();
        let handle = self.manager.lock().ok().and_then(|mut guard| guard.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Drop for HandleToken {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Starts the production plugin pipe server (fixed pipe name, requires an `obs64.exe` client,
/// 3 s liveness timeout, 1 Hz PING).
pub fn spawn() -> (LinkHandle, Receiver<PluginEvent>) {
    spawn_configured(ServerConfig::default())
}

/// Starts the server on a test/custom pipe name without the `obs64.exe` client image check.
pub fn spawn_with_pipe(pipe_name: &str) -> (LinkHandle, Receiver<PluginEvent>) {
    spawn_configured(ServerConfig {
        pipe_name: pipe_name.to_string(),
        require_obs_client: false,
        ..ServerConfig::default()
    })
}

/// Convenience variant with an explicit pipe name and client-identity requirement.
pub fn spawn_with_config(
    pipe_name: &str,
    require_obs_client: bool,
) -> (LinkHandle, Receiver<PluginEvent>) {
    spawn_configured(ServerConfig {
        pipe_name: pipe_name.to_string(),
        require_obs_client,
        ..ServerConfig::default()
    })
}

/// Starts the server with full configuration (custom timeouts for tests).
///
/// Never panics: if the stop event or the server thread cannot be created, returns a safe
/// no-op handle whose view is [`PluginLinkState::Error`] with the failure detail.
pub fn spawn_configured(config: ServerConfig) -> (LinkHandle, Receiver<PluginEvent>) {
    let (events_tx, events_rx) = unbounded();
    let stop_event = match OwnedHandle::create() {
        Ok(event) => event,
        Err(message) => {
            return failed_link_handle(format!("could not create server stop event: {message}"));
        }
    };
    let shared = Arc::new(Shared {
        state: Mutex::new(LinkState::new()),
        stop: AtomicBool::new(false),
        stop_event,
        events: events_tx,
    });
    let token = Arc::new(HandleToken {
        shared: Arc::clone(&shared),
        manager: Mutex::new(None),
    });
    let thread_shared = Arc::clone(&shared);
    match thread::Builder::new()
        .name("omm-plugin-server".into())
        .spawn(move || server_thread(thread_shared, config))
    {
        Ok(join) => {
            if let Ok(mut guard) = token.manager.lock() {
                *guard = Some(join);
            }
            (
                LinkHandle {
                    token: Arc::clone(&token),
                },
                events_rx,
            )
        }
        Err(error) => {
            let detail = format!("could not start plugin server thread: {error}");
            shared.stop.store(true, Ordering::SeqCst);
            {
                let mut st = shared.lock();
                st.connected = false;
                st.audio_allowed = false;
                st.link_state = PluginLinkState::Error;
                st.plugin_version = None;
                st.protocol = None;
                st.obs_version = None;
                st.detail = Some(detail.clone());
                st.outbound.reset_connection();
                st.status = StatusInfo::default();
                st.wake = None;
                st.pending_error = None;
                st.state_dirty = false;
                st.reader_done = false;
                st.generation = st.generation.wrapping_add(1);
                st.emit_current_locked(&shared.events);
            }
            shared.emit_log("error", format!("Plugin pipe server unavailable: {detail}"));
            (
                LinkHandle {
                    token: Arc::clone(&token),
                },
                events_rx,
            )
        }
    }
}

/// Builds a safe no-op handle in `Error` state when the server could not start.
pub(crate) fn failed_link_handle(detail: String) -> (LinkHandle, Receiver<PluginEvent>) {
    let (events_tx, events_rx) = unbounded();
    let mut state = LinkState::new();
    state.link_state = PluginLinkState::Error;
    state.detail = Some(detail.clone());
    state.generation = 1;
    state.emit_current_locked(&events_tx);
    let _ = events_tx.send(PluginEvent::Log {
        level: "error".to_string(),
        text: format!("Plugin pipe server unavailable: {detail}"),
    });
    let shared = Arc::new(Shared {
        state: Mutex::new(state),
        stop: AtomicBool::new(true),
        stop_event: OwnedHandle(HANDLE(std::ptr::null_mut())),
        events: events_tx,
    });
    let token = Arc::new(HandleToken {
        shared,
        manager: Mutex::new(None),
    });
    (LinkHandle { token }, events_rx)
}

// ---------------------------------------------------------------------------
// Shared link state
// ---------------------------------------------------------------------------

struct LinkState {
    connected: bool,
    audio_allowed: bool,
    link_state: PluginLinkState,
    plugin_version: Option<String>,
    protocol: Option<u16>,
    obs_version: Option<String>,
    detail: Option<String>,
    streaming: bool,
    route: AudioRoute,
    status: StatusInfo,
    outbound: OutboundQueue,
    sample_pos: u64,
    wake: Option<Sender<()>>,
    pending_error: Option<String>,
    state_dirty: bool,
    reader_done: bool,
    generation: u64,
    last_emitted_view: Option<PluginLinkView>,
    last_link_emit: Instant,
}

impl LinkState {
    fn new() -> Self {
        Self {
            connected: false,
            audio_allowed: false,
            link_state: PluginLinkState::Listening,
            plugin_version: None,
            protocol: None,
            obs_version: None,
            detail: None,
            streaming: false,
            route: AudioRoute::Cable,
            status: StatusInfo::default(),
            outbound: OutboundQueue::new(),
            sample_pos: 0,
            wake: None,
            pending_error: None,
            state_dirty: false,
            reader_done: false,
            generation: 0,
            last_emitted_view: None,
            last_link_emit: Instant::now(),
        }
    }

    /// Resets all link fields to the default `Listening` view (bumping the generation counter).
    fn reset_to_listening_locked(&mut self) {
        self.connected = false;
        self.audio_allowed = false;
        self.link_state = PluginLinkState::Listening;
        self.plugin_version = None;
        self.protocol = None;
        self.obs_version = None;
        self.detail = None;
        self.outbound.reset_connection();
        self.status = StatusInfo::default();
        self.wake = None;
        self.pending_error = None;
        self.state_dirty = false;
        self.reader_done = false;
        self.generation = self.generation.wrapping_add(1);
    }

    fn build_view(&self) -> PluginLinkView {
        let mut view = PluginLinkView {
            state: self.link_state,
            plugin_version: self.plugin_version.clone(),
            protocol: self.protocol,
            obs_version: self.obs_version.clone(),
            detail: self.detail.clone(),
            stats: None,
        };
        if self.connected {
            view.stats = Some(PluginStats {
                buffered_packets: self.status.buffered,
                capacity: self.status.capacity,
                underruns: self.status.underruns,
                overflows: self.status.overflows,
                plugin_flags: self.status.plugin_flags,
                packets_sent: self.outbound.packets_sent(),
                packets_dropped: self.outbound.packets_dropped(),
                streaming: self.streaming,
                route: self.route,
            });
        }
        view
    }

    /// Emits `PluginEvent::Link` only when the view actually changed since the last emit.
    fn emit_current_locked(&mut self, events: &Sender<PluginEvent>) {
        let view = self.build_view();
        if self.last_emitted_view.as_ref() == Some(&view) {
            return;
        }
        self.last_emitted_view = Some(view.clone());
        self.last_link_emit = Instant::now();
        let _ = events.send(PluginEvent::Link(view));
    }
}

struct Shared {
    state: Mutex<LinkState>,
    stop: AtomicBool,
    stop_event: OwnedHandle,
    events: Sender<PluginEvent>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, LinkState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn stop_event_handle(&self) -> HANDLE {
        self.stop_event.0
    }

    fn notify_writer_locked(st: &LinkState) {
        if let Some(tx) = &st.wake {
            let _ = tx.try_send(());
        }
    }

    fn notify_writer(&self) {
        let st = self.lock();
        Self::notify_writer_locked(&st);
    }

    fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if !self.stop_event.0 .0.is_null() {
            unsafe {
                let _ = SetEvent(self.stop_event.0);
            }
        }
        self.notify_writer();
    }

    fn emit_log(&self, level: &str, text: impl Into<String>) {
        let _ = self.events.send(PluginEvent::Log {
            level: level.to_string(),
            text: text.into(),
        });
    }

    fn emit_stats_if_due(&self, minimum: Duration) {
        let mut st = self.lock();
        if !st.connected {
            return;
        }
        if st.last_link_emit.elapsed() >= minimum {
            st.emit_current_locked(&self.events);
        }
    }

    fn publish_static_view(
        &self,
        state: PluginLinkState,
        plugin_version: Option<String>,
        protocol: Option<u16>,
        obs_version: Option<String>,
        detail: Option<String>,
    ) -> u64 {
        let mut st = self.lock();
        st.connected = false;
        st.audio_allowed = false;
        st.link_state = state;
        st.plugin_version = plugin_version;
        st.protocol = protocol;
        st.obs_version = obs_version;
        st.detail = detail;
        st.outbound.reset_connection();
        st.status = StatusInfo::default();
        st.wake = None;
        st.pending_error = None;
        st.state_dirty = false;
        st.reader_done = false;
        st.generation = st.generation.wrapping_add(1);
        st.emit_current_locked(&self.events);
        st.generation
    }

    fn publish_connected(
        &self,
        hello: &HelloInfo,
        audio_allowed: bool,
        detail: Option<String>,
        wake_tx: Sender<()>,
    ) {
        let mut st = self.lock();
        st.connected = true;
        st.audio_allowed = audio_allowed;
        st.link_state = PluginLinkState::Connected;
        st.plugin_version = Some(hello.version.clone());
        st.protocol = Some(PROTOCOL_VERSION);
        st.obs_version = if hello.obs_version.is_empty() {
            None
        } else {
            Some(hello.obs_version.clone())
        };
        st.detail = detail;
        st.outbound.reset_connection();
        st.status = StatusInfo {
            buffered: 0,
            capacity: RING_PACKETS,
            underruns: 0,
            overflows: 0,
            plugin_flags: 0,
        };
        st.wake = Some(wake_tx);
        st.pending_error = None;
        st.state_dirty = true;
        st.reader_done = false;
        st.generation = st.generation.wrapping_add(1);
        st.emit_current_locked(&self.events);
    }

    fn finish_connection(&self) {
        let mut st = self.lock();
        st.reset_to_listening_locked();
        st.emit_current_locked(&self.events);
    }
}

fn reset_rejected_view(shared: &Shared, generation: u64) {
    let mut st = shared.lock();
    if st.generation == generation
        && !st.connected
        && matches!(
            st.link_state,
            PluginLinkState::Incompatible | PluginLinkState::Error
        )
    {
        st.reset_to_listening_locked();
        st.emit_current_locked(&shared.events);
    }
}

/// Schedules the post-rejection return to `Listening` after a quiet period with no new rejected
/// handshake. Each rejection bumps `generation` and starts a new timer; superseded timers notice
/// the generation mismatch and exit promptly, so the view stays `Incompatible`/`Error`
/// continuously while an incompatible plugin keeps retrying. The timer also exits on stop/drop.
fn schedule_rejected_view_reset(shared: &Arc<Shared>, generation: u64, quiet_period: Duration) {
    let period = quiet_period.max(Duration::from_millis(1));
    let weak = Arc::downgrade(shared);
    let spawn_result = thread::Builder::new()
        .name("omm-plugin-reject-reset".into())
        .spawn(move || {
            let deadline = Instant::now() + period;
            loop {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                if shared.is_stopped() {
                    return;
                }
                {
                    let st = shared.lock();
                    if st.generation != generation
                        || st.connected
                        || !matches!(
                            st.link_state,
                            PluginLinkState::Incompatible | PluginLinkState::Error
                        )
                    {
                        return;
                    }
                }
                let now = Instant::now();
                if now >= deadline {
                    reset_rejected_view(&shared, generation);
                    return;
                }
                let remaining = deadline - now;
                drop(shared);
                thread::sleep(remaining.min(Duration::from_millis(25)));
            }
        });
    if spawn_result.is_err() {
        reset_rejected_view(shared, generation);
    }
}

// ---------------------------------------------------------------------------
// Win32 helpers
// ---------------------------------------------------------------------------

struct OwnedHandle(HANDLE);

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn create() -> Result<Self, String> {
        unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map(OwnedHandle)
            .map_err(|e| format!("CreateEventW failed: {}", e.message()))
    }

    /// Relinquishes ownership; the caller becomes responsible for closing the handle.
    fn into_raw(mut self) -> HANDLE {
        let handle = self.0;
        self.0 = HANDLE(std::ptr::null_mut());
        handle
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0 .0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedSd(PSECURITY_DESCRIPTOR);

impl Drop for OwnedSd {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0 .0)));
            }
        }
    }
}

fn win32_code(error: &windows::core::Error) -> u32 {
    let hr = error.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

fn current_user_sid_string() -> Result<String, String> {
    unsafe {
        let mut token = HANDLE(std::ptr::null_mut());
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| format!("OpenProcessToken failed: {}", e.message()))?;
        let result = (|| -> Result<String, String> {
            let mut needed = 0u32;
            let first = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
            if first.is_ok() || needed == 0 {
                return Err("GetTokenInformation returned an empty user buffer".into());
            }
            let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
            GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .map_err(|e| format!("GetTokenInformation(TokenUser) failed: {}", e.message()))?;
            let token_user = &*(buffer.as_ptr() as *const TOKEN_USER);
            let mut sid_string = PWSTR(std::ptr::null_mut());
            ConvertSidToStringSidW(token_user.User.Sid, &mut sid_string)
                .map_err(|e| format!("ConvertSidToStringSidW failed: {}", e.message()))?;
            let mut len = 0usize;
            while *sid_string.0.add(len) != 0 {
                len += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_string.0, len));
            let _ = LocalFree(Some(HLOCAL(sid_string.0.cast())));
            Ok(sid)
        })();
        let _ = CloseHandle(token);
        result
    }
}

/// Creates a pipe instance whose protected DACL allows only the current user SID.
fn create_listening_pipe(pipe_name: &str) -> Result<OwnedHandle, String> {
    let sid = current_user_sid_string()?;
    let sddl = format!("D:P(A;;GA;;;{sid})");
    let sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut raw_sd = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_wide.as_ptr()),
            SDDL_REVISION_1,
            &mut raw_sd,
            None,
        )
        .map_err(|e| {
            format!(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {}",
                e.message()
            )
        })?;
    }
    let sd = OwnedSd(raw_sd);
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0 .0,
        bInheritHandle: false.into(),
    };
    let name_wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(name_wide.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            0,
            Some(&security),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.0.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!("CreateNamedPipeW failed (error {})", err.0));
    }
    drop(sd);
    Ok(OwnedHandle(handle))
}

fn stop_signaled(stop_event: HANDLE) -> bool {
    unsafe { WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0 }
}

fn wait_stop(stop_event: HANDLE, timeout_ms: u32) -> bool {
    unsafe { WaitForSingleObject(stop_event, timeout_ms) == WAIT_OBJECT_0 }
}

fn duration_to_ms(duration: Duration) -> u32 {
    duration.as_millis().clamp(1, u32::MAX as u128) as u32
}

fn remaining_ms(deadline: Instant) -> u32 {
    let now = Instant::now();
    if now >= deadline {
        1
    } else {
        duration_to_ms(deadline.duration_since(now))
    }
}

fn make_overlapped(event: HANDLE) -> OVERLAPPED {
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = event;
    ov
}

fn cancel_pending(handle: HANDLE, ov: &mut OVERLAPPED) {
    unsafe {
        let _ = CancelIoEx(handle, Some(ov as *const OVERLAPPED));
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(handle, ov, &mut ignored, true);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum IoFail {
    Stopped,
    Cancelled,
    Timeout,
    Broken(String),
}

impl IoFail {
    fn describe(&self) -> String {
        match self {
            IoFail::Stopped => "server stopping".into(),
            IoFail::Cancelled => "connection cancelled".into(),
            IoFail::Timeout => "timeout".into(),
            IoFail::Broken(message) => message.clone(),
        }
    }
}

fn map_io_error(error: &windows::core::Error, what: &str) -> IoFail {
    let code = win32_code(error);
    if code == ERROR_BROKEN_PIPE.0 || code == ERROR_PIPE_NOT_CONNECTED.0 || code == ERROR_NO_DATA.0
    {
        IoFail::Broken("pipe closed".into())
    } else {
        IoFail::Broken(format!("pipe {what} failed: {}", error.message()))
    }
}

/// Waits for an overlapped operation, a stop request, a connection cancel or a timeout.
/// On stop/cancel/timeout the specific operation is cancelled and drained before returning.
fn wait_overlapped(
    pipe: HANDLE,
    io_event: HANDLE,
    stop_event: HANDLE,
    cancel_event: HANDLE,
    timeout_ms: u32,
    ov: &mut OVERLAPPED,
) -> Result<u32, IoFail> {
    let handles = [io_event, stop_event, cancel_event];
    let wr = unsafe { WaitForMultipleObjects(&handles, false, timeout_ms) };
    if wr.0 == WAIT_OBJECT_0.0 {
        let mut transferred = 0u32;
        unsafe { GetOverlappedResult(pipe, ov, &mut transferred, false) }
            .map(|()| transferred)
            .map_err(|e| map_io_error(&e, "io"))
    } else if wr.0 == WAIT_OBJECT_0.0 + 1 {
        cancel_pending(pipe, ov);
        Err(IoFail::Stopped)
    } else if wr.0 == WAIT_OBJECT_0.0 + 2 {
        cancel_pending(pipe, ov);
        Err(IoFail::Cancelled)
    } else if wr == WAIT_TIMEOUT {
        cancel_pending(pipe, ov);
        Err(IoFail::Timeout)
    } else {
        cancel_pending(pipe, ov);
        Err(IoFail::Broken("overlapped wait failed".into()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConnectOutcome {
    Connected,
    Stopped,
    Failed(String),
}

fn connect_named_pipe(pipe: HANDLE, event: HANDLE, stop_event: HANDLE) -> ConnectOutcome {
    unsafe {
        let _ = ResetEvent(event);
        let mut ov = make_overlapped(event);
        match ConnectNamedPipe(pipe, Some(&mut ov)) {
            Ok(()) => ConnectOutcome::Connected,
            Err(error) => {
                let code = win32_code(&error);
                if code == ERROR_PIPE_CONNECTED.0 {
                    ConnectOutcome::Connected
                } else if code == ERROR_IO_PENDING.0 {
                    let handles = [event, stop_event];
                    let wr = WaitForMultipleObjects(&handles, false, u32::MAX);
                    if wr.0 == WAIT_OBJECT_0.0 {
                        let mut transferred = 0u32;
                        match GetOverlappedResult(pipe, &ov, &mut transferred, false) {
                            Ok(()) => ConnectOutcome::Connected,
                            Err(e2) if win32_code(&e2) == ERROR_PIPE_CONNECTED.0 => {
                                ConnectOutcome::Connected
                            }
                            Err(e2) => ConnectOutcome::Failed(format!(
                                "ConnectNamedPipe failed: {}",
                                e2.message()
                            )),
                        }
                    } else if wr.0 == WAIT_OBJECT_0.0 + 1 {
                        cancel_pending(pipe, &mut ov);
                        ConnectOutcome::Stopped
                    } else {
                        cancel_pending(pipe, &mut ov);
                        ConnectOutcome::Failed("ConnectNamedPipe wait failed".into())
                    }
                } else if code == ERROR_NO_DATA.0 {
                    ConnectOutcome::Failed("client closed before connecting".into())
                } else {
                    ConnectOutcome::Failed(format!("ConnectNamedPipe failed: {}", error.message()))
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Connection + overlapped I/O
// ---------------------------------------------------------------------------

struct Connection {
    handle: HANDLE,
    read_event: OwnedHandle,
    write_event: OwnedHandle,
    cancel_event: OwnedHandle,
    cancelled: AtomicBool,
}

unsafe impl Send for Connection {}
unsafe impl Sync for Connection {}

impl Connection {
    fn new(handle: HANDLE) -> Result<Arc<Self>, String> {
        let read_event = match OwnedHandle::create() {
            Ok(event) => event,
            Err(error) => {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(error);
            }
        };
        let write_event = match OwnedHandle::create() {
            Ok(event) => event,
            Err(error) => {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(error);
            }
        };
        let cancel_event = match OwnedHandle::create() {
            Ok(event) => event,
            Err(error) => {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(error);
            }
        };
        Ok(Arc::new(Self {
            handle,
            read_event,
            write_event,
            cancel_event,
            cancelled: AtomicBool::new(false),
        }))
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        unsafe {
            let _ = SetEvent(self.cancel_event.0);
            let _ = CancelIoEx(self.handle, None);
        }
    }

    fn read_exact_until(
        &self,
        stop_event: HANDLE,
        buffer: &mut [u8],
        deadline: Instant,
    ) -> Result<(), IoFail> {
        let mut got = 0usize;
        while got < buffer.len() {
            if stop_signaled(stop_event) {
                return Err(IoFail::Stopped);
            }
            if self.is_cancelled() {
                return Err(IoFail::Cancelled);
            }
            let ms = remaining_ms(deadline);
            unsafe {
                let _ = ResetEvent(self.read_event.0);
            }
            let mut ov = make_overlapped(self.read_event.0);
            let want = (buffer.len() - got).min(u32::MAX as usize) as u32;
            let mut read = 0u32;
            let result = unsafe {
                ReadFile(
                    self.handle,
                    Some(&mut buffer[got..got + want as usize]),
                    Some(&mut read),
                    Some(&mut ov),
                )
            };
            let count = match result {
                Ok(()) => read as usize,
                Err(error) => {
                    let code = win32_code(&error);
                    if code == ERROR_IO_PENDING.0 {
                        let done = wait_overlapped(
                            self.handle,
                            self.read_event.0,
                            stop_event,
                            self.cancel_event.0,
                            ms,
                            &mut ov,
                        )?;
                        done as usize
                    } else {
                        return Err(map_io_error(&error, "read"));
                    }
                }
            };
            if count == 0 {
                return Err(IoFail::Broken("pipe closed".into()));
            }
            got += count;
        }
        Ok(())
    }

    fn write_all_timeout(
        &self,
        stop_event: HANDLE,
        bytes: &[u8],
        timeout: Duration,
    ) -> Result<(), IoFail> {
        let deadline = Instant::now() + timeout;
        let mut sent = 0usize;
        while sent < bytes.len() {
            if stop_signaled(stop_event) {
                return Err(IoFail::Stopped);
            }
            if self.is_cancelled() {
                return Err(IoFail::Cancelled);
            }
            let ms = remaining_ms(deadline);
            unsafe {
                let _ = ResetEvent(self.write_event.0);
            }
            let mut ov = make_overlapped(self.write_event.0);
            let mut written = 0u32;
            let result = unsafe {
                WriteFile(
                    self.handle,
                    Some(&bytes[sent..]),
                    Some(&mut written),
                    Some(&mut ov),
                )
            };
            let count = match result {
                Ok(()) => written as usize,
                Err(error) => {
                    let code = win32_code(&error);
                    if code == ERROR_IO_PENDING.0 {
                        let done = wait_overlapped(
                            self.handle,
                            self.write_event.0,
                            stop_event,
                            self.cancel_event.0,
                            ms,
                            &mut ov,
                        )?;
                        done as usize
                    } else {
                        return Err(map_io_error(&error, "write"));
                    }
                }
            };
            if count == 0 {
                return Err(IoFail::Broken("pipe write returned 0 bytes".into()));
            }
            sent += count;
        }
        Ok(())
    }

    fn write_frame(
        &self,
        stop_event: HANDLE,
        timeout: Duration,
        kind: u16,
        payload: &[u8],
    ) -> Result<(), IoFail> {
        let bytes = encode_frame(kind, payload)
            .map_err(|e| IoFail::Broken(format!("frame encode failed: {e}")))?;
        self.write_all_timeout(stop_event, &bytes, timeout)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.0.is_null() {
                let _ = CancelIoEx(self.handle, None);
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

struct WireFrame {
    protocol: u16,
    kind: u16,
    payload: Vec<u8>,
}

enum ReadFrameError {
    Io(IoFail),
    Protocol(String),
}

fn read_wire_frame(
    conn: &Connection,
    stop_event: HANDLE,
    timeout: Duration,
) -> Result<WireFrame, ReadFrameError> {
    let deadline = Instant::now() + timeout;
    let mut header = [0u8; FRAME_HEADER_BYTES];
    conn.read_exact_until(stop_event, &mut header, deadline)
        .map_err(ReadFrameError::Io)?;
    let parsed = parse_wire_header(&header).map_err(|e| ReadFrameError::Protocol(e.to_string()))?;
    let length = parsed.length as usize;
    let mut payload = vec![0u8; length];
    if length > 0 {
        conn.read_exact_until(stop_event, &mut payload, deadline)
            .map_err(ReadFrameError::Io)?;
    }
    Ok(WireFrame {
        protocol: parsed.protocol,
        kind: parsed.kind,
        payload,
    })
}

// ---------------------------------------------------------------------------
// Client identity check
// ---------------------------------------------------------------------------

fn client_image_basename(pipe: HANDLE) -> Result<String, String> {
    unsafe {
        let mut pid = 0u32;
        GetNamedPipeClientProcessId(pipe, &mut pid)
            .map_err(|e| format!("GetNamedPipeClientProcessId failed: {}", e.message()))?;
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .map_err(|e| format!("OpenProcess({pid}) failed: {}", e.message()))?;
        let mut buffer = vec![0u16; 32_768];
        let mut size = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(process);
        result.map_err(|e| format!("QueryFullProcessImageNameW failed: {}", e.message()))?;
        let path = String::from_utf16_lossy(&buffer[..size as usize]);
        let base = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        Ok(base.to_string())
    }
}

fn verify_client(conn: &Connection) -> Result<(), String> {
    match client_image_basename(conn.handle) {
        Ok(base) if base.eq_ignore_ascii_case("obs64.exe") => Ok(()),
        Ok(base) => Err(format!(
            "Rejected pipe client \"{base}\": expected obs64.exe"
        )),
        Err(error) => Err(format!(
            "Rejected pipe client: could not verify obs64.exe ({error})"
        )),
    }
}

// ---------------------------------------------------------------------------
// Handshake
// ---------------------------------------------------------------------------

enum HandshakeResult {
    Stopped,
    Retry {
        /// Generation of a rejected-handshake `Incompatible`/`Error` view to reset later.
        rejected_generation: Option<u64>,
    },
    Connected {
        hello: HelloInfo,
        audio_allowed: bool,
        detail: Option<String>,
    },
}

fn warn_once(last_warn: &mut Option<String>, shared: &Shared, key: &str, text: &str) {
    if last_warn.as_deref() == Some(key) {
        return;
    }
    *last_warn = Some(key.to_string());
    shared.emit_log("warn", text.to_string());
}

fn send_error_best_effort(conn: &Connection, stop_event: HANDLE, timeout: Duration, message: &str) {
    let payload = build_error(message);
    let _ = conn.write_frame(stop_event, timeout, KIND_ERROR, &payload);
}

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn perform_handshake(
    shared: &Shared,
    conn: &Connection,
    config: &ServerConfig,
    last_warn: &mut Option<String>,
) -> HandshakeResult {
    let stop_event = shared.stop_event_handle();
    let app_hello = build_hello(ROLE_APP, APP_VERSION, "");
    match conn.write_frame(stop_event, config.write_timeout, KIND_HELLO, &app_hello) {
        Ok(()) => {}
        Err(IoFail::Stopped) | Err(IoFail::Cancelled) => return HandshakeResult::Stopped,
        Err(fail) => {
            shared.emit_log(
                "info",
                format!("Plugin handshake write failed: {}", fail.describe()),
            );
            return HandshakeResult::Retry {
                rejected_generation: None,
            };
        }
    }
    let frame = match read_wire_frame(
        conn,
        stop_event,
        config.liveness_timeout.max(Duration::from_millis(10)),
    ) {
        Ok(frame) => frame,
        Err(ReadFrameError::Io(IoFail::Stopped)) | Err(ReadFrameError::Io(IoFail::Cancelled)) => {
            return HandshakeResult::Stopped;
        }
        Err(ReadFrameError::Io(fail)) => {
            shared.emit_log(
                "info",
                format!("Plugin handshake closed: {}", fail.describe()),
            );
            return HandshakeResult::Retry {
                rejected_generation: None,
            };
        }
        Err(ReadFrameError::Protocol(message)) => {
            send_error_best_effort(conn, stop_event, config.write_timeout, &message);
            let detail = format!("protocol error: {message}");
            let generation = shared.publish_static_view(
                PluginLinkState::Error,
                None,
                None,
                None,
                Some(detail.clone()),
            );
            warn_once(
                last_warn,
                shared,
                &format!("protocol-error:{detail}"),
                &format!("Plugin protocol error: {detail}"),
            );
            return HandshakeResult::Retry {
                rejected_generation: Some(generation),
            };
        }
    };

    if frame.protocol != PROTOCOL_VERSION {
        let hello = if frame.kind == KIND_HELLO {
            parse_hello_lenient(&frame.payload).ok()
        } else {
            None
        };
        let detail = format!("protocol {}; expected {PROTOCOL_VERSION}", frame.protocol);
        let plugin_version = hello.as_ref().map(|h| h.version.clone());
        let obs_version = hello.as_ref().and_then(|h| non_empty(&h.obs_version));
        send_error_best_effort(conn, stop_event, config.write_timeout, &detail);
        let generation = shared.publish_static_view(
            PluginLinkState::Incompatible,
            plugin_version,
            Some(frame.protocol),
            obs_version,
            Some(detail.clone()),
        );
        warn_once(
            last_warn,
            shared,
            &format!("protocol:{}", frame.protocol),
            &format!("Incompatible plugin: {detail}"),
        );
        return HandshakeResult::Retry {
            rejected_generation: Some(generation),
        };
    }

    if frame.kind != KIND_HELLO {
        let detail = format!(
            "first plugin frame was {}; expected HELLO",
            kind_name(frame.kind)
        );
        send_error_best_effort(conn, stop_event, config.write_timeout, &detail);
        let generation = shared.publish_static_view(
            PluginLinkState::Error,
            None,
            None,
            None,
            Some(detail.clone()),
        );
        warn_once(
            last_warn,
            shared,
            &format!("kind:{}", frame.kind),
            &format!("Plugin protocol error: {detail}"),
        );
        return HandshakeResult::Retry {
            rejected_generation: Some(generation),
        };
    }

    let hello = match parse_hello_lenient(&frame.payload) {
        Ok(hello) => hello,
        Err(message) => {
            send_error_best_effort(conn, stop_event, config.write_timeout, &message);
            let detail = format!("malformed plugin HELLO: {message}");
            let generation = shared.publish_static_view(
                PluginLinkState::Error,
                None,
                None,
                None,
                Some(detail.clone()),
            );
            warn_once(
                last_warn,
                shared,
                &format!("hello:{message}"),
                &format!("Plugin protocol error: {detail}"),
            );
            return HandshakeResult::Retry {
                rejected_generation: Some(generation),
            };
        }
    };

    if hello.protocol != PROTOCOL_VERSION {
        let detail = format!("protocol {}; expected {PROTOCOL_VERSION}", hello.protocol);
        send_error_best_effort(conn, stop_event, config.write_timeout, &detail);
        let generation = shared.publish_static_view(
            PluginLinkState::Incompatible,
            non_empty(&hello.version),
            Some(hello.protocol),
            non_empty(&hello.obs_version),
            Some(detail.clone()),
        );
        warn_once(
            last_warn,
            shared,
            &format!("protocol:{}", hello.protocol),
            &format!("Incompatible plugin: {detail}"),
        );
        return HandshakeResult::Retry {
            rejected_generation: Some(generation),
        };
    }

    if let Err(message) = validate_hello(&hello, ROLE_PLUGIN) {
        send_error_best_effort(conn, stop_event, config.write_timeout, &message);
        let detail = format!("plugin HELLO rejected: {message}");
        let generation = shared.publish_static_view(
            PluginLinkState::Error,
            non_empty(&hello.version),
            Some(hello.protocol),
            non_empty(&hello.obs_version),
            Some(detail.clone()),
        );
        warn_once(last_warn, shared, &format!("hello:{message}"), &detail);
        return HandshakeResult::Retry {
            rejected_generation: Some(generation),
        };
    }

    let compatibility = compare_spoken_version(hello.protocol, &hello.version);
    let audio_allowed = compatibility.audio_allowed();
    let detail = match &compatibility {
        Compatibility::Current | Compatibility::NewerCompatible => None,
        Compatibility::Outdated => Some(format!(
            "Plugin version {} is older than expected {PLUGIN_VERSION}",
            hello.version
        )),
        Compatibility::Incompatible(reason) => Some(reason.clone()),
    };
    if let Some(detail) = &detail {
        warn_once(
            last_warn,
            shared,
            &format!("version:{}:{detail}", hello.version),
            &format!("Plugin version mismatch: {detail}"),
        );
    }
    HandshakeResult::Connected {
        hello,
        audio_allowed,
        detail,
    }
}

// ---------------------------------------------------------------------------
// Reader / writer threads
// ---------------------------------------------------------------------------

fn finish_reader(shared: &Shared, reason: Option<String>) -> Option<String> {
    let wake = {
        let mut st = shared.lock();
        st.reader_done = true;
        st.wake.clone()
    };
    if let Some(tx) = wake {
        let _ = tx.try_send(());
    }
    reason
}

fn request_error(shared: &Shared, message: &str) {
    let wake = {
        let mut st = shared.lock();
        if st.pending_error.is_none() {
            st.pending_error = Some(message.to_string());
        }
        st.wake.clone()
    };
    if let Some(tx) = wake {
        let _ = tx.try_send(());
    }
}

fn reader_thread(
    shared: Arc<Shared>,
    conn: Arc<Connection>,
    config: ServerConfig,
) -> Option<String> {
    let stop_event = shared.stop_event_handle();
    let liveness = config.liveness_timeout.max(Duration::from_millis(10));
    loop {
        if shared.is_stopped() || conn.is_cancelled() {
            return finish_reader(&shared, None);
        }
        let frame = match read_wire_frame(&conn, stop_event, liveness) {
            Ok(frame) => frame,
            Err(ReadFrameError::Io(IoFail::Stopped))
            | Err(ReadFrameError::Io(IoFail::Cancelled)) => {
                return finish_reader(&shared, None);
            }
            Err(ReadFrameError::Io(IoFail::Timeout)) => {
                let reason = Some("liveness timeout".to_string());
                return finish_reader(&shared, reason);
            }
            Err(ReadFrameError::Io(IoFail::Broken(message))) => {
                if shared.is_stopped() || conn.is_cancelled() {
                    return finish_reader(&shared, None);
                }
                return finish_reader(&shared, Some(message));
            }
            Err(ReadFrameError::Protocol(message)) => {
                request_error(&shared, &message);
                return finish_reader(&shared, Some(format!("protocol error: {message}")));
            }
        };

        if frame.protocol != PROTOCOL_VERSION {
            let message = format!("protocol {}; expected {PROTOCOL_VERSION}", frame.protocol);
            request_error(&shared, &message);
            return finish_reader(&shared, Some(format!("protocol error: {message}")));
        }

        match frame.kind {
            KIND_CREDIT => match parse_credit(&frame.payload) {
                Ok(credits) => {
                    let mut st = shared.lock();
                    st.outbound.apply_credit(credits);
                    Shared::notify_writer_locked(&st);
                }
                Err(error) => {
                    let message = error.to_string();
                    request_error(&shared, &message);
                    return finish_reader(&shared, Some(format!("protocol error: {message}")));
                }
            },
            KIND_STATUS => match parse_status(&frame.payload) {
                Ok(status) => {
                    let mut st = shared.lock();
                    st.status = status;
                    if st.connected && st.last_link_emit.elapsed() >= STATS_MIN_INTERVAL {
                        st.emit_current_locked(&shared.events);
                    }
                }
                Err(error) => {
                    let message = error.to_string();
                    request_error(&shared, &message);
                    return finish_reader(&shared, Some(format!("protocol error: {message}")));
                }
            },
            KIND_PONG => {
                if let Err(error) = parse_nonce(&frame.payload) {
                    let message = error.to_string();
                    request_error(&shared, &message);
                    return finish_reader(&shared, Some(format!("protocol error: {message}")));
                }
                shared.emit_stats_if_due(STATS_MIN_INTERVAL);
            }
            KIND_PING => {
                if let Err(error) = parse_nonce(&frame.payload) {
                    let message = error.to_string();
                    request_error(&shared, &message);
                    return finish_reader(&shared, Some(format!("protocol error: {message}")));
                }
            }
            KIND_ERROR => {
                let text = parse_error(&frame.payload);
                shared.emit_log("warn", format!("Plugin reported error: {text}"));
                conn.cancel();
                let reason = format!("plugin error: {text}");
                return finish_reader(&shared, Some(reason));
            }
            KIND_HELLO => {
                let message = "unexpected duplicate HELLO frame".to_string();
                request_error(&shared, &message);
                return finish_reader(&shared, Some(format!("protocol error: {message}")));
            }
            KIND_AUDIO | KIND_STATE => {
                let message = format!("unexpected {} frame from plugin", kind_name(frame.kind));
                request_error(&shared, &message);
                return finish_reader(&shared, Some(format!("protocol error: {message}")));
            }
            other => {
                let message = format!("unknown frame kind {other}");
                request_error(&shared, &message);
                return finish_reader(&shared, Some(format!("protocol error: {message}")));
            }
        }
    }
}

fn writer_thread(
    shared: Arc<Shared>,
    conn: Arc<Connection>,
    config: ServerConfig,
    wake_rx: Receiver<()>,
) -> Option<String> {
    let stop_event = shared.stop_event_handle();
    let ping_interval = config.ping_interval.max(Duration::from_millis(1));
    let mut next_ping = Instant::now() + ping_interval;
    let mut next_stats = Instant::now() + STATS_MIN_INTERVAL;
    let mut nonce = 0u64;

    loop {
        if shared.is_stopped() || conn.is_cancelled() {
            break;
        }

        let pending_error = {
            let mut st = shared.lock();
            st.pending_error.take()
        };
        if let Some(message) = pending_error {
            let payload = build_error(&message);
            let _ = conn.write_frame(stop_event, config.write_timeout, KIND_ERROR, &payload);
            conn.cancel();
            return None;
        }

        let reader_done = shared.lock().reader_done;
        if reader_done {
            conn.cancel();
            break;
        }

        let state_frame = {
            let mut st = shared.lock();
            if st.state_dirty {
                st.state_dirty = false;
                Some((st.streaming, st.route))
            } else {
                None
            }
        };
        if let Some((streaming, route)) = state_frame {
            let route_byte = if route == AudioRoute::ObsPlugin {
                ROUTE_PLUGIN
            } else {
                ROUTE_CABLE
            };
            let payload = build_state(streaming, route_byte);
            if let Err(fail) =
                conn.write_frame(stop_event, config.write_timeout, KIND_STATE, &payload)
            {
                conn.cancel();
                if matches!(fail, IoFail::Stopped | IoFail::Cancelled) {
                    break;
                }
                return Some(fail.describe());
            }
        }

        for _ in 0..8 {
            if shared.is_stopped() || conn.is_cancelled() {
                break;
            }
            let packet = {
                let mut st = shared.lock();
                st.outbound.dequeue()
            };
            let Some(packet) = packet else {
                break;
            };
            let sample_slice: &[f32] = &packet.samples;
            let Ok(samples) = <&[f32; AUDIO_SAMPLES]>::try_from(sample_slice) else {
                let mut st = shared.lock();
                st.outbound.note_dropped();
                continue;
            };
            let payload = build_audio_payload(packet.seq, packet.sample_pos, samples);
            match conn.write_frame(stop_event, config.write_timeout, KIND_AUDIO, &payload) {
                Ok(()) => {
                    let mut st = shared.lock();
                    st.outbound.mark_sent();
                }
                Err(fail) => {
                    {
                        let mut st = shared.lock();
                        st.outbound.note_dropped();
                    }
                    conn.cancel();
                    if matches!(fail, IoFail::Stopped | IoFail::Cancelled) {
                        break;
                    }
                    return Some(fail.describe());
                }
            }
        }
        if conn.is_cancelled() || shared.is_stopped() {
            break;
        }

        let now = Instant::now();
        if now >= next_ping {
            nonce = nonce.wrapping_add(1);
            let payload = build_ping(nonce);
            if let Err(fail) =
                conn.write_frame(stop_event, config.write_timeout, KIND_PING, &payload)
            {
                conn.cancel();
                if matches!(fail, IoFail::Stopped | IoFail::Cancelled) {
                    break;
                }
                return Some(fail.describe());
            }
            next_ping = now + ping_interval;
            shared.emit_stats_if_due(STATS_MIN_INTERVAL);
        }
        if now >= next_stats {
            shared.emit_stats_if_due(STATS_MIN_INTERVAL);
            next_stats = now + STATS_MIN_INTERVAL;
        }

        let now = Instant::now();
        let next_tick = next_ping.min(next_stats);
        let wait = if next_tick > now {
            (next_tick - now).min(WRITER_IDLE_SLICE)
        } else {
            Duration::from_millis(1)
        };
        match wake_rx.recv_timeout(wait) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    conn.cancel();
    None
}

// ---------------------------------------------------------------------------
// Server accept loop
// ---------------------------------------------------------------------------

fn server_thread(shared: Arc<Shared>, config: ServerConfig) {
    let stop_event = shared.stop_event_handle();
    let connect_event = match OwnedHandle::create() {
        Ok(event) => event,
        Err(message) => {
            shared.publish_static_view(
                PluginLinkState::Error,
                None,
                None,
                None,
                Some(message.clone()),
            );
            shared.emit_log("error", format!("Plugin pipe server error: {message}"));
            return;
        }
    };
    let mut last_warn: Option<String> = None;

    while !shared.is_stopped() {
        let pipe = match create_listening_pipe(&config.pipe_name) {
            Ok(pipe) => pipe,
            Err(message) => {
                let detail = format!("Plugin pipe server error: {message}");
                shared.publish_static_view(
                    PluginLinkState::Error,
                    None,
                    None,
                    None,
                    Some(message.clone()),
                );
                warn_once(&mut last_warn, &shared, &format!("pipe:{message}"), &detail);
                if wait_stop(stop_event, 250) {
                    break;
                }
                continue;
            }
        };

        match connect_named_pipe(pipe.0, connect_event.0, stop_event) {
            ConnectOutcome::Connected => {}
            ConnectOutcome::Stopped => {
                drop(pipe);
                break;
            }
            ConnectOutcome::Failed(message) => {
                drop(pipe);
                shared.emit_log("info", format!("Plugin pipe connect failed: {message}"));
                if wait_stop(stop_event, 50) {
                    break;
                }
                continue;
            }
        }

        let conn = match Connection::new(pipe.into_raw()) {
            Ok(conn) => conn,
            Err(message) => {
                let detail = format!("Plugin pipe setup failed: {message}");
                shared.publish_static_view(
                    PluginLinkState::Error,
                    None,
                    None,
                    None,
                    Some(detail.clone()),
                );
                warn_once(&mut last_warn, &shared, &format!("conn:{message}"), &detail);
                if wait_stop(stop_event, 50) {
                    break;
                }
                continue;
            }
        };

        if config.require_obs_client {
            if let Err(detail) = verify_client(&conn) {
                let generation = shared.publish_static_view(
                    PluginLinkState::Error,
                    None,
                    None,
                    None,
                    Some(detail.clone()),
                );
                warn_once(
                    &mut last_warn,
                    &shared,
                    &format!("identity:{detail}"),
                    &detail,
                );
                conn.cancel();
                drop(conn);
                schedule_rejected_view_reset(&shared, generation, config.reject_quiet_period);
                if wait_stop(stop_event, 20) {
                    break;
                }
                continue;
            }
        }

        match perform_handshake(&shared, &conn, &config, &mut last_warn) {
            HandshakeResult::Stopped => {
                drop(conn);
                break;
            }
            HandshakeResult::Retry {
                rejected_generation,
            } => {
                conn.cancel();
                drop(conn);
                if let Some(generation) = rejected_generation {
                    schedule_rejected_view_reset(&shared, generation, config.reject_quiet_period);
                }
                continue;
            }
            HandshakeResult::Connected {
                hello,
                audio_allowed,
                detail,
            } => {
                last_warn = None;
                let (wake_tx, wake_rx) = bounded::<()>(1);
                shared.publish_connected(&hello, audio_allowed, detail.clone(), wake_tx.clone());
                let mut log_text = format!(
                    "Plugin connected: version {} (protocol {PROTOCOL_VERSION})",
                    if hello.version.is_empty() {
                        "(unknown)"
                    } else {
                        hello.version.as_str()
                    }
                );
                if !hello.obs_version.is_empty() {
                    log_text.push_str(&format!(", OBS {}", hello.obs_version));
                }
                if let Some(detail) = &detail {
                    log_text.push_str(&format!("; {detail}"));
                }
                shared.emit_log("info", log_text);

                let reader_shared = Arc::clone(&shared);
                let reader_conn = Arc::clone(&conn);
                let reader_config = config.clone();
                let reader = match thread::Builder::new()
                    .name("omm-plugin-reader".into())
                    .spawn(move || reader_thread(reader_shared, reader_conn, reader_config))
                {
                    Ok(handle) => handle,
                    Err(error) => {
                        conn.cancel();
                        drop(conn);
                        shared.emit_log(
                            "error",
                            format!("Failed to start plugin reader thread: {error}"),
                        );
                        shared.finish_connection();
                        continue;
                    }
                };

                let writer_shared = Arc::clone(&shared);
                let writer_conn = Arc::clone(&conn);
                let writer_config = config.clone();
                let writer = match thread::Builder::new()
                    .name("omm-plugin-writer".into())
                    .spawn(move || {
                        writer_thread(writer_shared, writer_conn, writer_config, wake_rx)
                    }) {
                    Ok(handle) => handle,
                    Err(error) => {
                        conn.cancel();
                        shared.notify_writer();
                        let _ = reader.join();
                        drop(conn);
                        shared.emit_log(
                            "error",
                            format!("Failed to start plugin writer thread: {error}"),
                        );
                        shared.finish_connection();
                        continue;
                    }
                };

                let reader_reason = reader.join().unwrap_or(None);
                shared.notify_writer();
                let writer_reason = writer.join().unwrap_or(None);
                conn.cancel();
                drop(conn);
                drop(wake_tx);
                let was_stopped = shared.is_stopped();
                shared.finish_connection();
                if !was_stopped {
                    match reader_reason.or(writer_reason) {
                        Some(reason) if !reason.is_empty() => {
                            shared.emit_log("info", format!("Plugin disconnected ({reason})"));
                        }
                        _ => shared.emit_log("info", "Plugin disconnected"),
                    }
                }
            }
        }
    }
}
