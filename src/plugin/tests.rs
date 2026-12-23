//! Pure protocol/queue tests and real Windows named-pipe integration tests for `src/plugin/`.

use std::cmp::Ordering;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Pipes::PeekNamedPipe;

use super::protocol::{
    build_audio_payload, build_credit, build_error, build_hello, build_ping, build_pong,
    build_state, build_status, compare_semver, compare_spoken_version, decode_frame, decode_header,
    encode_frame, encode_frame_with_protocol, parse_audio, parse_credit, parse_error, parse_hello,
    parse_hello_lenient, parse_nonce, parse_state, parse_status, parse_wire_header, validate_hello,
    Compatibility, EnqueueResult, HelloInfo, OutboundQueue, StatusInfo, AUDIO_PAYLOAD_BYTES,
    AUDIO_SAMPLES, CHANNELS, FRAME_HEADER_BYTES, KIND_AUDIO, KIND_CREDIT, KIND_ERROR, KIND_HELLO,
    KIND_PING, KIND_PONG, KIND_STATE, KIND_STATUS, MAX_PAYLOAD, PACKET_FRAMES, PLUGIN_VERSION,
    PROTOCOL_VERSION, RING_PACKETS, ROLE_APP, ROLE_PLUGIN, ROUTE_CABLE, ROUTE_PLUGIN,
    SAMPLE_FORMAT_F32_INTERLEAVED, SAMPLE_RATE,
};
use super::server::{
    failed_link_handle, spawn_configured, spawn_with_config, spawn_with_pipe, LinkHandle,
    PluginEvent, ServerConfig,
};
use crate::api::{AudioRoute, PluginLinkState, PluginLinkView};

// ---------------------------------------------------------------------------
// Pure protocol tests
// ---------------------------------------------------------------------------

#[test]
fn frame_roundtrip_and_header_layout() {
    let payload = build_state(true, ROUTE_PLUGIN);
    let bytes = encode_frame(KIND_STATE, &payload).unwrap();
    assert_eq!(&bytes[0..4], b"OMMA");
    assert_eq!(&bytes[4..6], &PROTOCOL_VERSION.to_le_bytes());
    assert_eq!(&bytes[6..8], &KIND_STATE.to_le_bytes());
    assert_eq!(&bytes[8..12], &(payload.len() as u32).to_le_bytes());
    assert_eq!(&bytes[12..], &payload[..]);

    let header = decode_header(&bytes).unwrap();
    assert_eq!(header.protocol, PROTOCOL_VERSION);
    assert_eq!(header.kind, KIND_STATE);
    assert_eq!(header.length as usize, payload.len());
    let frame = decode_frame(&bytes).unwrap();
    assert_eq!(frame.kind, KIND_STATE);
    assert_eq!(frame.payload, payload);

    for kind in [
        KIND_HELLO,
        KIND_ERROR,
        KIND_AUDIO,
        KIND_CREDIT,
        KIND_STATE,
        KIND_STATUS,
        KIND_PING,
        KIND_PONG,
    ] {
        let data = vec![0xA5u8; kind as usize];
        let encoded = encode_frame(kind, &data).unwrap();
        let decoded = decode_frame(&encoded).unwrap();
        assert_eq!(decoded.kind, kind);
        assert_eq!(decoded.payload, data);
    }
}

#[test]
fn decode_rejects_bad_frames() {
    assert_eq!(
        decode_frame(b"OMMA"),
        Err(super::protocol::ProtocolError::HeaderTooShort)
    );

    let valid = encode_frame(KIND_PING, &build_ping(7)).unwrap();
    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    assert_eq!(
        decode_frame(&bad_magic),
        Err(super::protocol::ProtocolError::BadMagic)
    );

    let wrong_protocol = encode_frame_with_protocol(2, KIND_HELLO, &[]).unwrap();
    assert_eq!(
        decode_frame(&wrong_protocol),
        Err(super::protocol::ProtocolError::ProtocolMismatch(2))
    );
    assert_eq!(parse_wire_header(&wrong_protocol).unwrap().protocol, 2);

    let mut oversized = valid.clone();
    oversized[8..12].copy_from_slice(&((MAX_PAYLOAD + 1) as u32).to_le_bytes());
    assert!(matches!(
        decode_frame(&oversized),
        Err(super::protocol::ProtocolError::PayloadTooLarge(_))
    ));
    assert!(matches!(
        encode_frame(KIND_PING, &vec![0u8; MAX_PAYLOAD + 1]),
        Err(super::protocol::ProtocolError::PayloadTooLarge(_))
    ));
    assert!(encode_frame(KIND_PING, &vec![0u8; MAX_PAYLOAD]).is_ok());

    let mut truncated = valid.clone();
    truncated.truncate(valid.len() - 1);
    assert_eq!(
        decode_frame(&truncated),
        Err(super::protocol::ProtocolError::Truncated)
    );

    let mut trailing = valid.clone();
    trailing.push(0);
    assert_eq!(
        decode_frame(&trailing),
        Err(super::protocol::ProtocolError::LengthMismatch)
    );
}

#[test]
fn hello_layout_matches_protocol_h() {
    let payload = build_hello(ROLE_APP, "0.1.0", "");
    let mut expected = Vec::new();
    expected.extend_from_slice(&1u16.to_le_bytes()); // protocol
    expected.push(0); // role app
    expected.extend_from_slice(&48_000u32.to_le_bytes()); // sample rate
    expected.push(2); // channels
    expected.push(1); // f32 interleaved
    expected.extend_from_slice(&480u16.to_le_bytes()); // packet frames
    expected.extend_from_slice(&0u16.to_le_bytes()); // reserved
    expected.push(5);
    expected.extend_from_slice(b"0.1.0");
    expected.push(0); // obs_version_len
    assert_eq!(payload, expected);

    let hello = parse_hello(&payload, ROLE_APP).unwrap();
    assert_eq!(hello.protocol, PROTOCOL_VERSION);
    assert_eq!(hello.role, ROLE_APP);
    assert_eq!(hello.sample_rate, SAMPLE_RATE);
    assert_eq!(hello.channels, CHANNELS);
    assert_eq!(hello.sample_format, SAMPLE_FORMAT_F32_INTERLEAVED);
    assert_eq!(hello.packet_frames, PACKET_FRAMES);
    assert_eq!(hello.version, "0.1.0");
    assert_eq!(hello.obs_version, "");

    let plugin = build_hello(ROLE_PLUGIN, "0.2.0", "33.0.3");
    let parsed = parse_hello(&plugin, ROLE_PLUGIN).unwrap();
    assert_eq!(parsed.role, ROLE_PLUGIN);
    assert_eq!(parsed.version, "0.2.0");
    assert_eq!(parsed.obs_version, "33.0.3");
    assert!(parse_hello(&plugin, ROLE_APP).is_err());
    assert!(validate_hello(&parsed, ROLE_PLUGIN).is_ok());
}

#[test]
fn hello_rejects_malformed_wrong_format_protocol_and_trailing() {
    let good = build_hello(ROLE_PLUGIN, "0.1.0", "33.0.3");
    assert!(parse_hello(&good[..good.len() - 1], ROLE_PLUGIN).is_err());
    assert!(parse_hello(&good[..5], ROLE_PLUGIN).is_err());

    let mut trailing = good.clone();
    trailing.push(0);
    assert!(parse_hello(&trailing, ROLE_PLUGIN).is_err());
    assert!(parse_hello_lenient(&trailing).is_err());

    let mut protocol = good.clone();
    protocol[0..2].copy_from_slice(&2u16.to_le_bytes());
    assert_eq!(parse_hello_lenient(&protocol).unwrap().protocol, 2);
    assert!(parse_hello(&protocol, ROLE_PLUGIN).is_err());

    let mut role = good.clone();
    role[2] = ROLE_APP;
    assert!(parse_hello(&role, ROLE_PLUGIN).is_err());

    let mut rate = good.clone();
    rate[3..7].copy_from_slice(&44_100u32.to_le_bytes());
    assert!(parse_hello(&rate, ROLE_PLUGIN).is_err());

    let mut channels = good.clone();
    channels[7] = 1;
    assert!(parse_hello(&channels, ROLE_PLUGIN).is_err());

    let mut format = good.clone();
    format[8] = 2;
    assert!(parse_hello(&format, ROLE_PLUGIN).is_err());

    let mut frames = good.clone();
    frames[9..11].copy_from_slice(&240u16.to_le_bytes());
    assert!(parse_hello(&frames, ROLE_PLUGIN).is_err());

    // Version length claiming more bytes than available.
    let mut bad_version_len = good.clone();
    bad_version_len[13] = 200;
    assert!(parse_hello_lenient(&bad_version_len).is_err());

    let long = build_hello(ROLE_PLUGIN, &"v".repeat(300), &"o".repeat(300));
    let parsed = parse_hello(&long, ROLE_PLUGIN).unwrap();
    assert_eq!(parsed.version.len(), 255);
    assert_eq!(parsed.obs_version.len(), 255);
}

#[test]
fn payload_roundtrips_and_validation() {
    // AUDIO layout + roundtrip.
    let mut samples = [0.0f32; AUDIO_SAMPLES];
    samples[0] = 1.0;
    samples[1] = -0.5;
    samples[AUDIO_SAMPLES - 1] = 0.25;
    let audio = build_audio_payload(0x0102_0304_0506_0708, 0x1122_3344_5566_7788, &samples);
    // 20-byte header (seq 8 + sample_pos 8 + frames 2 + flags 2) + 960 f32 samples = 3860
    // bytes; this matches AUDIO_PAYLOAD_BYTES / build_audio_payload in plugin/src/protocol.h.
    assert_eq!(audio.len(), AUDIO_PAYLOAD_BYTES);
    assert_eq!(audio.len(), 3860);
    assert_eq!(&audio[0..8], &0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(&audio[8..16], &0x1122_3344_5566_7788u64.to_le_bytes());
    assert_eq!(&audio[16..18], &480u16.to_le_bytes());
    assert_eq!(&audio[18..20], &0u16.to_le_bytes());
    assert_eq!(&audio[20..24], &1.0f32.to_le_bytes());
    let parsed = parse_audio(&audio).unwrap();
    assert_eq!(parsed.seq, 0x0102_0304_0506_0708);
    assert_eq!(parsed.sample_pos, 0x1122_3344_5566_7788);
    assert_eq!(parsed.frames, 480);
    assert_eq!(parsed.flags, 0);
    assert_eq!(parsed.samples.len(), AUDIO_SAMPLES);
    assert_eq!(parsed.samples, samples);

    // Non-finite samples are sanitised on parse.
    let mut nonfinite = audio.clone();
    nonfinite[20..24].copy_from_slice(&f32::NAN.to_le_bytes());
    nonfinite[24..28].copy_from_slice(&f32::INFINITY.to_le_bytes());
    let parsed = parse_audio(&nonfinite).unwrap();
    assert_eq!(parsed.samples[0], 0.0);
    assert_eq!(parsed.samples[1], 0.0);

    assert!(parse_audio(&audio[..audio.len() - 4]).is_err());
    let mut wrong_frames = audio.clone();
    wrong_frames[16..18].copy_from_slice(&240u16.to_le_bytes());
    assert!(parse_audio(&wrong_frames).is_err());
    let mut extra = audio;
    extra.push(0);
    assert!(parse_audio(&extra).is_err());

    // CREDIT.
    let credit = build_credit(RING_PACKETS);
    assert_eq!(credit, vec![8, 0]);
    assert_eq!(parse_credit(&credit).unwrap(), 8);
    assert!(parse_credit(&[8]).is_err());
    assert!(parse_credit(&[8, 0, 0]).is_err());

    // STATE.
    let state = build_state(true, ROUTE_PLUGIN);
    assert_eq!(state, vec![1, 1, 0, 0]);
    let parsed = parse_state(&state).unwrap();
    assert!(parsed.streaming);
    assert_eq!(parsed.route, ROUTE_PLUGIN);
    let parsed = parse_state(&build_state(true, ROUTE_CABLE)).unwrap();
    assert!(!parsed.streaming);
    assert_eq!(parsed.route, ROUTE_CABLE);
    let parsed = parse_state(&build_state(false, ROUTE_PLUGIN)).unwrap();
    assert!(!parsed.streaming);
    assert!(parse_state(&[0, 0, 0]).is_err());

    // STATUS.
    let status = StatusInfo {
        buffered: 3,
        capacity: 8,
        underruns: 11,
        overflows: 2,
        plugin_flags: 0xDEAD_BEEF,
    };
    let bytes = build_status(&status);
    assert_eq!(bytes.len(), 16);
    assert_eq!(parse_status(&bytes).unwrap(), status);
    assert!(parse_status(&bytes[..15]).is_err());
    assert!(parse_status(&[0u8; 17]).is_err());

    // PING / PONG.
    assert_eq!(build_ping(9), 9u64.to_le_bytes().to_vec());
    assert_eq!(build_pong(9), build_ping(9));
    assert_eq!(
        parse_nonce(&build_pong(0x0102_0304_0506_0708)).unwrap(),
        0x0102_0304_0506_0708
    );
    assert!(parse_nonce(&[0u8; 7]).is_err());
    assert!(parse_nonce(&[0u8; 9]).is_err());

    // ERROR.
    let error = build_error("protocol 2; expected 1");
    assert_eq!(parse_error(&error), "protocol 2; expected 1");
    let huge = build_error(&"x".repeat(MAX_PAYLOAD + 10));
    assert_eq!(huge.len(), MAX_PAYLOAD);
}

#[test]
fn version_policy_table() {
    for version in ["0.1.0", "0.1.0+build.7", "0.1", "0.1.0", "0.1.00"] {
        let compat = compare_spoken_version(1, version);
        assert_eq!(compat, Compatibility::Current, "{version}");
        assert!(compat.audio_allowed());
    }
    for version in [
        "0.0.9",
        "0.0.0",
        "0.0.9+build",
        "0.1.0-alpha",
        "0.1.0-rc.1",
        "0.0.99",
    ] {
        let compat = compare_spoken_version(1, version);
        assert_eq!(compat, Compatibility::Outdated, "{version}");
        assert!(!compat.audio_allowed());
    }
    for version in ["0.1.1", "0.2.0", "1.0.0", "0.1.1-alpha", "1.0.0-beta"] {
        let compat = compare_spoken_version(1, version);
        assert_eq!(compat, Compatibility::NewerCompatible, "{version}");
        assert!(compat.audio_allowed());
    }
    for (protocol, version) in [
        (2u16, "0.1.0"),
        (0, "0.1.0"),
        (2, "9.9.9"),
        (1, "banana"),
        (1, ""),
        (1, "0.1.0.1"),
        (1, "0.1.x"),
    ] {
        let compat = compare_spoken_version(protocol, version);
        assert!(
            matches!(compat, Compatibility::Incompatible(ref reason) if !reason.is_empty()),
            "protocol {protocol} version {version:?} -> {compat:?}"
        );
        assert!(!compat.audio_allowed());
    }
    match compare_spoken_version(2, "0.1.0") {
        Compatibility::Incompatible(reason) => assert!(reason.contains("protocol 2")),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn semver_ordering_prerelease_and_build() {
    let ordered = [
        ("0.1.0-alpha", "0.1.0-alpha.1"),
        ("0.1.0-alpha.1", "0.1.0-alpha.beta"),
        ("0.1.0-alpha.beta", "0.1.0-beta"),
        ("0.1.0-beta", "0.1.0-beta.2"),
        ("0.1.0-beta.2", "0.1.0-beta.11"),
        ("0.1.0-beta.11", "0.1.0-rc.1"),
        ("0.1.0-rc.1", "0.1.0"),
        ("0.1.0", "0.2.0"),
        ("0.1.9", "0.2.0"),
        ("1.0.0", "1.0.1"),
        ("0.1.0", "1.0.0"),
    ];
    for (lower, higher) in ordered {
        assert_eq!(compare_semver(lower, higher), Ok(Ordering::Less), "{lower}");
        assert_eq!(
            compare_semver(higher, lower),
            Ok(Ordering::Greater),
            "{higher}"
        );
    }
    let equal = [
        ("0.1.0", "0.1.0+build.5"),
        ("0.1", "0.1.0"),
        ("0.1.0", "0.1.0"),
        ("1", "1.0.0"),
        ("0.1.0+a", "0.1.0+b"),
    ];
    for (left, right) in equal {
        assert_eq!(
            compare_semver(left, right),
            Ok(Ordering::Equal),
            "{left} vs {right}"
        );
    }
    for bad in [
        "", "banana", "0.1.x", "0.1.0.1", "1.2.3-", "1.2.3+", "v1.2.3", "1..2",
    ] {
        assert!(compare_semver(bad, "0.1.0").is_err(), "{bad:?}");
    }
}

#[test]
fn queue_credit_accounting() {
    let mut queue = OutboundQueue::new();
    let packet = [0.25f32; AUDIO_SAMPLES];
    assert_eq!(queue.credits(), 0);
    assert_eq!(queue.enqueue(&packet, 0), EnqueueResult::DroppedNoCredit);
    assert_eq!(queue.packets_dropped(), 1);
    assert_eq!(queue.packets_sent(), 0);
    assert!(queue.is_empty());

    queue.apply_credit(8);
    assert_eq!(queue.credits(), 8);
    queue.apply_credit(5);
    assert_eq!(queue.credits(), 8, "credits are capped at RING_PACKETS");
    queue.apply_credit(0);
    assert_eq!(queue.credits(), 8);

    assert_eq!(queue.enqueue(&packet, 0), EnqueueResult::Queued);
    assert_eq!(queue.credits(), 7);
    assert_eq!(queue.queued_len(), 1);
    let queued = queue.dequeue().unwrap();
    assert_eq!(queued.seq, 0);
    assert_eq!(queued.sample_pos, 0);
    assert_eq!(queued.frames, PACKET_FRAMES);
    assert_eq!(queued.flags, 0);
    assert_eq!(queued.samples.len(), AUDIO_SAMPLES);
    assert_eq!(queued.samples[0], 0.25);
    assert_eq!(
        queue.packets_sent(),
        0,
        "dequeue alone does not count as sent"
    );
    queue.mark_sent();
    assert_eq!(queue.packets_sent(), 1);
    assert!(queue.dequeue().is_none());

    queue.note_dropped();
    assert_eq!(queue.packets_dropped(), 2);

    queue.apply_credit(100);
    assert_eq!(queue.credits(), 8);
}

#[test]
fn queue_drop_oldest_and_reset() {
    let mut queue = OutboundQueue::new();
    queue.apply_credit(8);
    let mut packet = [0.0f32; AUDIO_SAMPLES];
    for i in 0..3 {
        packet[0] = i as f32;
        assert_eq!(
            queue.enqueue(&packet, i as u64 * 480),
            EnqueueResult::Queued
        );
    }
    assert_eq!(queue.credits(), 5);
    assert_eq!(queue.queued_len(), 3);

    packet[0] = 3.0;
    assert_eq!(
        queue.enqueue(&packet, 3 * 480),
        EnqueueResult::QueuedAfterDrop
    );
    assert_eq!(queue.credits(), 5, "drop-oldest returns its credit locally");
    assert_eq!(queue.queued_len(), 3);
    assert_eq!(queue.packets_dropped(), 1);

    for expected in 1..=3 {
        let pkt = queue.dequeue().unwrap();
        assert_eq!(pkt.seq, expected - 1);
        assert_eq!(pkt.sample_pos, expected * 480);
        assert_eq!(pkt.samples[0], expected as f32);
        queue.mark_sent();
    }
    assert!(queue.dequeue().is_none());
    assert_eq!(queue.packets_sent(), 3);

    // Reset clears credits + queue, counts queued packets as dropped, restarts seq.
    let mut queue = OutboundQueue::new();
    queue.apply_credit(8);
    packet[0] = 1.0;
    assert_eq!(queue.enqueue(&packet, 0), EnqueueResult::Queued);
    packet[0] = 2.0;
    assert_eq!(queue.enqueue(&packet, 480), EnqueueResult::Queued);
    let first = queue.dequeue().unwrap();
    assert_eq!(first.seq, 0);
    queue.mark_sent();
    assert_eq!(queue.queued_len(), 1);

    queue.reset_connection();
    assert_eq!(queue.credits(), 0);
    assert!(queue.is_empty());
    assert_eq!(queue.packets_sent(), 1);
    assert_eq!(
        queue.packets_dropped(),
        1,
        "queued packet counted as dropped"
    );
    assert_eq!(queue.enqueue(&packet, 0), EnqueueResult::DroppedNoCredit);

    queue.apply_credit(1);
    assert_eq!(queue.enqueue(&packet, 0), EnqueueResult::Queued);
    let pkt = queue.dequeue().unwrap();
    assert_eq!(pkt.seq, 0, "seq restarts on a new connection");
    assert_eq!(pkt.sample_pos, 0);
}

// ---------------------------------------------------------------------------
// Named-pipe integration harness
// ---------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_pipe(tag: &str) -> String {
    format!(
        r"\\.\pipe\omm-test-{}-{}-{tag}",
        std::process::id(),
        COUNTER.fetch_add(1, AtomicOrdering::Relaxed)
    )
}

fn test_config(tag: &str) -> ServerConfig {
    ServerConfig {
        pipe_name: unique_pipe(tag),
        require_obs_client: false,
        liveness_timeout: Duration::from_secs(5),
        ping_interval: Duration::from_secs(5),
        write_timeout: Duration::from_millis(250),
        reject_quiet_period: Duration::from_millis(150),
    }
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("condition not met within {timeout:?}");
        }
        thread::sleep(Duration::from_millis(3));
    }
}

fn wait_for_link_event(
    events: &Receiver<PluginEvent>,
    predicate: impl Fn(&PluginLinkView) -> bool,
    timeout: Duration,
) -> PluginLinkView {
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            panic!("timed out waiting for matching Link event");
        }
        if let Ok(PluginEvent::Link(view)) = events.recv_timeout(deadline - now) {
            if predicate(&view) {
                return view;
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ClientFrame {
    protocol: u16,
    kind: u16,
    payload: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
enum ClientReadError {
    Timeout,
    Closed,
}

struct MockClient {
    file: File,
    pending: Vec<u8>,
}

impl MockClient {
    fn try_connect(pipe_name: &str) -> std::io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(pipe_name)?;
        Ok(Self {
            file,
            pending: Vec::new(),
        })
    }

    fn connect(pipe_name: &str) -> Self {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            match Self::try_connect(pipe_name) {
                Ok(client) => return client,
                Err(error) => {
                    if Instant::now() >= deadline {
                        panic!("could not connect to {pipe_name}: {error}");
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        self.file.write_all(bytes).expect("write to pipe");
        let _ = self.file.flush();
    }

    fn send_frame(&mut self, kind: u16, payload: &[u8]) {
        let bytes = encode_frame(kind, payload).unwrap();
        self.send_raw(&bytes);
    }

    fn send_hello(&mut self, role: u8, version: &str, obs_version: &str) {
        let payload = build_hello(role, version, obs_version);
        self.send_frame(KIND_HELLO, &payload);
    }

    fn try_take_frame(&mut self) -> Option<ClientFrame> {
        if self.pending.len() < FRAME_HEADER_BYTES {
            return None;
        }
        let header = parse_wire_header(&self.pending[..FRAME_HEADER_BYTES]).ok()?;
        let total = FRAME_HEADER_BYTES + header.length as usize;
        if self.pending.len() < total {
            return None;
        }
        let payload = self.pending[FRAME_HEADER_BYTES..total].to_vec();
        self.pending.drain(..total);
        Some(ClientFrame {
            protocol: header.protocol,
            kind: header.kind,
            payload,
        })
    }

    fn read_frame_timeout(&mut self, timeout: Duration) -> Result<ClientFrame, ClientReadError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(frame) = self.try_take_frame() {
                return Ok(frame);
            }
            if Instant::now() >= deadline {
                return Err(ClientReadError::Timeout);
            }
            let handle = HANDLE(self.file.as_raw_handle());
            let mut available = 0u32;
            let result =
                unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) };
            if result.is_err() {
                return Err(ClientReadError::Closed);
            }
            if available > 0 {
                let mut buffer = vec![0u8; available as usize];
                match self.file.read(&mut buffer) {
                    Ok(0) => return Err(ClientReadError::Closed),
                    Ok(n) => self.pending.extend_from_slice(&buffer[..n]),
                    Err(_) => return Err(ClientReadError::Closed),
                }
                continue;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn expect_kind(&mut self, kind: u16, timeout: Duration) -> ClientFrame {
        let frame = self
            .read_frame_timeout(timeout)
            .unwrap_or_else(|error| panic!("waiting for kind {kind} failed: {error:?}"));
        assert_eq!(
            frame.kind,
            kind,
            "expected kind {kind}, got {} ({:?})",
            frame.kind,
            parse_error(&frame.payload)
        );
        assert_eq!(frame.protocol, PROTOCOL_VERSION);
        frame
    }

    fn expect_app_hello(&mut self) -> HelloInfo {
        let frame = self.expect_kind(KIND_HELLO, Duration::from_secs(2));
        let hello = parse_hello(&frame.payload, ROLE_APP).expect("valid app HELLO");
        assert_eq!(hello.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(hello.obs_version, "");
        hello
    }
}

fn connect_and_handshake(
    pipe_name: &str,
    plugin_version: &str,
    grant_credit: bool,
) -> (MockClient, HelloInfo) {
    let mut client = MockClient::connect(pipe_name);
    let app = client.expect_app_hello();
    client.send_hello(ROLE_PLUGIN, plugin_version, "33.0.3");
    if grant_credit {
        client.send_frame(KIND_CREDIT, &build_credit(RING_PACKETS));
    }
    (client, app)
}

fn wait_for_listening(link: &LinkHandle, timeout: Duration) {
    wait_until(timeout, || link.view().state == PluginLinkState::Listening);
}

// ---------------------------------------------------------------------------
// Integration tests
// ---------------------------------------------------------------------------

#[test]
fn handshake_equal_audio_credit_flow_and_stats() {
    let config = test_config("equal");
    let pipe = config.pipe_name.clone();
    let (link, events) = spawn_configured(config);

    assert_eq!(link.view(), PluginLinkView::default());
    assert!(!link.audio_allowed());

    let (mut client, hello) = connect_and_handshake(&pipe, PLUGIN_VERSION, false);
    assert_eq!(hello.protocol, PROTOCOL_VERSION);

    let connected = wait_for_link_event(
        &events,
        |view| view.state == PluginLinkState::Connected,
        Duration::from_secs(2),
    );
    assert_eq!(connected.plugin_version.as_deref(), Some(PLUGIN_VERSION));
    assert_eq!(connected.protocol, Some(PROTOCOL_VERSION));
    assert_eq!(connected.obs_version.as_deref(), Some("33.0.3"));
    assert!(connected.detail.is_none());
    assert!(connected.stats.is_some());

    let state_frame = client.expect_kind(KIND_STATE, Duration::from_secs(2));
    let state = parse_state(&state_frame.payload).unwrap();
    assert!(!state.streaming);
    assert_eq!(state.route, ROUTE_CABLE);

    wait_until(Duration::from_secs(2), || link.audio_allowed());

    // Audio is allowed, but without CREDIT audio must be dropped and counted.
    let mut packet = [0.0f32; AUDIO_SAMPLES];
    packet[0] = 0.75;
    assert!(!link.offer_audio(&packet));
    assert_eq!(link.view().stats.as_ref().unwrap().packets_dropped, 1);

    link.set_state(true, AudioRoute::ObsPlugin);
    let state_frame = client.expect_kind(KIND_STATE, Duration::from_secs(2));
    let state = parse_state(&state_frame.payload).unwrap();
    assert!(state.streaming);
    assert_eq!(state.route, ROUTE_PLUGIN);

    client.send_frame(KIND_CREDIT, &build_credit(RING_PACKETS));
    let mut sent = false;
    wait_until(Duration::from_secs(2), || {
        if sent {
            return true;
        }
        if link.offer_audio(&packet) {
            sent = true;
        }
        sent
    });

    // The packet accepted once credits arrived is the first AUDIO frame (seq 0).
    let first_audio = client.expect_kind(KIND_AUDIO, Duration::from_secs(2));
    let first = parse_audio(&first_audio.payload).unwrap();
    assert_eq!(first.seq, 0);
    assert_eq!(first.sample_pos, 0);
    assert_eq!(first.samples[0], 0.75);

    for i in 0..3 {
        let mut pkt = [0.0f32; AUDIO_SAMPLES];
        pkt[i] = (i + 1) as f32;
        assert!(link.offer_audio(&pkt), "packet {i} queued");
    }
    for i in 0..3 {
        let frame = client.expect_kind(KIND_AUDIO, Duration::from_secs(2));
        let audio = parse_audio(&frame.payload).unwrap();
        assert_eq!(audio.seq, (i + 1) as u64);
        assert_eq!(audio.sample_pos, (i + 1) as u64 * PACKET_FRAMES as u64);
        assert_eq!(audio.frames, PACKET_FRAMES);
        assert_eq!(audio.flags, 0);
        assert_eq!(audio.samples[i], (i + 1) as f32);
    }
    wait_until(Duration::from_secs(2), || {
        link.view()
            .stats
            .as_ref()
            .is_some_and(|stats| stats.packets_sent == 4)
    });

    let status = StatusInfo {
        buffered: 2,
        capacity: RING_PACKETS,
        underruns: 3,
        overflows: 4,
        plugin_flags: 0xAB,
    };
    client.send_frame(KIND_STATUS, &build_status(&status));
    wait_until(Duration::from_secs(2), || {
        link.view().stats.as_ref().is_some_and(|stats| {
            stats.buffered_packets == 2
                && stats.capacity == RING_PACKETS
                && stats.underruns == 3
                && stats.overflows == 4
                && stats.plugin_flags == 0xAB
                && stats.packets_sent == 4
                && stats.streaming
                && stats.route == AudioRoute::ObsPlugin
        })
    });

    let stats_event = wait_for_link_event(
        &events,
        |view| {
            view.stats
                .as_ref()
                .is_some_and(|stats| stats.buffered_packets == 2 && stats.packets_sent == 4)
        },
        Duration::from_secs(2),
    );
    let stats = stats_event.stats.unwrap();
    assert!(stats.streaming);
    assert_eq!(stats.route, AudioRoute::ObsPlugin);

    drop(client);
}

#[test]
fn handshake_outdated_keeps_link_but_disallows_audio() {
    let config = test_config("outdated");
    let pipe = config.pipe_name.clone();
    let (link, events) = spawn_configured(config);

    let (mut client, _) = connect_and_handshake(&pipe, "0.0.9", true);
    let state_frame = client.expect_kind(KIND_STATE, Duration::from_secs(2));
    assert!(!parse_state(&state_frame.payload).unwrap().streaming);

    let mut saw_warn = false;
    let mut connected = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(PluginEvent::Link(view)) if view.state == PluginLinkState::Connected => {
                connected = Some(view);
                break;
            }
            Ok(PluginEvent::Log { level, text }) if level == "warn" && text.contains("older") => {
                saw_warn = true;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    let connected = connected.expect("Connected event");
    assert_eq!(connected.plugin_version.as_deref(), Some("0.0.9"));
    assert_eq!(connected.protocol, Some(PROTOCOL_VERSION));
    assert_eq!(connected.obs_version.as_deref(), Some("33.0.3"));
    assert!(connected
        .detail
        .as_deref()
        .is_some_and(|detail| detail.contains("older")));
    assert!(connected.stats.is_some());

    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Connected
    });
    assert!(!link.audio_allowed());
    assert!(link.view().detail.as_deref().unwrap().contains("older"));
    assert!(!link.offer_audio(&[0.0f32; AUDIO_SAMPLES]));

    // No AUDIO frame may arrive while the plugin is outdated.
    assert_eq!(
        client.read_frame_timeout(Duration::from_millis(200)),
        Err(ClientReadError::Timeout)
    );
    assert_eq!(link.view().state, PluginLinkState::Connected);

    // The warning is logged once even if the same link stays connected.
    assert!(saw_warn, "expected version mismatch warn log");
    drop(client);
}

#[test]
fn handshake_newer_compatible_allows_audio() {
    let config = test_config("newer");
    let pipe = config.pipe_name.clone();
    let (link, events) = spawn_configured(config);

    let (mut client, _) = connect_and_handshake(&pipe, "0.2.0", true);
    client.expect_kind(KIND_STATE, Duration::from_secs(2));
    let connected = wait_for_link_event(
        &events,
        |view| view.state == PluginLinkState::Connected,
        Duration::from_secs(2),
    );
    assert_eq!(connected.plugin_version.as_deref(), Some("0.2.0"));
    assert!(connected.detail.is_none());
    wait_until(Duration::from_secs(2), || link.audio_allowed());

    let mut packet = [0.0f32; AUDIO_SAMPLES];
    packet[0] = 0.5;
    let mut sent = false;
    wait_until(Duration::from_secs(2), || {
        if sent {
            return true;
        }
        if link.offer_audio(&packet) {
            sent = true;
        }
        sent
    });
    let frame = client.expect_kind(KIND_AUDIO, Duration::from_secs(2));
    let audio = parse_audio(&frame.payload).unwrap();
    assert_eq!(audio.seq, 0);
    assert_eq!(audio.samples[0], 0.5);
    assert_eq!(link.view().state, PluginLinkState::Connected);
    drop(client);
}

#[test]
fn handshake_protocol_2_is_incompatible_error_close() {
    let config = test_config("proto2");
    let pipe = config.pipe_name.clone();
    let (link, events) = spawn_configured(config);

    let mut client = MockClient::connect(&pipe);
    client.expect_app_hello();

    let mut hello_payload = build_hello(ROLE_PLUGIN, "0.1.0", "33.0.3");
    hello_payload[0..2].copy_from_slice(&2u16.to_le_bytes());
    let raw = encode_frame_with_protocol(2, KIND_HELLO, &hello_payload).unwrap();
    client.send_raw(&raw);

    let error_frame = client.expect_kind(KIND_ERROR, Duration::from_secs(2));
    let text = parse_error(&error_frame.payload);
    assert!(text.contains("protocol 2"), "text was {text:?}");
    assert!(text.contains("expected 1"), "text was {text:?}");

    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Incompatible
    });
    let view = link.view();
    assert_eq!(view.protocol, Some(2));
    assert_eq!(view.plugin_version.as_deref(), Some("0.1.0"));
    assert_eq!(view.obs_version.as_deref(), Some("33.0.3"));
    assert!(view.detail.as_deref().unwrap_or("").contains("protocol 2"));
    assert!(view.stats.is_none());
    assert!(!link.audio_allowed());
    assert!(!link.offer_audio(&[0.0f32; AUDIO_SAMPLES]));

    let link_event = wait_for_link_event(
        &events,
        |view| view.state == PluginLinkState::Incompatible,
        Duration::from_secs(2),
    );
    assert_eq!(link_event.protocol, Some(2));

    assert_eq!(
        client.read_frame_timeout(Duration::from_secs(1)),
        Err(ClientReadError::Closed)
    );

    // Protocol mismatch in the HELLO payload (header protocol 1) is also Incompatible.
    let mut client2 = MockClient::connect(&pipe);
    client2.expect_app_hello();
    let mut payload2 = build_hello(ROLE_PLUGIN, "0.1.0", "33.0.3");
    payload2[0..2].copy_from_slice(&3u16.to_le_bytes());
    client2.send_frame(KIND_HELLO, &payload2);
    let error_frame = client2.expect_kind(KIND_ERROR, Duration::from_secs(2));
    let text = parse_error(&error_frame.payload);
    assert!(text.contains("protocol 3"), "text was {text:?}");
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Incompatible && link.view().protocol == Some(3)
    });
    assert_eq!(
        client2.read_frame_timeout(Duration::from_secs(1)),
        Err(ClientReadError::Closed)
    );
}

#[test]
fn rejected_handshake_returns_to_listening_and_allows_valid_reconnect() {
    let config = test_config("rejected-reset");
    let pipe = config.pipe_name.clone();
    let (link, _events) = spawn_configured(config);

    let mut bad = MockClient::connect(&pipe);
    bad.expect_app_hello();
    let mut payload = build_hello(ROLE_PLUGIN, "0.1.0", "33.0.3");
    payload[0..2].copy_from_slice(&2u16.to_le_bytes());
    bad.send_frame(KIND_HELLO, &payload);
    let error_frame = bad.expect_kind(KIND_ERROR, Duration::from_secs(2));
    let text = parse_error(&error_frame.payload);
    assert!(text.contains("protocol 2"), "text was {text:?}");

    wait_until(Duration::from_secs(2), || {
        let view = link.view();
        view.state == PluginLinkState::Incompatible && view.detail.is_some()
    });
    assert_eq!(link.view().protocol, Some(2));
    assert!(link
        .view()
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("protocol 2"));

    drop(bad);
    wait_for_listening(&link, Duration::from_secs(2));
    let cleared = link.view();
    assert_eq!(cleared.state, PluginLinkState::Listening);
    assert_eq!(cleared.detail, None);
    assert_eq!(cleared.plugin_version, None);
    assert_eq!(cleared.protocol, None);
    assert_eq!(cleared.obs_version, None);
    assert_eq!(cleared.stats, None);

    let (mut good, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    good.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Connected && link.audio_allowed()
    });
    let mut packet = [0.0f32; AUDIO_SAMPLES];
    packet[0] = 0.5;
    let mut sent = false;
    wait_until(Duration::from_secs(2), || {
        if sent {
            return true;
        }
        if link.offer_audio(&packet) {
            sent = true;
        }
        sent
    });
    let frame = good.expect_kind(KIND_AUDIO, Duration::from_secs(2));
    assert_eq!(parse_audio(&frame.payload).unwrap().seq, 0);
    drop(good);
}

#[test]
fn repeated_rejections_stay_sticky_until_quiet_period() {
    let mut config = test_config("sticky-reject");
    config.reject_quiet_period = Duration::from_millis(600);
    let pipe = config.pipe_name.clone();
    let (link, events) = spawn_configured(config);

    let mut saw_listening_link = false;
    for attempt in 0..4 {
        let mut bad = MockClient::connect(&pipe);
        bad.expect_app_hello();
        let mut payload = build_hello(ROLE_PLUGIN, "0.1.0", "");
        payload[0..2].copy_from_slice(&2u16.to_le_bytes());
        bad.send_frame(KIND_HELLO, &payload);
        let _error = bad.expect_kind(KIND_ERROR, Duration::from_secs(2));
        wait_until(Duration::from_secs(2), || {
            let view = link.view();
            view.state == PluginLinkState::Incompatible && view.protocol == Some(2)
        });
        drop(bad);
        while let Ok(event) = events.try_recv() {
            if let PluginEvent::Link(view) = event {
                if view.state == PluginLinkState::Listening {
                    saw_listening_link = true;
                }
            }
        }
        assert!(
            !saw_listening_link,
            "sticky incompatible view must not flicker to Listening between retries"
        );
        assert_eq!(link.view().state, PluginLinkState::Incompatible);
        if attempt < 3 {
            thread::sleep(Duration::from_millis(70));
        }
    }

    // Still inside the quiet period: no reset yet.
    thread::sleep(Duration::from_millis(200));
    assert_eq!(link.view().state, PluginLinkState::Incompatible);
    while let Ok(event) = events.try_recv() {
        if let PluginEvent::Link(view) = event {
            if view.state == PluginLinkState::Listening {
                saw_listening_link = true;
            }
        }
    }
    assert!(!saw_listening_link);

    // After no further rejection for the quiet period, the link returns to Listening once.
    let listening = wait_for_link_event(
        &events,
        |view| view.state == PluginLinkState::Listening,
        Duration::from_secs(2),
    );
    assert_eq!(listening.detail, None);
    assert_eq!(listening.protocol, None);
    assert_eq!(listening.plugin_version, None);
    assert_eq!(link.view().state, PluginLinkState::Listening);
}

#[test]
fn valid_client_handshake_overrides_sticky_incompatible_view() {
    let mut config = test_config("sticky-valid");
    config.reject_quiet_period = Duration::from_millis(800);
    let pipe = config.pipe_name.clone();
    let (link, _events) = spawn_configured(config);

    let mut bad = MockClient::connect(&pipe);
    bad.expect_app_hello();
    let mut payload = build_hello(ROLE_PLUGIN, "0.1.0", "");
    payload[0..2].copy_from_slice(&2u16.to_le_bytes());
    bad.send_frame(KIND_HELLO, &payload);
    let _error = bad.expect_kind(KIND_ERROR, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Incompatible
    });
    drop(bad);

    // A valid plugin connects during the quiet window: its handshake wins immediately.
    let (mut good, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    good.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || {
        let view = link.view();
        view.state == PluginLinkState::Connected
            && view.plugin_version.as_deref() == Some(PLUGIN_VERSION)
            && view.detail.is_none()
    });
    assert!(link.audio_allowed());

    // The old rejected-view timer must not clear the live connection.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(link.view().state, PluginLinkState::Connected);
    assert!(link.audio_allowed());

    drop(good);
    wait_for_listening(&link, Duration::from_secs(2));
}

#[test]
fn handshake_bad_first_frame_gets_error() {
    let pipe = unique_pipe("bad-first");
    let (link, _events) = spawn_with_config(&pipe, false);

    let mut client = MockClient::connect(&pipe);
    client.expect_app_hello();
    client.send_frame(KIND_STATE, &build_state(true, ROUTE_PLUGIN));
    let error_frame = client.expect_kind(KIND_ERROR, Duration::from_secs(2));
    let text = parse_error(&error_frame.payload);
    assert!(text.contains("expected HELLO"), "text was {text:?}");
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Error
    });
    let view = link.view();
    assert!(view
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("expected HELLO"));
    assert!(view.stats.is_none());
    assert_eq!(
        client.read_frame_timeout(Duration::from_secs(1)),
        Err(ClientReadError::Closed)
    );
    drop(client);
    wait_for_listening(&link, Duration::from_secs(2));
    let cleared = link.view();
    assert_eq!(cleared.state, PluginLinkState::Listening);
    assert_eq!(cleared.detail, None);
    assert_eq!(cleared.stats, None);
}

#[test]
fn split_frame_writes_are_reassembled() {
    let config = test_config("split");
    let pipe = config.pipe_name.clone();
    let (link, _events) = spawn_configured(config);

    let mut client = MockClient::connect(&pipe);
    client.expect_app_hello();

    let hello_frame = encode_frame(
        KIND_HELLO,
        &build_hello(ROLE_PLUGIN, PLUGIN_VERSION, "33.0.3"),
    )
    .unwrap();
    for chunk in hello_frame.chunks(5) {
        client.send_raw(chunk);
        thread::sleep(Duration::from_millis(4));
    }
    let credit_frame = encode_frame(KIND_CREDIT, &build_credit(RING_PACKETS)).unwrap();
    for chunk in credit_frame.chunks(1) {
        client.send_raw(chunk);
        thread::sleep(Duration::from_millis(2));
    }

    client.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Connected && link.audio_allowed()
    });
    drop(client);
}

#[test]
fn reconnect_and_second_client_rejected_while_active() {
    let config = test_config("reconnect");
    let pipe = config.pipe_name.clone();
    let (link, _events) = spawn_configured(config);

    let (mut client1, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    client1.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || link.audio_allowed());

    // A second client cannot connect while the first connection is active.
    assert!(
        MockClient::try_connect(&pipe).is_err(),
        "second client should be rejected while one is active"
    );

    drop(client1);
    wait_for_listening(&link, Duration::from_secs(3));
    assert!(!link.audio_allowed());

    // The server re-posted its listening pipe: a new client can handshake again.
    let (mut client2, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    client2.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Connected && link.audio_allowed()
    });

    let mut packet = [0.0f32; AUDIO_SAMPLES];
    packet[0] = 0.125;
    let mut sent = false;
    wait_until(Duration::from_secs(2), || {
        if sent {
            return true;
        }
        if link.offer_audio(&packet) {
            sent = true;
        }
        sent
    });
    let frame = client2.expect_kind(KIND_AUDIO, Duration::from_secs(2));
    let audio = parse_audio(&frame.payload).unwrap();
    assert_eq!(audio.seq, 0, "seq restarts for the new connection");
    assert_eq!(audio.samples[0], 0.125);
    drop(client2);
}

#[test]
fn liveness_timeout_closes_connection_and_relistens() {
    let mut config = test_config("liveness");
    config.liveness_timeout = Duration::from_millis(250);
    config.ping_interval = Duration::from_secs(5);
    let pipe = config.pipe_name.clone();
    let (link, _events) = spawn_configured(config);

    let (mut client, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    client.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || link.audio_allowed());

    // The mock plugin stays silent: the server must drop the link after ~250 ms.
    wait_for_listening(&link, Duration::from_secs(2));
    assert!(!link.audio_allowed());
    assert_eq!(
        client.read_frame_timeout(Duration::from_secs(1)),
        Err(ClientReadError::Closed)
    );

    // The listening pipe is re-posted immediately after the timeout.
    let (mut client2, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    client2.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || link.audio_allowed());
    drop(client2);
}

#[test]
fn ping_pong_keeps_link_alive_until_timeout() {
    let mut config = test_config("ping");
    config.liveness_timeout = Duration::from_millis(400);
    config.ping_interval = Duration::from_millis(40);
    let pipe = config.pipe_name.clone();
    let (link, _events) = spawn_configured(config);

    let (mut client, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    client.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || link.audio_allowed());

    let start = Instant::now();
    let mut last_nonce = 0u64;
    let mut pongs = 0usize;
    while pongs < 13 && start.elapsed() < Duration::from_secs(3) {
        let frame = client
            .read_frame_timeout(Duration::from_secs(1))
            .expect("PING frame");
        match frame.kind {
            KIND_PING => {
                let nonce = parse_nonce(&frame.payload).unwrap();
                assert!(nonce > last_nonce, "nonce must increase");
                last_nonce = nonce;
                client.send_frame(KIND_PONG, &build_pong(nonce));
                pongs += 1;
            }
            KIND_STATE => {}
            other => panic!("unexpected frame kind {other}"),
        }
    }
    assert!(pongs >= 13, "expected periodic PINGs, got {pongs}");
    assert!(
        start.elapsed() >= Duration::from_millis(400),
        "pongs must have kept the link alive longer than the liveness timeout"
    );
    assert_eq!(link.view().state, PluginLinkState::Connected);
    assert!(link.audio_allowed());

    // Stop answering: the link must time out.
    wait_for_listening(&link, Duration::from_secs(2));
    assert!(!link.audio_allowed());
    drop(client);
}

#[test]
fn require_obs_client_rejects_non_obs_client_and_logs_once() {
    let mut config = test_config("identity");
    config.require_obs_client = true;
    let pipe = config.pipe_name.clone();
    let (link, events) = spawn_configured(config);

    let mut client1 = MockClient::connect(&pipe);
    assert_eq!(
        client1.read_frame_timeout(Duration::from_secs(2)),
        Err(ClientReadError::Closed)
    );
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Error
    });
    let view = link.view();
    assert!(view.detail.as_deref().unwrap_or("").contains("obs64.exe"));
    assert!(!link.audio_allowed());

    let mut client2 = MockClient::connect(&pipe);
    assert_eq!(
        client2.read_frame_timeout(Duration::from_secs(2)),
        Err(ClientReadError::Closed)
    );
    thread::sleep(Duration::from_millis(150));

    let mut warns = 0usize;
    let mut link_error_events = 0usize;
    while let Ok(event) = events.try_recv() {
        match event {
            PluginEvent::Link(view) if view.state == PluginLinkState::Error => {
                link_error_events += 1;
            }
            PluginEvent::Log { level, text } if level == "warn" && text.contains("obs64.exe") => {
                warns += 1;
            }
            _ => {}
        }
    }
    assert_eq!(link_error_events, 1, "Link(Error) should be emitted once");
    assert_eq!(warns, 1, "identity rejection should warn once");

    wait_for_listening(&link, Duration::from_secs(2));
    let cleared = link.view();
    assert_eq!(cleared.state, PluginLinkState::Listening);
    assert_eq!(cleared.detail, None);
    assert_eq!(cleared.stats, None);
    drop(client1);
    drop(client2);
}

#[test]
fn failed_server_fallback_handle_is_safe_noop() {
    let (link, events) = failed_link_handle("simulated server thread failure".to_string());
    let view = link.view();
    assert_eq!(view.state, PluginLinkState::Error);
    assert!(view
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("simulated server thread failure"));
    assert!(view.stats.is_none());
    assert!(!link.audio_allowed());
    assert!(!link.offer_audio(&[0.0f32; AUDIO_SAMPLES]));

    // State updates and shutdown must be safe no-ops and keep the Error view.
    link.set_state(true, AudioRoute::ObsPlugin);
    link.set_state(false, AudioRoute::Cable);
    assert_eq!(link.view().state, PluginLinkState::Error);
    link.shutdown();
    assert_eq!(link.view().state, PluginLinkState::Error);

    let mut saw_link = false;
    let mut saw_log = false;
    while let Ok(event) = events.try_recv() {
        match event {
            PluginEvent::Link(link_view) => {
                assert_eq!(link_view.state, PluginLinkState::Error);
                assert!(link_view
                    .detail
                    .as_deref()
                    .unwrap_or("")
                    .contains("simulated"));
                saw_link = true;
            }
            PluginEvent::Log { level, text } if level == "error" && text.contains("simulated") => {
                saw_log = true;
            }
            _ => {}
        }
    }
    assert!(saw_link, "fallback should emit Link(Error)");
    assert!(saw_log, "fallback should emit an error log");
    drop(link);
}

#[test]
fn dropping_last_handle_stops_server_and_removes_pipe() {
    let config = test_config("shutdown");
    let pipe = config.pipe_name.clone();
    let (link, _events) = spawn_configured(config);

    let (mut client, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    client.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || link.audio_allowed());

    drop(link);
    assert!(
        MockClient::try_connect(&pipe).is_err(),
        "pipe must be gone after the last handle is dropped"
    );

    let deadline = Instant::now() + Duration::from_secs(1);
    let mut closed = false;
    while Instant::now() < deadline {
        match client.read_frame_timeout(Duration::from_millis(100)) {
            Err(ClientReadError::Closed) => {
                closed = true;
                break;
            }
            Err(ClientReadError::Timeout) | Ok(_) => {}
        }
    }
    assert!(closed, "active client should see EOF when the server stops");
}

#[test]
fn spawn_with_pipe_handshake_and_cleanup() {
    let pipe = unique_pipe("with-pipe");
    let (link, _events) = spawn_with_pipe(&pipe);
    let (mut client, _) = connect_and_handshake(&pipe, PLUGIN_VERSION, true);
    client.expect_kind(KIND_STATE, Duration::from_secs(2));
    wait_until(Duration::from_secs(2), || {
        link.view().state == PluginLinkState::Connected && link.audio_allowed()
    });
    drop(client);
    drop(link);
    assert!(MockClient::try_connect(&pipe).is_err());
}
