// Obs Music Manager — OBS Studio plugin protocol v1 helpers.
//
// Pure C++17: no OBS/libobs headers and no Windows headers, so the same code is
// compiled into the OBS plugin, the Phase 0 tone test client and host unit tests.
//
// Wire layout (little-endian):
//   12-byte frame header: "OMMA" | protocol u16 | kind u16 | payload_len u32
//   payload: kind-specific (see below); payload_len <= MAX_PAYLOAD.
//
// Handshake order (Phase 0/1 contract):
//   - The app owns the pipe: it creates the named-pipe server and MUST send its
//     app HELLO first.
//   - The plugin connects as the named-pipe client, rejects any first app frame
//     that is not HELLO (logs "first app frame was not HELLO", resets and
//     reconnects), and validates the app HELLO.
//   - Only after receiving a valid app HELLO does the plugin send its own HELLO,
//     its initial CREDIT(RING_PACKETS) and periodic STATUS frames, and reply to
//     app PING frames with PONG carrying the same nonce.
//   - An app PING must be answered with a matching PONG; the host tone client
//     requires at least one matching PONG and exits non-zero if none arrives or
//     the nonce differs.
//
// Copyright (C) 2026 Obs Music Manager contributors
// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once

#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

namespace omm {

constexpr uint16_t PROTOCOL_VERSION = 1;
constexpr uint32_t SAMPLE_RATE = 48000;
constexpr uint16_t PACKET_FRAMES = 480;
constexpr uint8_t CHANNELS = 2;
constexpr uint8_t SAMPLE_FORMAT_F32_INTERLEAVED = 1;
constexpr uint16_t RING_PACKETS = 8;
constexpr uint32_t MAX_PAYLOAD = 16 * 1024;
constexpr uint8_t ROLE_APP = 0;
constexpr uint8_t ROLE_PLUGIN = 1;
constexpr uint8_t ROUTE_CABLE = 0;
constexpr uint8_t ROUTE_PLUGIN = 1;
constexpr size_t FRAME_HEADER_BYTES = 12;
constexpr size_t AUDIO_HEADER_BYTES = 20;
constexpr size_t AUDIO_SAMPLES = static_cast<size_t>(PACKET_FRAMES) * CHANNELS;
constexpr size_t AUDIO_PAYLOAD_BYTES = AUDIO_HEADER_BYTES + AUDIO_SAMPLES * sizeof(float);

enum FrameKind : uint16_t {
	KIND_HELLO = 1,
	KIND_ERROR = 2,
	KIND_AUDIO = 3,
	KIND_CREDIT = 4,
	KIND_STATE = 5,
	KIND_STATUS = 6,
	KIND_PING = 7,
	KIND_PONG = 8,
};

inline void put_u8(std::vector<uint8_t> &out, uint8_t v)
{
	out.push_back(v);
}
inline void put_u16(std::vector<uint8_t> &out, uint16_t v)
{
	out.push_back(static_cast<uint8_t>(v & 0xff));
	out.push_back(static_cast<uint8_t>((v >> 8) & 0xff));
}
inline void put_u32(std::vector<uint8_t> &out, uint32_t v)
{
	for (int i = 0; i < 4; ++i)
		out.push_back(static_cast<uint8_t>((v >> (8 * i)) & 0xff));
}
inline void put_u64(std::vector<uint8_t> &out, uint64_t v)
{
	for (int i = 0; i < 8; ++i)
		out.push_back(static_cast<uint8_t>((v >> (8 * i)) & 0xff));
}

inline bool get_u8(const std::vector<uint8_t> &in, size_t &off, uint8_t &v)
{
	if (off + 1 > in.size())
		return false;
	v = in[off++];
	return true;
}
inline bool get_u16(const std::vector<uint8_t> &in, size_t &off, uint16_t &v)
{
	if (off + 2 > in.size())
		return false;
	v = static_cast<uint16_t>(in[off]) | (static_cast<uint16_t>(in[off + 1]) << 8);
	off += 2;
	return true;
}
inline bool get_u32(const std::vector<uint8_t> &in, size_t &off, uint32_t &v)
{
	if (off + 4 > in.size())
		return false;
	v = 0;
	for (int i = 0; i < 4; ++i)
		v |= static_cast<uint32_t>(in[off + i]) << (8 * i);
	off += 4;
	return true;
}
inline bool get_u64(const std::vector<uint8_t> &in, size_t &off, uint64_t &v)
{
	if (off + 8 > in.size())
		return false;
	v = 0;
	for (int i = 0; i < 8; ++i)
		v |= static_cast<uint64_t>(in[off + i]) << (8 * i);
	off += 8;
	return true;
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

enum class DecodeError {
	None,
	HeaderTooShort,
	BadMagic,
	ProtocolMismatch,
	PayloadTooLarge,
	Truncated,
	LengthMismatch,
};

inline const char *decode_error_text(DecodeError err)
{
	switch (err) {
	case DecodeError::None:
		return "ok";
	case DecodeError::HeaderTooShort:
		return "truncated frame header";
	case DecodeError::BadMagic:
		return "bad frame magic";
	case DecodeError::ProtocolMismatch:
		return "protocol mismatch";
	case DecodeError::PayloadTooLarge:
		return "payload exceeds maximum size";
	case DecodeError::Truncated:
		return "truncated frame payload";
	case DecodeError::LengthMismatch:
		return "trailing bytes after frame payload";
	}
	return "unknown decode error";
}

struct FrameHeader {
	uint16_t kind = 0;
	uint32_t length = 0;
};

struct Frame {
	uint16_t kind = 0;
	std::vector<uint8_t> payload;
};

inline bool encode_frame(uint16_t kind, const std::vector<uint8_t> &payload,
			 std::vector<uint8_t> &out)
{
	out.clear();
	if (payload.size() > MAX_PAYLOAD)
		return false;
	out.reserve(FRAME_HEADER_BYTES + payload.size());
	out.push_back('O');
	out.push_back('M');
	out.push_back('M');
	out.push_back('A');
	put_u16(out, PROTOCOL_VERSION);
	put_u16(out, kind);
	put_u32(out, static_cast<uint32_t>(payload.size()));
	out.insert(out.end(), payload.begin(), payload.end());
	return true;
}

inline bool decode_header(const uint8_t *hdr, size_t hdr_len, FrameHeader &out,
			  DecodeError *err = nullptr)
{
	auto fail = [&](DecodeError e) {
		if (err)
			*err = e;
		return false;
	};
	if (hdr_len < FRAME_HEADER_BYTES)
		return fail(DecodeError::HeaderTooShort);
	if (std::memcmp(hdr, "OMMA", 4) != 0)
		return fail(DecodeError::BadMagic);
	const uint16_t proto =
		static_cast<uint16_t>(hdr[4]) | (static_cast<uint16_t>(hdr[5]) << 8);
	if (proto != PROTOCOL_VERSION)
		return fail(DecodeError::ProtocolMismatch);
	out.kind = static_cast<uint16_t>(hdr[6]) | (static_cast<uint16_t>(hdr[7]) << 8);
	uint32_t len = 0;
	for (int i = 0; i < 4; ++i)
		len |= static_cast<uint32_t>(hdr[8 + i]) << (8 * i);
	if (len > MAX_PAYLOAD)
		return fail(DecodeError::PayloadTooLarge);
	out.length = len;
	if (err)
		*err = DecodeError::None;
	return true;
}

inline bool decode_frame(const uint8_t *data, size_t len, Frame &out,
			 DecodeError *err = nullptr)
{
	FrameHeader h;
	if (!decode_header(data, len, h, err))
		return false;
	if (len < FRAME_HEADER_BYTES + h.length) {
		if (err)
			*err = DecodeError::Truncated;
		return false;
	}
	if (len > FRAME_HEADER_BYTES + h.length) {
		if (err)
			*err = DecodeError::LengthMismatch;
		return false;
	}
	out.kind = h.kind;
	out.payload.assign(data + FRAME_HEADER_BYTES, data + FRAME_HEADER_BYTES + h.length);
	if (err)
		*err = DecodeError::None;
	return true;
}

// ---------------------------------------------------------------------------
// HELLO: protocol u16, role u8, sample_rate u32, channels u8, format u8,
//        packet_frames u16, reserved u16, version_len u8, version,
//        obs_version_len u8, obs_version.
// Sent by the app FIRST on every connection; the plugin rejects any other first
// frame and sends its own HELLO only after a valid app HELLO arrives.
// ---------------------------------------------------------------------------

struct HelloInfo {
	uint8_t role = 0;
	std::string version;
	std::string obs_version;
};

inline std::vector<uint8_t> build_hello(uint8_t role, const std::string &version,
					const std::string &obs_version)
{
	std::vector<uint8_t> p;
	p.reserve(64);
	put_u16(p, PROTOCOL_VERSION);
	put_u8(p, role);
	put_u32(p, SAMPLE_RATE);
	put_u8(p, CHANNELS);
	put_u8(p, SAMPLE_FORMAT_F32_INTERLEAVED);
	put_u16(p, PACKET_FRAMES);
	put_u16(p, 0);
	const uint8_t vlen = static_cast<uint8_t>(version.size() < 255 ? version.size() : 255);
	put_u8(p, vlen);
	p.insert(p.end(), version.begin(), version.begin() + vlen);
	const uint8_t olen =
		static_cast<uint8_t>(obs_version.size() < 255 ? obs_version.size() : 255);
	put_u8(p, olen);
	p.insert(p.end(), obs_version.begin(), obs_version.begin() + olen);
	return p;
}

inline bool parse_hello(const std::vector<uint8_t> &payload, uint8_t expected_role,
			HelloInfo &out, std::string &why)
{
	size_t off = 0;
	uint16_t protocol = 0;
	uint8_t role = 0, channels = 0, format = 0, version_len = 0, obs_len = 0;
	uint32_t sample_rate = 0;
	uint16_t packet_frames = 0, reserved = 0;
	if (!get_u16(payload, off, protocol) || !get_u8(payload, off, role) ||
	    !get_u32(payload, off, sample_rate) || !get_u8(payload, off, channels) ||
	    !get_u8(payload, off, format) || !get_u16(payload, off, packet_frames) ||
	    !get_u16(payload, off, reserved) || !get_u8(payload, off, version_len)) {
		why = "malformed HELLO";
		return false;
	}
	(void)reserved;
	if (protocol != PROTOCOL_VERSION) {
		why = "protocol mismatch (expected " + std::to_string(PROTOCOL_VERSION) +
		      ", got " + std::to_string(protocol) + ")";
		return false;
	}
	if (role != expected_role) {
		why = "wrong HELLO role";
		return false;
	}
	if (sample_rate != SAMPLE_RATE || channels != CHANNELS ||
	    format != SAMPLE_FORMAT_F32_INTERLEAVED || packet_frames != PACKET_FRAMES) {
		why = "unsupported audio format (need 48000 Hz stereo f32 interleaved, 480-frame packets)";
		return false;
	}
	if (off + version_len > payload.size()) {
		why = "malformed HELLO version";
		return false;
	}
	out.role = role;
	out.version.assign(reinterpret_cast<const char *>(payload.data() + off), version_len);
	off += version_len;
	if (!get_u8(payload, off, obs_len) || off + obs_len > payload.size()) {
		why = "malformed HELLO obs version";
		return false;
	}
	out.obs_version.assign(reinterpret_cast<const char *>(payload.data() + off), obs_len);
	return true;
}

// ---------------------------------------------------------------------------
// STATE: streaming u8, route u8, reserved u16
// ---------------------------------------------------------------------------

struct StateInfo {
	bool streaming = false;
	uint8_t route = 0;
};

inline std::vector<uint8_t> build_state(bool streaming, uint8_t route)
{
	std::vector<uint8_t> p;
	put_u8(p, streaming ? 1 : 0);
	put_u8(p, route);
	put_u16(p, 0);
	return p;
}

inline bool parse_state(const std::vector<uint8_t> &payload, StateInfo &out)
{
	size_t off = 0;
	uint8_t streaming = 0, route = 0;
	uint16_t reserved = 0;
	if (!get_u8(payload, off, streaming) || !get_u8(payload, off, route) ||
	    !get_u16(payload, off, reserved))
		return false;
	out.route = route;
	out.streaming = streaming != 0 && route == ROUTE_PLUGIN;
	return true;
}

// ---------------------------------------------------------------------------
// AUDIO: seq u64, sample_pos u64, frames u16, flags u16,
//        480 frames x 2 channels f32 interleaved
// ---------------------------------------------------------------------------

struct AudioPacket {
	uint64_t seq = 0;
	uint64_t sample_pos = 0;
	uint16_t frames = 0;
	uint16_t flags = 0;
	float samples[AUDIO_SAMPLES] = {};
};

inline std::vector<uint8_t> build_audio_payload(uint64_t seq, uint64_t sample_pos,
						const float *interleaved_samples)
{
	std::vector<uint8_t> p;
	p.reserve(AUDIO_PAYLOAD_BYTES);
	put_u64(p, seq);
	put_u64(p, sample_pos);
	put_u16(p, PACKET_FRAMES);
	put_u16(p, 0);
	const size_t bytes = AUDIO_SAMPLES * sizeof(float);
	const size_t off = p.size();
	p.resize(off + bytes);
	if (interleaved_samples)
		std::memcpy(p.data() + off, interleaved_samples, bytes);
	return p;
}

// Validates an AUDIO payload; copies samples and replaces non-finite values
// (NaN/Inf) with 0 so OBS never receives invalid audio.
inline bool parse_audio(const std::vector<uint8_t> &payload, AudioPacket &out)
{
	size_t off = 0;
	uint64_t seq = 0, sample_pos = 0;
	uint16_t frames = 0, flags = 0;
	if (!get_u64(payload, off, seq) || !get_u64(payload, off, sample_pos) ||
	    !get_u16(payload, off, frames) || !get_u16(payload, off, flags))
		return false;
	if (frames != PACKET_FRAMES)
		return false;
	const size_t need = static_cast<size_t>(frames) * CHANNELS * sizeof(float);
	if (off + need > payload.size())
		return false;
	out.seq = seq;
	out.sample_pos = sample_pos;
	out.frames = frames;
	out.flags = flags;
	std::memcpy(out.samples, payload.data() + off, need);
	for (size_t i = 0; i < AUDIO_SAMPLES; ++i) {
		if (!std::isfinite(out.samples[i]))
			out.samples[i] = 0.0f;
	}
	return true;
}

// ---------------------------------------------------------------------------
// CREDIT: credits u16. STATUS: buffered u16, capacity u16, underruns u32,
// overflows u32, reserved u32. PING/PONG: nonce u64 (PONG must echo the PING
// nonce; the host tone client fails non-zero if no matching PONG is received).
// ---------------------------------------------------------------------------

inline std::vector<uint8_t> build_credit(uint16_t credits)
{
	std::vector<uint8_t> p;
	put_u16(p, credits);
	return p;
}

inline bool parse_credit(const std::vector<uint8_t> &payload, uint16_t &credits)
{
	size_t off = 0;
	return get_u16(payload, off, credits);
}

struct StatusInfo {
	uint16_t buffered = 0;
	uint16_t capacity = 0;
	uint32_t underruns = 0;
	uint32_t overflows = 0;
	uint32_t reserved = 0;
};

inline std::vector<uint8_t> build_status(const StatusInfo &s)
{
	std::vector<uint8_t> p;
	p.reserve(16);
	put_u16(p, s.buffered);
	put_u16(p, s.capacity);
	put_u32(p, s.underruns);
	put_u32(p, s.overflows);
	put_u32(p, s.reserved);
	return p;
}

inline bool parse_status(const std::vector<uint8_t> &payload, StatusInfo &out)
{
	size_t off = 0;
	uint16_t buffered = 0, capacity = 0;
	uint32_t underruns = 0, overflows = 0, reserved = 0;
	if (!get_u16(payload, off, buffered) || !get_u16(payload, off, capacity) ||
	    !get_u32(payload, off, underruns) || !get_u32(payload, off, overflows) ||
	    !get_u32(payload, off, reserved))
		return false;
	out.buffered = buffered;
	out.capacity = capacity;
	out.underruns = underruns;
	out.overflows = overflows;
	out.reserved = reserved;
	return true;
}

inline std::vector<uint8_t> build_nonce_frame(uint64_t nonce)
{
	std::vector<uint8_t> p;
	put_u64(p, nonce);
	return p;
}

inline bool parse_nonce(const std::vector<uint8_t> &payload, uint64_t &nonce)
{
	size_t off = 0;
	return get_u64(payload, off, nonce);
}

} // namespace omm
