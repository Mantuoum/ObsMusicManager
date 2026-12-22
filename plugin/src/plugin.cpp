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

#include "playout.h"
#include "protocol.h"
#include "ring.h"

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

#ifndef CREATE_WAITABLE_TIMER_HIGH_RESOLUTION
#define CREATE_WAITABLE_TIMER_HIGH_RESOLUTION 0x00000002
#endif

namespace {

constexpr const char *PLUGIN_VERSION = "0.1.0";
constexpr uint16_t PROTOCOL_VERSION = omm::PROTOCOL_VERSION;
constexpr const char *PIPE_NAME = "\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr const wchar_t *PIPE_NAME_W = L"\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr uint32_t SAMPLE_RATE = omm::SAMPLE_RATE;
constexpr uint16_t PACKET_FRAMES = omm::PACKET_FRAMES;
constexpr uint8_t CHANNELS = omm::CHANNELS;
constexpr uint16_t RING_PACKETS = omm::RING_PACKETS;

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

// Cancels and drains one overlapped operation. On stop/cancel/timeout the
// specific operation is canceled and GetOverlappedResult(..., TRUE) waits for
// it to complete before this returns, so no I/O is left pending on `ov`.
static bool await_io(HANDLE h, HANDLE event, HANDLE stop_event, HANDLE cancel_event,
		     DWORD timeout_ms, OVERLAPPED &ov, DWORD &transferred)
{
	HANDLE waits[3];
	DWORD count = 0;
	waits[count++] = event;
	if (stop_event)
		waits[count++] = stop_event;
	if (cancel_event)
		waits[count++] = cancel_event;
	const DWORD wr = WaitForMultipleObjects(count, waits, FALSE, timeout_ms);
	if (wr == WAIT_OBJECT_0)
		return GetOverlappedResult(h, &ov, &transferred, FALSE) != FALSE;
	CancelIoEx(h, &ov);
	DWORD dummy = 0;
	GetOverlappedResult(h, &ov, &dummy, TRUE);
	return false;
}

static bool write_exact_ov(HANDLE h, HANDLE event, OVERLAPPED &ov, HANDLE stop_event,
			   HANDLE cancel_event, DWORD timeout_ms, const uint8_t *data,
			   size_t len)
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
			if (!await_io(h, event, stop_event, cancel_event, timeout_ms, ov, n))
				return false;
		}
		if (n == 0)
			return false;
		sent += n;
	}
	return true;
}

static bool read_exact_ov(HANDLE h, HANDLE event, OVERLAPPED &ov, HANDLE stop_event,
			  HANDLE cancel_event, uint8_t *data, size_t len)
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
			if (!await_io(h, event, stop_event, cancel_event, INFINITE, ov, n))
				return false;
		}
		if (n == 0)
			return false;
		got += n;
	}
	return true;
}

// One named-pipe connection epoch. The handle is owned solely by this object
// and is closed only in the destructor, which runs after every thread has
// dropped its shared_ptr (so no overlapped I/O can still be pending). Writer
// failures and teardown call cancel(): it marks the connection broken, wakes
// waiters through cancel_event and cancels pending I/O via CancelIoEx without
// closing the handle.
struct PipeConn {
	HANDLE h = INVALID_HANDLE_VALUE;
	HANDLE read_event = nullptr;
	HANDLE write_event = nullptr;
	HANDLE cancel_event = nullptr;
	OVERLAPPED read_ov = {};
	OVERLAPPED write_ov = {};
	std::mutex write_mu;
	std::atomic<bool> cancelled{false};

	explicit PipeConn(HANDLE handle) : h(handle)
	{
		read_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
		write_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
		cancel_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	}

	~PipeConn()
	{
		// Last reference is gone: both threads are done with this connection,
		// so it is safe to cancel any leftover I/O (defensive) and close.
		if (h != INVALID_HANDLE_VALUE) {
			CancelIoEx(h, nullptr);
			CloseHandle(h);
		}
		if (read_event)
			CloseHandle(read_event);
		if (write_event)
			CloseHandle(write_event);
		if (cancel_event)
			CloseHandle(cancel_event);
	}

	bool valid() const
	{
		return h != INVALID_HANDLE_VALUE && read_event && write_event && cancel_event;
	}

	void cancel()
	{
		cancelled.store(true);
		if (cancel_event)
			SetEvent(cancel_event);
		if (h != INVALID_HANDLE_VALUE)
			CancelIoEx(h, nullptr);
	}

	bool write(uint16_t kind, const std::vector<uint8_t> &payload, HANDLE stop_event)
	{
		std::vector<uint8_t> bytes;
		if (!omm::encode_frame(kind, payload, bytes))
			return false;
		std::lock_guard<std::mutex> lock(write_mu);
		if (cancelled.load() || !valid())
			return false;
		if (!write_exact_ov(h, write_event, write_ov, stop_event, cancel_event, 200,
				    bytes.data(), bytes.size())) {
			// Mark broken and wake the receiver's pending read; do not close
			// the handle here (another thread may be inside ReadFile).
			cancelled.store(true);
			if (cancel_event)
				SetEvent(cancel_event);
			if (h != INVALID_HANDLE_VALUE)
				CancelIoEx(h, nullptr);
			return false;
		}
		return true;
	}

	bool read(uint16_t &kind, std::vector<uint8_t> &payload, HANDLE stop_event,
		  std::string *why = nullptr)
	{
		if (cancelled.load() || !valid())
			return false;
		uint8_t hdr[omm::FRAME_HEADER_BYTES];
		if (!read_exact_ov(h, read_event, read_ov, stop_event, cancel_event, hdr,
				   sizeof(hdr)))
			return false;
		omm::FrameHeader fh;
		omm::DecodeError err = omm::DecodeError::None;
		if (!omm::decode_header(hdr, sizeof(hdr), fh, &err)) {
			if (why)
				*why = omm::decode_error_text(err);
			return false;
		}
		payload.resize(fh.length);
		if (fh.length != 0 &&
		    !read_exact_ov(h, read_event, read_ov, stop_event, cancel_event,
				   payload.data(), fh.length))
			return false;
		kind = fh.kind;
		return true;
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
	omm::PacketRing ring;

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
	d->ring.reset();
}

static void push_audio(SourceData *d, const std::vector<uint8_t> &payload)
{
	omm::AudioPacket packet;
	if (!omm::parse_audio(payload, packet))
		return;
	bool overflowed = false;
	{
		std::lock_guard<std::mutex> lock(d->ring_mu);
		overflowed = d->ring.push(packet.samples);
	}
	if (overflowed)
		d->overflows.fetch_add(1, std::memory_order_relaxed);
	if (!d->first_audio_logged.exchange(true)) {
		float peak = 0.0f;
		for (float s : packet.samples)
			peak = std::max(peak, std::fabs(s));
		plugin_log(LOG_INFO, "first AUDIO packet received (seq %llu, %u frames, peak %.4f)",
			   static_cast<unsigned long long>(packet.seq),
			   static_cast<unsigned>(packet.frames), peak);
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

static void receiver_thread(SourceData *d)
{
	bool first_attempt = true;
	while (WaitForSingleObject(d->stop_event, 0) != WAIT_OBJECT_0) {
		HANDLE h = CreateFileW(PIPE_NAME_W, GENERIC_READ | GENERIC_WRITE, 0, nullptr,
				       OPEN_EXISTING, FILE_FLAG_OVERLAPPED, nullptr);
		if (h == INVALID_HANDLE_VALUE) {
			const DWORD wait_ms = first_attempt ? 500 : 1000;
			first_attempt = false;
			if (WaitForSingleObject(d->stop_event, wait_ms) == WAIT_OBJECT_0)
				break;
			continue;
		}
		first_attempt = false;

		auto conn = std::make_shared<PipeConn>(h);
		if (!conn->valid()) {
			plugin_log(LOG_WARNING, "could not create pipe I/O events");
			conn.reset();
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
			std::string read_why;
			if (!conn->read(kind, payload, d->stop_event, &read_why)) {
				close_reason = read_why;
				break;
			}
			if (kind == omm::KIND_HELLO) {
				omm::HelloInfo hello;
				std::string why;
				if (!omm::parse_hello(payload, omm::ROLE_APP, hello, why)) {
					note_error(d, "HELLO rejected: " + why);
					close_reason = why;
					break;
				}
				{
					std::lock_guard<std::mutex> lock(d->status_mu);
					d->app_version = hello.version;
					d->app_obs_version = hello.obs_version;
				}
				hello_seen = true;
				d->app_hello.store(true);
				plugin_log(LOG_INFO, "handshake ok: app version %s",
					   hello.version.empty() ? "(unknown)" :
								   hello.version.c_str());
				continue;
			}
			if (!hello_seen) {
				note_error(d, "first app frame was not HELLO");
				close_reason = "missing HELLO";
				break;
			}
			switch (kind) {
			case omm::KIND_ERROR: {
				std::string msg(reinterpret_cast<const char *>(payload.data()),
						payload.size());
				if (msg.size() > 300)
					msg.resize(300);
				note_error(d, "app error: " + msg);
				close_reason = "app error";
				break;
			}
			case omm::KIND_STATE: {
				omm::StateInfo state;
				if (!omm::parse_state(payload, state)) {
					note_error(d, "malformed STATE frame");
					close_reason = "malformed STATE";
					break;
				}
				d->state_route.store(state.route);
				const bool was_streaming = d->streaming.exchange(state.streaming);
				if (was_streaming != state.streaming) {
					plugin_log(LOG_INFO,
						   "app state: streaming=%s route=%u%s",
						   state.streaming ? "yes" : "no", state.route,
						   state.route == omm::ROUTE_CABLE ?
							   " (cable route)" :
							   "");
				}
				{
					std::lock_guard<std::mutex> lock(d->ring_mu);
					d->ring.set_streaming(state.streaming);
				}
				break;
			}
			case omm::KIND_AUDIO:
				push_audio(d, payload);
				break;
			case omm::KIND_PING: {
				uint64_t nonce = 0;
				if (omm::parse_nonce(payload, nonce)) {
					d->ping_nonce.store(nonce);
					d->ping_pending.store(true);
				}
				break;
			}
			case omm::KIND_CREDIT:
			case omm::KIND_STATUS:
			case omm::KIND_PONG:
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

		if (close_reason.empty() || close_reason == "pipe closed or read error")
			plugin_log(LOG_INFO, "disconnected from app");
		else
			plugin_log(LOG_WARNING, "disconnected: %s", close_reason.c_str());

		d->app_hello.store(false);
		d->streaming.store(false);
		// Wake the playout writer and make sure no write outlives this epoch.
		// The handle stays open until the last shared_ptr (receiver or playout)
		// releases it, so it is never closed with I/O still pending.
		conn->cancel();
		{
			std::lock_guard<std::mutex> lock(d->conn_mu);
			if (d->conn == conn)
				d->conn.reset();
		}
		conn.reset();
		reset_ring(d);
		// Reconnect after 1 s; destroy wakes us via stop_event.
		if (WaitForSingleObject(d->stop_event, 1000) == WAIT_OBJECT_0)
			break;
	}
}

// Waits until target_ns or stop_event. Uses a high-resolution waitable timer on
// Windows 10 1803+ (same stop latency as a stop-event wait, sub-ms tick jitter,
// no busy-wait). A coarse sleep fallback is kept only for systems where the
// waitable timer cannot be created.
static bool wait_until_tick(HANDLE stop_event, HANDLE timer, uint64_t target_ns)
{
	for (;;) {
		if (WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0)
			return false;
		const uint64_t now = os_gettime_ns();
		if (now >= target_ns)
			return true;
		const uint64_t remaining = target_ns - now;
		if (timer) {
			LARGE_INTEGER due;
			// Relative due time in 100 ns units (negative), rounded up so the
			// timer does not fire before the target tick.
			const uint64_t units = (remaining + 99) / 100;
			due.QuadPart = -static_cast<LONGLONG>(std::max<uint64_t>(units, 1));
			if (!SetWaitableTimer(timer, &due, 0, nullptr, nullptr, FALSE))
				return false;
			HANDLE waits[2] = {stop_event, timer};
			const DWORD wr = WaitForMultipleObjects(2, waits, FALSE, INFINITE);
			if (wr == WAIT_OBJECT_0 + 1)
				continue;
			return false;
		}
		const uint64_t wait_ms = remaining / 1'000'000ULL;
		if (wait_ms > 0) {
			const DWORD ms = static_cast<DWORD>(
				std::min<uint64_t>(wait_ms, 0x7fffffffULL));
			if (WaitForSingleObject(stop_event, ms) == WAIT_OBJECT_0)
				return false;
		} else {
			// Coarse-timer fallback only: sleep the remaining sub-ms slice.
			std::this_thread::sleep_for(std::chrono::microseconds(200));
		}
	}
}

static void playout_thread(SourceData *d)
{
	const uint64_t base_ns = os_gettime_ns();
	omm::PlayoutClock clock(base_ns);
	uint64_t tick_count = 0;
	uint64_t last_status_ns = base_ns;

	uint64_t hello_sent_epoch = 0;
	uint64_t credit_sent_epoch = 0;
	const std::vector<uint8_t> hello_payload =
		omm::build_hello(omm::ROLE_PLUGIN, PLUGIN_VERSION,
				 obs_get_version_string() ? obs_get_version_string() : "");

	HANDLE timer = CreateWaitableTimerExW(nullptr, nullptr,
					      CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
					      TIMER_ALL_ACCESS);
	if (!timer)
		timer = CreateWaitableTimerExW(nullptr, nullptr, 0, TIMER_ALL_ACCESS);

	while (WaitForSingleObject(d->stop_event, 0) != WAIT_OBJECT_0) {
		if (!wait_until_tick(d->stop_event, timer, clock.target()))
			break;

		// Fresh clock read after the wait: timestamps follow a resynchronizable
		// 100 Hz grid and recover alignment after a stall instead of lagging.
		const uint64_t fresh_now = os_gettime_ns();
		const uint64_t timestamp = clock.aim(fresh_now);

		uint64_t epoch = 0;
		auto conn = current_conn(d, &epoch);
		const bool handshake = d->app_hello.load();

		// HELLO: playout thread is the sole writer.
		if (conn && handshake && hello_sent_epoch != epoch) {
			const bool ok = conn->write(omm::KIND_HELLO, hello_payload,
						    d->stop_event);
			plugin_log(ok ? LOG_INFO : LOG_WARNING,
				   "plugin HELLO %s app (protocol %u, version %s)",
				   ok ? "sent to" : "failed to send to", PROTOCOL_VERSION,
				   PLUGIN_VERSION);
			hello_sent_epoch = epoch;
			if (!ok) {
				conn->cancel();
				conn.reset();
			}
		}
		// Initial CREDIT(8) once the app HELLO validates.
		if (conn && handshake && credit_sent_epoch != epoch) {
			const std::vector<uint8_t> credit =
				omm::build_credit(RING_PACKETS);
			if (conn->write(omm::KIND_CREDIT, credit, d->stop_event)) {
				credit_sent_epoch = epoch;
			} else {
				conn->cancel();
				conn.reset();
			}
		}
		// PONG
		if (conn && d->ping_pending.exchange(false)) {
			const std::vector<uint8_t> pong =
				omm::build_nonce_frame(d->ping_nonce.load());
			if (!conn->write(omm::KIND_PONG, pong, d->stop_event)) {
				conn->cancel();
				conn.reset();
			}
		}

		// Pull one packet or produce silence.
		bool have_packet = false;
		float samples[PACKET_FRAMES * CHANNELS] = {};
		const bool streaming = conn && handshake && d->streaming.load();
		{
			std::lock_guard<std::mutex> lock(d->ring_mu);
			const omm::PacketRing::Tick tick = d->ring.tick(streaming, samples);
			if (tick == omm::PacketRing::Tick::Packet) {
				have_packet = true;
			} else if (tick == omm::PacketRing::Tick::Underrun) {
				d->underruns.fetch_add(1, std::memory_order_relaxed);
			}
		}
		if (have_packet && conn) {
			const std::vector<uint8_t> credit = omm::build_credit(1);
			if (!conn->write(omm::KIND_CREDIT, credit, d->stop_event)) {
				conn->cancel();
				conn.reset();
			}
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
		audio.timestamp = timestamp;
		obs_source_output_audio(d->source, &audio);
		d->frames_emitted.fetch_add(PACKET_FRAMES, std::memory_order_relaxed);

		++tick_count;

		// STATUS ~1 Hz and on connection changes.
		const uint64_t after_ns = os_gettime_ns();
		if (conn && after_ns - last_status_ns >= 1'000'000'000ULL) {
			last_status_ns = after_ns;
			omm::StatusInfo status;
			{
				std::lock_guard<std::mutex> lock(d->ring_mu);
				status.buffered = static_cast<uint16_t>(d->ring.buffered());
			}
			status.capacity = RING_PACKETS;
			status.underruns = d->underruns.load();
			status.overflows = d->overflows.load();
			status.reserved = 0;
			const std::vector<uint8_t> bytes = omm::build_status(status);
			if (!conn->write(omm::KIND_STATUS, bytes, d->stop_event)) {
				conn->cancel();
				conn.reset();
			}
		}
	}
	if (timer)
		CloseHandle(timer);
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
		// Wake pending pipe I/O without closing the handle; the handle closes
		// when the joined threads drop their shared_ptr references.
		auto conn = current_conn(d);
		if (conn)
			conn->cancel();
	}
	if (d->receiver.joinable())
		d->receiver.join();
	if (d->playout.joinable())
		d->playout.join();
	{
		std::lock_guard<std::mutex> lock(d->conn_mu);
		d->conn.reset();
	}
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
			buffered = d->ring.buffered();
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
