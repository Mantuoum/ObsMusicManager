// Obs Music Manager — OBS Studio audio source plugin (Phase 0 proof).
//
// Registers an audio-only input source that receives 48 kHz stereo f32 PCM from
// Obs Music Manager over the named pipe `\\.\pipe\obs-music-manager-audio-v1`.
//
// Copyright (C) 2026 Obs Music Manager contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Phase 0 scope: real OBS 33 source + named-pipe receiver + 100 Hz playout with
// a small jitter ring, version handshake, credits/status and reconnect. Phase 1+
// moves the protocol/handshake policy into the app and adds installer/UX.

#include <obs-module.h>
#include <util/platform.h>

#include <windows.h>
#include <timeapi.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

namespace {

constexpr const char *PLUGIN_VERSION = "0.1.0";
constexpr uint16_t PROTOCOL_VERSION = 1;
constexpr const char *PIPE_NAME = "\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr const wchar_t *PIPE_NAME_W = L"\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr uint32_t SAMPLE_RATE = 48000;
constexpr uint16_t PACKET_FRAMES = 480;
constexpr uint8_t CHANNELS = 2;
constexpr uint8_t SAMPLE_FORMAT_F32_INTERLEAVED = 1;
constexpr uint16_t RING_PACKETS = 8;
constexpr uint32_t MAX_PAYLOAD = 16 * 1024;
constexpr uint64_t TICK_NS = 10'000'000; // 10 ms / 480 frames at 48 kHz
constexpr uint32_t TICK_BUDGET = 1000;   // STATUS every second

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

static std::string log_prefix()
{
	return std::string("[obs-music-manager] ");
}

template<typename... Args> static void plugin_log(int level, const char *fmt, Args... args)
{
	char buf[1024];
	std::snprintf(buf, sizeof(buf), fmt, args...);
	blog(level, "[obs-music-manager] %s", buf);
}

static void put_u8(std::vector<uint8_t> &out, uint8_t v)
{
	out.push_back(v);
}
static void put_u16(std::vector<uint8_t> &out, uint16_t v)
{
	out.push_back(static_cast<uint8_t>(v & 0xff));
	out.push_back(static_cast<uint8_t>((v >> 8) & 0xff));
}
static void put_u32(std::vector<uint8_t> &out, uint32_t v)
{
	for (int i = 0; i < 4; ++i)
		out.push_back(static_cast<uint8_t>((v >> (8 * i)) & 0xff));
}
static void put_u64(std::vector<uint8_t> &out, uint64_t v)
{
	for (int i = 0; i < 8; ++i)
		out.push_back(static_cast<uint8_t>((v >> (8 * i)) & 0xff));
}

static bool get_u8(const std::vector<uint8_t> &in, size_t &off, uint8_t &v)
{
	if (off + 1 > in.size())
		return false;
	v = in[off++];
	return true;
}
static bool get_u16(const std::vector<uint8_t> &in, size_t &off, uint16_t &v)
{
	if (off + 2 > in.size())
		return false;
	v = static_cast<uint16_t>(in[off]) | (static_cast<uint16_t>(in[off + 1]) << 8);
	off += 2;
	return true;
}
static bool get_u32(const std::vector<uint8_t> &in, size_t &off, uint32_t &v)
{
	if (off + 4 > in.size())
		return false;
	v = 0;
	for (int i = 0; i < 4; ++i)
		v |= static_cast<uint32_t>(in[off + i]) << (8 * i);
	off += 4;
	return true;
}
static bool get_u64(const std::vector<uint8_t> &in, size_t &off, uint64_t &v)
{
	if (off + 8 > in.size())
		return false;
	v = 0;
	for (int i = 0; i < 8; ++i)
		v |= static_cast<uint64_t>(in[off + i]) << (8 * i);
	off += 8;
	return true;
}

static bool await_io(HANDLE h, HANDLE event, HANDLE stop_event, DWORD timeout_ms,
		     OVERLAPPED &ov, DWORD &transferred)
{
	HANDLE waits[2] = {event, stop_event ? stop_event : event};
	const DWORD count = stop_event ? 2 : 1;
	const DWORD wr = WaitForMultipleObjects(count, waits, FALSE, timeout_ms);
	if (wr == WAIT_OBJECT_0) {
		return GetOverlappedResult(h, &ov, &transferred, FALSE) != FALSE;
	}
	CancelIoEx(h, &ov);
	DWORD dummy = 0;
	GetOverlappedResult(h, &ov, &dummy, TRUE);
	return false;
}

static bool write_exact_ov(HANDLE h, HANDLE event, OVERLAPPED &ov, HANDLE stop_event,
			   DWORD timeout_ms, const uint8_t *data, size_t len)
{
	size_t sent = 0;
	while (sent < len) {
		std::memset(&ov, 0, sizeof(ov));
		ov.hEvent = event;
		ResetEvent(event);
		DWORD n = 0;
		const BOOL ok = WriteFile(h, data + sent, static_cast<DWORD>(len - sent), &n, &ov);
		if (!ok) {
			const DWORD err = GetLastError();
			if (err != ERROR_IO_PENDING)
				return false;
			if (!await_io(h, event, stop_event, timeout_ms, ov, n))
				return false;
		}
		if (n == 0)
			return false;
		sent += n;
	}
	return true;
}

static bool read_exact_ov(HANDLE h, HANDLE event, OVERLAPPED &ov, HANDLE stop_event,
			  uint8_t *data, size_t len)
{
	size_t got = 0;
	while (got < len) {
		std::memset(&ov, 0, sizeof(ov));
		ov.hEvent = event;
		ResetEvent(event);
		DWORD n = 0;
		const BOOL ok = ReadFile(h, data + got, static_cast<DWORD>(len - got), &n, &ov);
		if (!ok) {
			const DWORD err = GetLastError();
			if (err != ERROR_IO_PENDING)
				return false;
			if (!await_io(h, event, stop_event, INFINITE, ov, n))
				return false;
		}
		if (n == 0)
			return false;
		got += n;
	}
	return true;
}

static std::vector<uint8_t> frame_bytes(uint16_t kind, const std::vector<uint8_t> &payload)
{
	std::vector<uint8_t> out;
	out.reserve(12 + payload.size());
	out.push_back('O');
	out.push_back('M');
	out.push_back('M');
	out.push_back('A');
	out.push_back(static_cast<uint8_t>(PROTOCOL_VERSION & 0xff));
	out.push_back(static_cast<uint8_t>((PROTOCOL_VERSION >> 8) & 0xff));
	out.push_back(static_cast<uint8_t>(kind & 0xff));
	out.push_back(static_cast<uint8_t>((kind >> 8) & 0xff));
	const uint32_t len = static_cast<uint32_t>(payload.size());
	for (int i = 0; i < 4; ++i)
		out.push_back(static_cast<uint8_t>((len >> (8 * i)) & 0xff));
	out.insert(out.end(), payload.begin(), payload.end());
	return out;
}

struct PipeConn {
	HANDLE h = INVALID_HANDLE_VALUE;
	HANDLE read_event = nullptr;
	HANDLE write_event = nullptr;
	OVERLAPPED read_ov = {};
	OVERLAPPED write_ov = {};
	std::mutex write_mu;
	bool closed = false;

	explicit PipeConn(HANDLE handle) : h(handle)
	{
		read_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
		write_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	}

	~PipeConn()
	{
		close();
		if (read_event)
			CloseHandle(read_event);
		if (write_event)
			CloseHandle(write_event);
	}

	bool valid() const
	{
		return h != INVALID_HANDLE_VALUE && read_event && write_event;
	}

	bool write(uint16_t kind, const std::vector<uint8_t> &payload, HANDLE stop_event)
	{
		if (payload.size() > MAX_PAYLOAD)
			return false;
		const std::vector<uint8_t> bytes = frame_bytes(kind, payload);
		std::lock_guard<std::mutex> lock(write_mu);
		if (closed || !valid())
			return false;
		return write_exact_ov(h, write_event, write_ov, stop_event, 200, bytes.data(),
				      bytes.size());
	}

	bool read(uint16_t &kind, std::vector<uint8_t> &payload, HANDLE stop_event)
	{
		uint8_t hdr[12];
		if (!valid() || !read_exact_ov(h, read_event, read_ov, stop_event, hdr, sizeof(hdr)))
			return false;
		if (std::memcmp(hdr, "OMMA", 4) != 0)
			return false;
		const uint16_t proto = static_cast<uint16_t>(hdr[4]) |
				       (static_cast<uint16_t>(hdr[5]) << 8);
		if (proto != PROTOCOL_VERSION)
			return false;
		kind = static_cast<uint16_t>(hdr[6]) | (static_cast<uint16_t>(hdr[7]) << 8);
		uint32_t len = 0;
		for (int i = 0; i < 4; ++i)
			len |= static_cast<uint32_t>(hdr[8 + i]) << (8 * i);
		if (len > MAX_PAYLOAD)
			return false;
		payload.resize(len);
		return len == 0 ||
		       read_exact_ov(h, read_event, read_ov, stop_event, payload.data(), len);
	}

	void close()
	{
		std::lock_guard<std::mutex> lock(write_mu);
		if (closed)
			return;
		closed = true;
		if (h != INVALID_HANDLE_VALUE) {
			CancelIoEx(h, nullptr);
			CloseHandle(h);
			h = INVALID_HANDLE_VALUE;
		}
	}
};

struct SourceData {
	obs_source_t *source = nullptr;
	HANDLE stop_event = nullptr;
	std::thread receiver;
	std::thread playout;

	std::mutex conn_mu;
	std::shared_ptr<PipeConn> conn;
	uint64_t connection_epoch = 0;

	std::mutex ring_mu;
	float ring[RING_PACKETS][PACKET_FRAMES * CHANNELS] = {};
	int ring_head = 0;
	int ring_count = 0;
	bool prefill = false;

	std::atomic<bool> app_hello{false};
	std::atomic<bool> streaming{false};
	std::atomic<uint8_t> state_route{0};
	std::atomic<uint32_t> underruns{0};
	std::atomic<uint32_t> overflows{0};
	std::atomic<uint32_t> frames_emitted{0};
	std::atomic<bool> first_audio_logged{false};
	std::atomic<bool> first_output_logged{false};
	std::atomic<uint64_t> ping_nonce{0};
	std::atomic<bool> ping_pending{false};

	std::mutex status_mu;
	std::string app_version;
	std::string app_obs_version;
	std::string last_error;
	std::atomic<bool> was_connected{false};

	// Playout-thread-owned planar output buffers.
	float left[PACKET_FRAMES] = {};
	float right[PACKET_FRAMES] = {};
};

static std::string version_string()
{
	return PLUGIN_VERSION;
}

static std::shared_ptr<PipeConn> current_conn(SourceData *d, uint64_t *epoch = nullptr)
{
	std::lock_guard<std::mutex> lock(d->conn_mu);
	if (epoch)
		*epoch = d->connection_epoch;
	return d->conn;
}

static void reset_ring(SourceData *d)
{
	std::lock_guard<std::mutex> lock(d->ring_mu);
	d->ring_head = 0;
	d->ring_count = 0;
	d->prefill = false;
}

static void push_audio(SourceData *d, const std::vector<uint8_t> &payload)
{
	size_t off = 0;
	uint64_t seq = 0, sample_pos = 0;
	uint16_t frames = 0, flags = 0;
	if (!get_u64(payload, off, seq) || !get_u64(payload, off, sample_pos) ||
	    !get_u16(payload, off, frames) || !get_u16(payload, off, flags))
		return;
	(void)seq;
	(void)sample_pos;
	(void)flags;
	if (frames != PACKET_FRAMES)
		return;
	const size_t need = static_cast<size_t>(frames) * CHANNELS * sizeof(float);
	if (off + need > payload.size())
		return;
	float samples[PACKET_FRAMES * CHANNELS];
	std::memcpy(samples, payload.data() + off, need);
	for (float &s : samples) {
		if (!std::isfinite(s))
			s = 0.0f;
	}
	std::lock_guard<std::mutex> lock(d->ring_mu);
	if (d->ring_count >= RING_PACKETS) {
		// Drop oldest, keep latest.
		d->ring_head = (d->ring_head + 1) % RING_PACKETS;
		--d->ring_count;
		d->overflows.fetch_add(1, std::memory_order_relaxed);
	}
	int tail = (d->ring_head + d->ring_count) % RING_PACKETS;
	std::memcpy(d->ring[tail], samples, need);
	++d->ring_count;
	if (!d->first_audio_logged.exchange(true)) {
		float peak = 0.0f;
		for (float s : samples)
			peak = std::max(peak, std::fabs(s));
		plugin_log(LOG_INFO, "first AUDIO packet received (seq %llu, %u frames, peak %.4f)",
			   static_cast<unsigned long long>(seq),
			   static_cast<unsigned>(frames), peak);
	}
}

static void note_error(SourceData *d, std::string message)
{
	{
		std::lock_guard<std::mutex> lock(d->status_mu);
		d->last_error = message;
	}
	plugin_log(LOG_WARNING, "%s", message.c_str());
}

static bool parse_hello(const std::vector<uint8_t> &payload, uint8_t expected_role,
			std::string &version_out, std::string &obs_out, std::string &why)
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
	if (sample_rate != SAMPLE_RATE || channels != CHANNELS || format != SAMPLE_FORMAT_F32_INTERLEAVED ||
	    packet_frames != PACKET_FRAMES) {
		why = "unsupported audio format (need 48000 Hz stereo f32 interleaved, 480-frame packets)";
		return false;
	}
	if (off + version_len > payload.size()) {
		why = "malformed HELLO version";
		return false;
	}
	version_out.assign(reinterpret_cast<const char *>(payload.data() + off), version_len);
	off += version_len;
	if (!get_u8(payload, off, obs_len) || off + obs_len > payload.size()) {
		why = "malformed HELLO obs version";
		return false;
	}
	obs_out.assign(reinterpret_cast<const char *>(payload.data() + off), obs_len);
	return true;
}

static std::vector<uint8_t> build_hello(uint8_t role, const std::string &version,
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
	uint8_t vlen = static_cast<uint8_t>(std::min<size_t>(version.size(), 255));
	put_u8(p, vlen);
	p.insert(p.end(), version.begin(), version.begin() + vlen);
	uint8_t olen = static_cast<uint8_t>(std::min<size_t>(obs_version.size(), 255));
	put_u8(p, olen);
	p.insert(p.end(), obs_version.begin(), obs_version.begin() + olen);
	return p;
}

static void receiver_thread(SourceData *d)
{
	bool first_attempt = true;
	while (WaitForSingleObject(d->stop_event, 0) != WAIT_OBJECT_0) {
		HANDLE h = CreateFileW(PIPE_NAME_W, GENERIC_READ | GENERIC_WRITE, 0, nullptr,
				       OPEN_EXISTING, FILE_FLAG_OVERLAPPED, nullptr);
		if (h == INVALID_HANDLE_VALUE) {
			DWORD wait_ms = first_attempt ? 500 : 1000;
			first_attempt = false;
			if (WaitForSingleObject(d->stop_event, wait_ms) == WAIT_OBJECT_0)
				break;
			continue;
		}
		first_attempt = false;

		auto conn = std::make_shared<PipeConn>(h);
		if (!conn->valid()) {
			plugin_log(LOG_WARNING, "could not create pipe I/O events");
			conn->close();
			if (WaitForSingleObject(d->stop_event, 1000) == WAIT_OBJECT_0)
				break;
			continue;
		}
		{
			std::lock_guard<std::mutex> lock(d->conn_mu);
			d->conn = conn;
			++d->connection_epoch;
		}
		d->app_hello.store(false);
		d->streaming.store(false);
		d->state_route.store(0);
		reset_ring(d);
		{
			std::lock_guard<std::mutex> lock(d->status_mu);
			d->app_version.clear();
			d->app_obs_version.clear();
			d->last_error.clear();
		}
		plugin_log(LOG_INFO, "connected to app on %s (plugin %s, protocol %u)", PIPE_NAME,
			   PLUGIN_VERSION, PROTOCOL_VERSION);

		bool hello_seen = false;
		std::string close_reason;
		while (WaitForSingleObject(d->stop_event, 0) != WAIT_OBJECT_0) {
			uint16_t kind = 0;
			std::vector<uint8_t> payload;
			if (!conn->read(kind, payload, d->stop_event)) {
				close_reason = "pipe closed or read error";
				break;
			}
			if (kind == KIND_HELLO) {
				std::string version, obs_version, why;
				if (!parse_hello(payload, 0, version, obs_version, why)) {
					note_error(d, "HELLO rejected: " + why);
					close_reason = why;
					break;
				}
				{
					std::lock_guard<std::mutex> lock(d->status_mu);
					d->app_version = version;
					d->app_obs_version = obs_version;
				}
				hello_seen = true;
				d->app_hello.store(true);
				plugin_log(LOG_INFO, "handshake ok: app version %s",
					   version.empty() ? "(unknown)" : version.c_str());
				continue;
			}
			if (!hello_seen) {
				note_error(d, "first app frame was not HELLO");
				close_reason = "missing HELLO";
				break;
			}
			switch (kind) {
			case KIND_ERROR: {
				std::string msg(reinterpret_cast<const char *>(payload.data()),
						payload.size());
				if (msg.size() > 300)
					msg.resize(300);
				note_error(d, "app error: " + msg);
				close_reason = "app error";
				break;
			}
			case KIND_STATE: {
				size_t off = 0;
				uint8_t streaming = 0, route = 0;
				uint16_t reserved = 0;
				if (!get_u8(payload, off, streaming) || !get_u8(payload, off, route) ||
				    !get_u16(payload, off, reserved)) {
					note_error(d, "malformed STATE frame");
					close_reason = "malformed STATE";
					break;
				}
				d->state_route.store(route);
				const bool was_streaming = d->streaming.exchange(streaming != 0 && route == 1);
				if (was_streaming != d->streaming.load()) {
					plugin_log(LOG_INFO, "app state: streaming=%s route=%u%s",
						   d->streaming.load() ? "yes" : "no", route,
						   route == 0 ? " (cable route)" : "");
				}
				{
					std::lock_guard<std::mutex> lock(d->ring_mu);
					if (!d->streaming.load())
						d->prefill = false;
				}
				break;
			}
			case KIND_AUDIO:
				push_audio(d, payload);
				break;
			case KIND_PING: {
				size_t off = 0;
				uint64_t nonce = 0;
				if (get_u64(payload, off, nonce)) {
					d->ping_nonce.store(nonce);
					d->ping_pending.store(true);
				}
				break;
			}
			case KIND_CREDIT:
			case KIND_STATUS:
			case KIND_PONG:
				// Not sent by the app in protocol v1; ignore.
				break;
			default:
				note_error(d, "unknown frame kind " + std::to_string(kind));
				close_reason = "unknown frame kind";
				break;
			}
			if (!close_reason.empty())
				break;
		}

		if (close_reason != "pipe closed or read error" && !close_reason.empty())
			plugin_log(LOG_WARNING, "disconnected: %s", close_reason.c_str());
		else
			plugin_log(LOG_INFO, "disconnected from app");

		d->app_hello.store(false);
		d->streaming.store(false);
		{
			std::lock_guard<std::mutex> lock(d->conn_mu);
			if (d->conn == conn)
				d->conn.reset();
		}
		conn->close();
		reset_ring(d);
		// Reconnect after 1 s; destroy wakes us via stop_event.
		if (WaitForSingleObject(d->stop_event, 1000) == WAIT_OBJECT_0)
			break;
	}
}

static void playout_thread(SourceData *d)
{
	const uint64_t base_ns = os_gettime_ns();
	uint64_t tick_count = 0;
	uint64_t next_tick = base_ns;
	uint64_t last_status_ns = base_ns;

	uint64_t hello_sent_epoch = 0;
	uint64_t credit_sent_epoch = 0;
	std::vector<uint8_t> hello_payload =
		build_hello(1, PLUGIN_VERSION, obs_get_version_string() ? obs_get_version_string() : "");

	while (WaitForSingleObject(d->stop_event, 0) != WAIT_OBJECT_0) {
		uint64_t now = os_gettime_ns();
		if (now < next_tick) {
			DWORD wait_ms = static_cast<DWORD>((next_tick - now) / 1'000'000ULL);
			if (wait_ms > 0) {
				if (WaitForSingleObject(d->stop_event, wait_ms) == WAIT_OBJECT_0)
					break;
			}
			// Fine-sleep the remaining sub-millisecond/next few microseconds.
			while (os_gettime_ns() < next_tick) {
				if (WaitForSingleObject(d->stop_event, 0) == WAIT_OBJECT_0)
					return;
				std::this_thread::sleep_for(std::chrono::microseconds(200));
			}
		}
		if (now > next_tick + 20'000'000ULL)
			next_tick = now; // resync after a stall; never burst catch-up

		uint64_t epoch = 0;
		auto conn = current_conn(d, &epoch);
		bool handshake = d->app_hello.load();

		// HELLO: playout thread is the sole writer.
		if (conn && handshake && hello_sent_epoch != epoch) {
			const bool ok = conn->write(KIND_HELLO, hello_payload, d->stop_event);
			plugin_log(ok ? LOG_INFO : LOG_WARNING, "plugin HELLO %s app (protocol %u, version %s)",
				   ok ? "sent to" : "failed to send to", PROTOCOL_VERSION, PLUGIN_VERSION);
			if (!ok)
				conn->close();
			hello_sent_epoch = epoch;
		}
		// Initial CREDIT(8) once the app HELLO validates.
		if (conn && handshake && credit_sent_epoch != epoch) {
			std::vector<uint8_t> credit;
			put_u16(credit, RING_PACKETS);
			if (conn->write(KIND_CREDIT, credit, d->stop_event)) {
				credit_sent_epoch = epoch;
			} else {
				conn->close();
			}
		}
		// PONG
		if (conn && d->ping_pending.exchange(false)) {
			std::vector<uint8_t> pong;
			put_u64(pong, d->ping_nonce.load());
			if (!conn->write(KIND_PONG, pong, d->stop_event))
				conn->close();
		}

		// Pull one packet or produce silence.
		bool have_packet = false;
		float samples[PACKET_FRAMES * CHANNELS] = {};
		const bool streaming = conn && handshake && d->streaming.load();
		if (streaming) {
			std::lock_guard<std::mutex> lock(d->ring_mu);
			if (!d->prefill) {
				if (d->ring_count >= 2)
					d->prefill = true;
			}
			if (d->prefill && d->ring_count > 0) {
				std::memcpy(samples, d->ring[d->ring_head], sizeof(samples));
				d->ring_head = (d->ring_head + 1) % RING_PACKETS;
				--d->ring_count;
				have_packet = true;
			} else if (d->prefill && d->ring_count == 0) {
				d->prefill = false;
				d->underruns.fetch_add(1, std::memory_order_relaxed);
			}
		}
		if (have_packet && conn) {
			std::vector<uint8_t> credit;
			put_u16(credit, 1);
			if (!conn->write(KIND_CREDIT, credit, d->stop_event))
				conn->close();
		}

		if (have_packet) {
			for (uint32_t i = 0; i < PACKET_FRAMES; ++i) {
				d->left[i] = samples[i * CHANNELS];
				d->right[i] = samples[i * CHANNELS + 1];
			}
			if (!d->first_output_logged.exchange(true)) {
				float peak = 0.0f;
				for (float s : samples)
					peak = std::max(peak, std::fabs(s));
				plugin_log(LOG_INFO, "first AUDIO packet output (tick %llu, peak %.4f)",
					   static_cast<unsigned long long>(tick_count), peak);
			}
		} else {
			std::memset(d->left, 0, sizeof(d->left));
			std::memset(d->right, 0, sizeof(d->right));
		}

		struct obs_source_audio audio = {};
		audio.data[0] = reinterpret_cast<const uint8_t *>(d->left);
		audio.data[1] = reinterpret_cast<const uint8_t *>(d->right);
		audio.frames = PACKET_FRAMES;
		audio.speakers = SPEAKERS_STEREO;
		audio.format = AUDIO_FORMAT_FLOAT_PLANAR;
		audio.samples_per_sec = SAMPLE_RATE;
		audio.timestamp = base_ns + tick_count * TICK_NS;
		obs_source_output_audio(d->source, &audio);
		d->frames_emitted.fetch_add(PACKET_FRAMES, std::memory_order_relaxed);

		++tick_count;
		next_tick += TICK_NS;

		// STATUS ~1 Hz and on connection changes.
		now = os_gettime_ns();
		if (conn && now - last_status_ns >= 1'000'000'000ULL) {
			last_status_ns = now;
			uint16_t buffered = 0;
			{
				std::lock_guard<std::mutex> lock(d->ring_mu);
				buffered = static_cast<uint16_t>(d->ring_count);
			}
			std::vector<uint8_t> status;
			put_u16(status, buffered);
			put_u16(status, RING_PACKETS);
			put_u32(status, d->underruns.load());
			put_u32(status, d->overflows.load());
			put_u32(status, 0);
			if (!conn->write(KIND_STATUS, status, d->stop_event))
				conn->close();
		}
	}
}

// ---------------------------------------------------------------------------
// OBS source callbacks
// ---------------------------------------------------------------------------

static const char *source_get_name(void *)
{
	return "Obs Music Manager (Direct)";
}

static void *source_create(obs_data_t *, obs_source_t *source)
{
	auto *d = new SourceData();
	d->source = source;
	d->stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	if (!d->stop_event) {
		plugin_log(LOG_ERROR, "CreateEvent failed; source unavailable");
		delete d;
		return nullptr;
	}
	d->receiver = std::thread(receiver_thread, d);
	d->playout = std::thread(playout_thread, d);
	plugin_log(LOG_INFO, "source created (plugin %s, protocol %u)", PLUGIN_VERSION,
		   PROTOCOL_VERSION);
	return d;
}

static void source_destroy(void *data)
{
	auto *d = static_cast<SourceData *>(data);
	if (!d)
		return;
	if (d->stop_event)
		SetEvent(d->stop_event);
	{
		auto conn = current_conn(d);
		if (conn)
			conn->close();
	}
	if (d->receiver.joinable())
		d->receiver.join();
	if (d->playout.joinable())
		d->playout.join();
	if (d->stop_event)
		CloseHandle(d->stop_event);
	delete d;
}

static void source_get_defaults(obs_data_t *)
{
}

static void source_update(void *, obs_data_t *)
{
}

static obs_properties_t *source_get_properties(void *data)
{
	auto *d = static_cast<SourceData *>(data);
	obs_properties_t *props = obs_properties_create();

	std::string info;
	info += "Obs Music Manager (Direct)\n";
	info += "Plugin: " + version_string() + "  |  Protocol: " + std::to_string(PROTOCOL_VERSION) +
		"\n";
	info += "Pipe: " + std::string(PIPE_NAME) + "\n";
	if (d) {
		auto conn = current_conn(d);
		bool connected = conn && d->app_hello.load();
		info += connected ? "Status: Connected to Obs Music Manager\n" :
				    "Status: Waiting for Obs Music Manager\n";
		if (connected) {
			std::lock_guard<std::mutex> lock(d->status_mu);
			info += "App: " +
				(d->app_version.empty() ? std::string("(unknown)") : d->app_version) +
				"\n";
			if (!d->app_obs_version.empty())
				info += "App OBS: " + d->app_obs_version + "\n";
		} else {
			std::string err;
			{
				std::lock_guard<std::mutex> lock(d->status_mu);
				err = d->last_error;
			}
			if (!err.empty())
				info += "Last error: " + err + "\n";
		}
		int buffered = 0;
		{
			std::lock_guard<std::mutex> lock(d->ring_mu);
			buffered = d->ring_count;
		}
		info += "Streaming: " + std::string(d->streaming.load() ? "yes" : "no") +
			std::string("  |  Buffered: ") + std::to_string(buffered) + "/" +
			std::to_string(RING_PACKETS) + "\n";
		info += "Underruns: " + std::to_string(d->underruns.load()) +
			"  |  Overflows: " + std::to_string(d->overflows.load()) + "\n";
	} else {
		info += "Status: source data unavailable\n";
	}
	char *text = bstrdup(info.c_str());
	obs_properties_add_text(props, "info", text, OBS_TEXT_INFO);
	bfree(text);
	return props;
}

struct obs_source_info omm_source_info;

static void init_source_info()
{
	std::memset(&omm_source_info, 0, sizeof(omm_source_info));
	omm_source_info.id = "obs_music_manager_source";
	omm_source_info.type = OBS_SOURCE_TYPE_INPUT;
	omm_source_info.output_flags = OBS_SOURCE_AUDIO;
	omm_source_info.get_name = source_get_name;
	omm_source_info.create = source_create;
	omm_source_info.destroy = source_destroy;
	omm_source_info.get_defaults = source_get_defaults;
	omm_source_info.get_properties = source_get_properties;
	omm_source_info.update = source_update;
}

} // namespace

OBS_DECLARE_MODULE()

bool obs_module_load(void)
{
	timeBeginPeriod(1);
	init_source_info();
	obs_register_source(&omm_source_info);
	const char *obs_ver = obs_get_version_string();
	plugin_log(LOG_INFO, "loaded plugin %s (protocol %u, libobs API %u) into OBS %s; source id %s",
		   PLUGIN_VERSION, PROTOCOL_VERSION, LIBOBS_API_VER,
		   obs_ver ? obs_ver : "(unknown)", omm_source_info.id);
	return true;
}

void obs_module_unload(void)
{
	plugin_log(LOG_INFO, "unloading plugin %s", PLUGIN_VERSION);
	timeEndPeriod(1);
}
