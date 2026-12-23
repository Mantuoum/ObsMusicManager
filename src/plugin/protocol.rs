//! Wire protocol v1 for the direct OBS audio source plugin (F-01, `docs/BACKLOG.md` §5.4).
//!
//! This module is pure: framing, payload encode/decode, HELLO validation, the spoken-version
//! compatibility policy and the bounded credit/queue accounting have no I/O and are shared by the
//! pipe server and the unit tests. The wire format mirrors `plugin/src/protocol.h` byte for byte.
//!
//! Little-endian frame layout:
//!   `"OMMA"` (4 bytes) | `protocol: u16` | `kind: u16` | `payload_len: u32` | payload
//! `payload_len` is limited to 16 KiB.

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::fmt;

/// Named pipe both sides use for protocol v1.
pub const PIPE_NAME: &str = r"\\.\pipe\obs-music-manager-audio-v1";
pub const PROTOCOL_VERSION: u16 = 1;
/// Version this app build expects from the OBS plugin.
pub const PLUGIN_VERSION: &str = "0.1.0";
/// App version spoken in the app HELLO (kept in sync with `CARGO_PKG_VERSION`).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u8 = 2;
pub const SAMPLE_FORMAT_F32_INTERLEAVED: u8 = 1;
pub const PACKET_FRAMES: u16 = 480;
pub const RING_PACKETS: u16 = 8;
pub const MAX_PAYLOAD: usize = 16 * 1024;
/// App-side outbound audio queue bound (3 x 10 ms packets).
pub const MAX_QUEUED_AUDIO: usize = 3;
/// Maximum credits the app will hold (matches the plugin's jitter ring).
pub const MAX_CREDITS: u16 = RING_PACKETS;

pub const ROLE_APP: u8 = 0;
pub const ROLE_PLUGIN: u8 = 1;
pub const ROUTE_CABLE: u8 = 0;
pub const ROUTE_PLUGIN: u8 = 1;

pub const FRAME_HEADER_BYTES: usize = 12;
pub const FRAME_MAGIC: [u8; 4] = *b"OMMA";
pub const AUDIO_HEADER_BYTES: usize = 20;
pub const AUDIO_SAMPLES: usize = PACKET_FRAMES as usize * CHANNELS as usize;
pub const AUDIO_PAYLOAD_BYTES: usize = AUDIO_HEADER_BYTES + AUDIO_SAMPLES * 4;

pub const KIND_HELLO: u16 = 1;
pub const KIND_ERROR: u16 = 2;
pub const KIND_AUDIO: u16 = 3;
pub const KIND_CREDIT: u16 = 4;
pub const KIND_STATE: u16 = 5;
pub const KIND_STATUS: u16 = 6;
pub const KIND_PING: u16 = 7;
pub const KIND_PONG: u16 = 8;

/// Human-readable frame kind name for logs and error details.
pub fn kind_name(kind: u16) -> &'static str {
    match kind {
        KIND_HELLO => "HELLO",
        KIND_ERROR => "ERROR",
        KIND_AUDIO => "AUDIO",
        KIND_CREDIT => "CREDIT",
        KIND_STATE => "STATE",
        KIND_STATUS => "STATUS",
        KIND_PING => "PING",
        KIND_PONG => "PONG",
        _ => "UNKNOWN",
    }
}

/// Framing and payload errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    HeaderTooShort,
    BadMagic,
    ProtocolMismatch(u16),
    PayloadTooLarge(usize),
    Truncated,
    LengthMismatch,
    InvalidPayload(String),
    UnknownKind(u16),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::HeaderTooShort => f.write_str("truncated frame header"),
            ProtocolError::BadMagic => f.write_str("bad frame magic"),
            ProtocolError::ProtocolMismatch(protocol) => {
                write!(
                    f,
                    "protocol mismatch (expected {PROTOCOL_VERSION}, got {protocol})"
                )
            }
            ProtocolError::PayloadTooLarge(len) => {
                write!(
                    f,
                    "payload of {len} bytes exceeds the {MAX_PAYLOAD}-byte limit"
                )
            }
            ProtocolError::Truncated => f.write_str("truncated frame payload"),
            ProtocolError::LengthMismatch => f.write_str("trailing bytes after frame payload"),
            ProtocolError::InvalidPayload(reason) => f.write_str(reason),
            ProtocolError::UnknownKind(kind) => write!(f, "unknown frame kind {kind}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// The 12-byte frame header. `protocol` is carried on the wire; callers that need to report a
/// protocol mismatch (the handshake) inspect it through [`parse_wire_header`], while
/// [`decode_header`] enforces `protocol == PROTOCOL_VERSION`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub protocol: u16,
    pub kind: u16,
    pub length: u32,
}

/// Decoded frame (payload copy, no trailing bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: u16,
    pub payload: Vec<u8>,
}

/// Structural header parse: validates header length, magic and payload limit, but keeps the
/// on-wire protocol number so the server can classify a mismatched plugin before rejecting it.
pub fn parse_wire_header(bytes: &[u8]) -> Result<FrameHeader, ProtocolError> {
    if bytes.len() < FRAME_HEADER_BYTES {
        return Err(ProtocolError::HeaderTooShort);
    }
    if bytes[0..4] != FRAME_MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    let protocol = u16::from_le_bytes([bytes[4], bytes[5]]);
    let kind = u16::from_le_bytes([bytes[6], bytes[7]]);
    let length = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if length as usize > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(length as usize));
    }
    Ok(FrameHeader {
        protocol,
        kind,
        length,
    })
}

/// Header parse that requires protocol v1.
pub fn decode_header(bytes: &[u8]) -> Result<FrameHeader, ProtocolError> {
    let header = parse_wire_header(bytes)?;
    if header.protocol != PROTOCOL_VERSION {
        return Err(ProtocolError::ProtocolMismatch(header.protocol));
    }
    Ok(header)
}

/// Decodes a complete frame; rejects truncated and trailing bytes.
pub fn decode_frame(bytes: &[u8]) -> Result<Frame, ProtocolError> {
    let header = decode_header(bytes)?;
    let total = FRAME_HEADER_BYTES + header.length as usize;
    if bytes.len() < total {
        return Err(ProtocolError::Truncated);
    }
    if bytes.len() > total {
        return Err(ProtocolError::LengthMismatch);
    }
    Ok(Frame {
        kind: header.kind,
        payload: bytes[FRAME_HEADER_BYTES..].to_vec(),
    })
}

/// Encodes a protocol-v1 frame.
pub fn encode_frame(kind: u16, payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    encode_frame_with_protocol(PROTOCOL_VERSION, kind, payload)
}

/// Encodes a frame with an explicit header protocol (tests need protocol-mismatch frames).
pub fn encode_frame_with_protocol(
    protocol: u16,
    kind: u16,
    payload: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    if payload.len() > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(payload.len()));
    }
    let mut out = Vec::with_capacity(FRAME_HEADER_BYTES + payload.len());
    out.extend_from_slice(&FRAME_MAGIC);
    out.extend_from_slice(&protocol.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    off: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, off: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.off)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.off.checked_add(n)?;
        if end > self.bytes.len() {
            return None;
        }
        let slice = &self.bytes[self.off..end];
        self.off = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        Some(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

// ---------------------------------------------------------------------------
// HELLO
// ---------------------------------------------------------------------------

/// Decoded HELLO payload. `protocol` is the payload's own protocol field so callers can report
/// a spoken protocol mismatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelloInfo {
    pub protocol: u16,
    pub role: u8,
    pub sample_rate: u32,
    pub channels: u8,
    pub sample_format: u8,
    pub packet_frames: u16,
    pub reserved: u16,
    pub version: String,
    pub obs_version: String,
}

fn put_u8(out: &mut Vec<u8>, value: u8) {
    out.push(value);
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len().min(u8::MAX as usize);
    put_u8(out, len as u8);
    out.extend_from_slice(&bytes[..len]);
}

/// Builds a HELLO payload exactly like `omm::build_hello` in `plugin/src/protocol.h` (strings are
/// truncated to 255 bytes).
pub fn build_hello(role: u8, version: &str, obs_version: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    put_u16(&mut out, PROTOCOL_VERSION);
    put_u8(&mut out, role);
    put_u32(&mut out, SAMPLE_RATE);
    put_u8(&mut out, CHANNELS);
    put_u8(&mut out, SAMPLE_FORMAT_F32_INTERLEAVED);
    put_u16(&mut out, PACKET_FRAMES);
    put_u16(&mut out, 0);
    put_bytes(&mut out, version.as_bytes());
    put_bytes(&mut out, obs_version.as_bytes());
    out
}

/// Parses HELLO structure without validating protocol, role or audio format. Requires no trailing
/// bytes after `obs_version`.
pub fn parse_hello_lenient(payload: &[u8]) -> Result<HelloInfo, String> {
    let mut cur = Cursor::new(payload);
    let Some(protocol) = cur.u16() else {
        return Err("malformed HELLO".into());
    };
    let Some(role) = cur.u8() else {
        return Err("malformed HELLO".into());
    };
    let Some(sample_rate) = cur.u32() else {
        return Err("malformed HELLO".into());
    };
    let Some(channels) = cur.u8() else {
        return Err("malformed HELLO".into());
    };
    let Some(sample_format) = cur.u8() else {
        return Err("malformed HELLO".into());
    };
    let Some(packet_frames) = cur.u16() else {
        return Err("malformed HELLO".into());
    };
    let Some(reserved) = cur.u16() else {
        return Err("malformed HELLO".into());
    };
    let Some(version_len) = cur.u8() else {
        return Err("malformed HELLO".into());
    };
    let Some(version_bytes) = cur.take(version_len as usize) else {
        return Err("malformed HELLO version".into());
    };
    let version = String::from_utf8_lossy(version_bytes).into_owned();
    let Some(obs_len) = cur.u8() else {
        return Err("malformed HELLO obs version".into());
    };
    let Some(obs_bytes) = cur.take(obs_len as usize) else {
        return Err("malformed HELLO obs version".into());
    };
    let obs_version = String::from_utf8_lossy(obs_bytes).into_owned();
    if cur.remaining() != 0 {
        return Err("trailing bytes after HELLO".into());
    }
    Ok(HelloInfo {
        protocol,
        role,
        sample_rate,
        channels,
        sample_format,
        packet_frames,
        reserved,
        version,
        obs_version,
    })
}

/// Validates a parsed HELLO against protocol v1 and the expected role/audio format.
pub fn validate_hello(hello: &HelloInfo, expected_role: u8) -> Result<(), String> {
    if hello.protocol != PROTOCOL_VERSION {
        return Err(format!(
            "protocol mismatch (expected {PROTOCOL_VERSION}, got {})",
            hello.protocol
        ));
    }
    if hello.role != expected_role {
        return Err("wrong HELLO role".into());
    }
    if hello.sample_rate != SAMPLE_RATE
        || hello.channels != CHANNELS
        || hello.sample_format != SAMPLE_FORMAT_F32_INTERLEAVED
        || hello.packet_frames != PACKET_FRAMES
    {
        return Err(
            "unsupported audio format (need 48000 Hz stereo f32 interleaved, 480-frame packets)"
                .into(),
        );
    }
    Ok(())
}

/// Parses and validates a protocol-v1 HELLO payload for `expected_role`.
pub fn parse_hello(payload: &[u8], expected_role: u8) -> Result<HelloInfo, String> {
    let hello = parse_hello_lenient(payload)?;
    validate_hello(&hello, expected_role)?;
    Ok(hello)
}

// ---------------------------------------------------------------------------
// AUDIO
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct AudioPacket {
    pub seq: u64,
    pub sample_pos: u64,
    pub frames: u16,
    pub flags: u16,
    pub samples: Vec<f32>,
}

/// Encodes an AUDIO payload: `seq u64`, `sample_pos u64`, `frames u16`, `flags u16`, then
/// 480 interleaved stereo f32 samples (3860 bytes total: 20-byte header + 960 f32).
pub fn build_audio_payload(seq: u64, sample_pos: u64, samples: &[f32; AUDIO_SAMPLES]) -> Vec<u8> {
    let mut out = Vec::with_capacity(AUDIO_PAYLOAD_BYTES);
    put_u64(&mut out, seq);
    put_u64(&mut out, sample_pos);
    put_u16(&mut out, PACKET_FRAMES);
    put_u16(&mut out, 0);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Parses an AUDIO payload, requiring the exact v1 size and `frames == 480`. Non-finite samples
/// are replaced by `0.0` like the C++ plugin does.
pub fn parse_audio(payload: &[u8]) -> Result<AudioPacket, ProtocolError> {
    if payload.len() != AUDIO_PAYLOAD_BYTES {
        return Err(ProtocolError::InvalidPayload(format!(
            "malformed AUDIO payload (expected {AUDIO_PAYLOAD_BYTES} bytes, got {})",
            payload.len()
        )));
    }
    let mut cur = Cursor::new(payload);
    let seq = cur
        .u64()
        .ok_or_else(|| ProtocolError::InvalidPayload("malformed AUDIO payload".into()))?;
    let sample_pos = cur
        .u64()
        .ok_or_else(|| ProtocolError::InvalidPayload("malformed AUDIO payload".into()))?;
    let frames = cur
        .u16()
        .ok_or_else(|| ProtocolError::InvalidPayload("malformed AUDIO payload".into()))?;
    let flags = cur
        .u16()
        .ok_or_else(|| ProtocolError::InvalidPayload("malformed AUDIO payload".into()))?;
    if frames != PACKET_FRAMES {
        return Err(ProtocolError::InvalidPayload(format!(
            "malformed AUDIO payload (frames {frames}, expected {PACKET_FRAMES})"
        )));
    }
    let mut samples = Vec::with_capacity(AUDIO_SAMPLES);
    for _ in 0..AUDIO_SAMPLES {
        let b = cur
            .take(4)
            .ok_or_else(|| ProtocolError::InvalidPayload("malformed AUDIO payload".into()))?;
        let value = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        samples.push(if value.is_finite() { value } else { 0.0 });
    }
    Ok(AudioPacket {
        seq,
        sample_pos,
        frames,
        flags,
        samples,
    })
}

// ---------------------------------------------------------------------------
// CREDIT / STATE / STATUS / PING / PONG / ERROR
// ---------------------------------------------------------------------------

pub fn build_credit(credits: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    put_u16(&mut out, credits);
    out
}

pub fn parse_credit(payload: &[u8]) -> Result<u16, ProtocolError> {
    if payload.len() != 2 {
        return Err(ProtocolError::InvalidPayload(format!(
            "malformed CREDIT payload (expected 2 bytes, got {})",
            payload.len()
        )));
    }
    Ok(u16::from_le_bytes([payload[0], payload[1]]))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateInfo {
    pub streaming: bool,
    pub route: u8,
}

/// STATE payload: `streaming u8`, `route u8`, `reserved u16`.
pub fn build_state(streaming: bool, route: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    put_u8(&mut out, if streaming { 1 } else { 0 });
    put_u8(&mut out, route);
    put_u16(&mut out, 0);
    out
}

/// Parses STATE like `omm::parse_state`: `streaming` is only true when `route == ROUTE_PLUGIN`.
pub fn parse_state(payload: &[u8]) -> Result<StateInfo, ProtocolError> {
    if payload.len() != 4 {
        return Err(ProtocolError::InvalidPayload(format!(
            "malformed STATE payload (expected 4 bytes, got {})",
            payload.len()
        )));
    }
    let streaming = payload[0] != 0;
    let route = payload[1];
    Ok(StateInfo {
        streaming: streaming && route == ROUTE_PLUGIN,
        route,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusInfo {
    pub buffered: u16,
    pub capacity: u16,
    pub underruns: u32,
    pub overflows: u32,
    pub plugin_flags: u32,
}

/// STATUS payload: `buffered u16`, `capacity u16`, `underruns u32`, `overflows u32`,
/// `plugin_flags u32` (named `reserved` in the C++ header).
pub fn build_status(status: &StatusInfo) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    put_u16(&mut out, status.buffered);
    put_u16(&mut out, status.capacity);
    put_u32(&mut out, status.underruns);
    put_u32(&mut out, status.overflows);
    put_u32(&mut out, status.plugin_flags);
    out
}

pub fn parse_status(payload: &[u8]) -> Result<StatusInfo, ProtocolError> {
    if payload.len() != 16 {
        return Err(ProtocolError::InvalidPayload(format!(
            "malformed STATUS payload (expected 16 bytes, got {})",
            payload.len()
        )));
    }
    let mut cur = Cursor::new(payload);
    Ok(StatusInfo {
        buffered: cur.u16().unwrap_or(0),
        capacity: cur.u16().unwrap_or(0),
        underruns: cur.u32().unwrap_or(0),
        overflows: cur.u32().unwrap_or(0),
        plugin_flags: cur.u32().unwrap_or(0),
    })
}

pub fn build_ping(nonce: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    put_u64(&mut out, nonce);
    out
}

pub fn build_pong(nonce: u64) -> Vec<u8> {
    build_ping(nonce)
}

pub fn parse_nonce(payload: &[u8]) -> Result<u64, ProtocolError> {
    if payload.len() != 8 {
        return Err(ProtocolError::InvalidPayload(format!(
            "malformed nonce payload (expected 8 bytes, got {})",
            payload.len()
        )));
    }
    let mut cur = Cursor::new(payload);
    cur.u64()
        .ok_or_else(|| ProtocolError::InvalidPayload("malformed nonce payload".into()))
}

/// ERROR payload: UTF-8 text.
pub fn build_error(message: &str) -> Vec<u8> {
    let bytes = message.as_bytes();
    let len = bytes.len().min(MAX_PAYLOAD);
    // Keep UTF-8 valid if truncation lands inside a character.
    let mut len = len;
    while len > 0 && !message.is_char_boundary(len) {
        len -= 1;
    }
    bytes[..len].to_vec()
}

/// Parses an inbound ERROR payload into readable text (bounded for logs/UI).
pub fn parse_error(payload: &[u8]) -> String {
    let text = String::from_utf8_lossy(payload);
    let trimmed = text.trim_end_matches('\0');
    trimmed.chars().take(300).collect()
}

// ---------------------------------------------------------------------------
// Version policy
// ---------------------------------------------------------------------------

/// Outcome of comparing the plugin's spoken version against this app's expected plugin version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compatibility {
    Current,
    Outdated,
    NewerCompatible,
    Incompatible(String),
}

impl Compatibility {
    /// Audio is enabled only for `Current` and `NewerCompatible` (protocol 1, spoken >= expected).
    pub fn audio_allowed(&self) -> bool {
        matches!(
            self,
            Compatibility::Current | Compatibility::NewerCompatible
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreId {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreId::Numeric(a), PreId::Numeric(b)) => a.cmp(b),
            (PreId::Numeric(_), PreId::Alpha(_)) => Ordering::Less,
            (PreId::Alpha(_), PreId::Numeric(_)) => Ordering::Greater,
            (PreId::Alpha(a), PreId::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Semver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<Vec<PreId>>,
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                // A release outranks any prerelease of the same core version.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_numeric_component(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

/// Parses `major[.minor[.patch]][-prerelease][+build]` (missing components default to 0,
/// prerelease identifiers compare per SemVer 2.0, build metadata is ignored).
fn parse_semver(text: &str) -> Option<Semver> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (without_build, build) = match text.split_once('+') {
        Some((head, tail)) => (head, Some(tail)),
        None => (text, None),
    };
    if let Some(build) = build {
        if build.is_empty()
            || !build
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        {
            return None;
        }
    }
    let (core, prerelease_text) = match without_build.split_once('-') {
        Some((head, tail)) => (head, Some(tail)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_numeric_component(parts.next()?)?;
    let minor = match parts.next() {
        Some(part) => parse_numeric_component(part)?,
        None => 0,
    };
    let patch = match parts.next() {
        Some(part) => parse_numeric_component(part)?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let prerelease = match prerelease_text {
        None => None,
        Some(pre) => {
            if pre.is_empty() {
                return None;
            }
            let mut ids = Vec::new();
            for id in pre.split('.') {
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                if id.bytes().all(|b| b.is_ascii_digit()) {
                    ids.push(PreId::Numeric(id.parse::<u64>().ok()?));
                } else {
                    ids.push(PreId::Alpha(id.to_string()));
                }
            }
            Some(ids)
        }
    };
    Some(Semver {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Compares two version strings with the SemVer-like rules used for the plugin version policy.
pub fn compare_semver(spoken: &str, expected: &str) -> Result<Ordering, String> {
    let spoken_parsed =
        parse_semver(spoken).ok_or_else(|| format!("unrecognised plugin version \"{spoken}\""))?;
    let expected_parsed = parse_semver(expected)
        .ok_or_else(|| format!("unrecognised expected version \"{expected}\""))?;
    Ok(spoken_parsed.cmp(&expected_parsed))
}

/// Applies the protocol/version policy: protocol must be 1, spoken version must parse; results in
/// `Current`, `Outdated` (spoken < expected), `NewerCompatible` (spoken > expected) or
/// `Incompatible(reason)`.
pub fn compare_spoken_version(spoken_protocol: u16, spoken_version: &str) -> Compatibility {
    if spoken_protocol != PROTOCOL_VERSION {
        return Compatibility::Incompatible(format!(
            "protocol {spoken_protocol}; expected {PROTOCOL_VERSION}"
        ));
    }
    match compare_semver(spoken_version, PLUGIN_VERSION) {
        Err(reason) => Compatibility::Incompatible(reason),
        Ok(Ordering::Less) => Compatibility::Outdated,
        Ok(Ordering::Equal) => Compatibility::Current,
        Ok(Ordering::Greater) => Compatibility::NewerCompatible,
    }
}

// ---------------------------------------------------------------------------
// Outbound credit / bounded queue accounting
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueResult {
    Queued,
    /// The queue was full; the oldest packet was dropped and its credit returned before this
    /// packet was queued.
    QueuedAfterDrop,
    /// No credit was available; the packet was dropped and counted.
    DroppedNoCredit,
}

#[derive(Clone, Debug, PartialEq)]
struct QueuedAudio {
    sample_pos: u64,
    samples: Vec<f32>,
}

/// Pure app-side send accounting:
/// - `credits` starts at 0 on every connection and only grows through `CREDIT` frames (capped at 8);
/// - `enqueue` requires a credit and decrements it;
/// - the queue holds at most 3 packets and drops the oldest (returning its credit locally) when
///   full;
/// - `reset_connection` clears credits and queued packets (counting queued packets as dropped) and
///   restarts the per-connection `seq`;
/// - `packets_sent` / `packets_dropped` are app-lifetime counters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutboundQueue {
    credits: u16,
    queue: VecDeque<QueuedAudio>,
    next_seq: u64,
    packets_sent: u64,
    packets_dropped: u64,
}

impl OutboundQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn credits(&self) -> u16 {
        self.credits
    }

    pub fn queued_len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn packets_sent(&self) -> u64 {
        self.packets_sent
    }

    pub fn packets_dropped(&self) -> u64 {
        self.packets_dropped
    }

    /// Grants `credits` from a CREDIT frame (0 ignored, total capped at `MAX_CREDITS`).
    pub fn apply_credit(&mut self, credits: u16) {
        self.credits = self.credits.saturating_add(credits).min(MAX_CREDITS);
    }

    /// Attempts to queue one 10 ms packet. Never blocks and never grows past `MAX_QUEUED_AUDIO`.
    pub fn enqueue(&mut self, samples: &[f32; AUDIO_SAMPLES], sample_pos: u64) -> EnqueueResult {
        if self.credits == 0 {
            self.packets_dropped += 1;
            return EnqueueResult::DroppedNoCredit;
        }
        let mut result = EnqueueResult::Queued;
        if self.queue.len() >= MAX_QUEUED_AUDIO {
            self.queue.pop_front();
            self.credits = self.credits.saturating_add(1).min(MAX_CREDITS);
            self.packets_dropped += 1;
            result = EnqueueResult::QueuedAfterDrop;
        }
        self.queue.push_back(QueuedAudio {
            sample_pos,
            samples: samples.to_vec(),
        });
        self.credits -= 1;
        result
    }

    /// Accounts a packet dropped because the link is unavailable or audio is not allowed.
    pub fn note_dropped(&mut self) {
        self.packets_dropped += 1;
    }

    /// Pops the next packet for writing and assigns the next per-connection `seq`.
    /// The caller reports completion with [`OutboundQueue::mark_sent`].
    pub fn dequeue(&mut self) -> Option<AudioPacket> {
        let queued = self.queue.pop_front()?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        Some(AudioPacket {
            seq,
            sample_pos: queued.sample_pos,
            frames: PACKET_FRAMES,
            flags: 0,
            samples: queued.samples,
        })
    }

    /// Marks a dequeued packet as successfully written.
    pub fn mark_sent(&mut self) {
        self.packets_sent += 1;
    }

    /// Resets per-connection state (credits -> 0, queue cleared, seq -> 0); queued packets count
    /// as dropped. App-lifetime sent/dropped counters are preserved.
    pub fn reset_connection(&mut self) {
        self.packets_dropped += self.queue.len() as u64;
        self.queue.clear();
        self.credits = 0;
        self.next_seq = 0;
    }
}
