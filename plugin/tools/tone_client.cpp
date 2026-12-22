// Phase 0 test tone server for the Obs Music Manager OBS plugin.
//
// Creates the named pipe the plugin connects to, performs the protocol v1
// handshake (sends app HELLO first, then requires the plugin HELLO) and streams
// a 440 Hz stereo sine at 100 packets/s while a concurrent reader drains and
// validates the plugin's HELLO, CREDIT, STATUS, PONG and ERROR frames. A
// matching PONG for the app PING is required; missing or mismatched PONG fails
// with a non-zero exit. CREDIT frames drive simple flow control so the sender
// never overruns the plugin's outbound pipe buffer on long runs.
//
// Run it while OBS is open with an "Obs Music Manager (Direct)" source in the
// active scene; record or monitor that source in OBS to verify direct audio.
//
// Copyright (C) 2026 Obs Music Manager contributors
// SPDX-License-Identifier: GPL-2.0-or-later

#include <windows.h>
#include <timeapi.h>

#include "protocol.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

namespace {

constexpr wchar_t PIPE_NAME_W[] = L"\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr const char *PIPE_NAME = "\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr uint64_t PING_NONCE = 0x4F4D4D4150494E47ULL; // "OMMAPING"
// After the stream ends, wait this long for the plugin's PONG before stopping
// the reader (covers very short runs and slow plugin ticks).
constexpr auto PONG_WAIT = std::chrono::milliseconds(750);

struct ReaderState {
	std::mutex mu;
	std::condition_variable cv;
	bool hello_received = false;
	bool failed = false;
	std::string error;
	std::string plugin_version;
	std::string plugin_obs_version;
	uint64_t credits_total = 0;
	int64_t credits_available = 0;
	uint64_t credit_frames = 0;
	uint64_t status_count = 0;
	omm::StatusInfo last_status = {};
	uint64_t pong_count = 0;
	uint64_t last_pong_nonce = 0;
	bool pong_matched = false;
	uint64_t frames_received = 0;
};

void fail_state(ReaderState *st, const std::string &msg, HANDLE stop_event)
{
	{
		std::lock_guard<std::mutex> lk(st->mu);
		if (!st->failed) {
			st->failed = true;
			st->error = msg;
		}
	}
	st->cv.notify_all();
	SetEvent(stop_event);
}

// Cancels and drains one overlapped operation before returning false.
bool await_ov(HANDLE h, HANDLE ev, HANDLE stop_event, OVERLAPPED &ov, DWORD timeout_ms,
	      DWORD &n)
{
	HANDLE waits[2] = {ev, stop_event};
	const DWORD wr = WaitForMultipleObjects(2, waits, FALSE, timeout_ms);
	if (wr == WAIT_OBJECT_0)
		return GetOverlappedResult(h, &ov, &n, FALSE) != FALSE;
	CancelIoEx(h, &ov);
	DWORD dummy = 0;
	GetOverlappedResult(h, &ov, &dummy, TRUE);
	return false;
}

bool read_exact(HANDLE h, HANDLE ev, OVERLAPPED &ov, HANDLE stop_event, uint8_t *data,
		size_t len)
{
	size_t got = 0;
	while (got < len) {
		if (WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0)
			return false;
		std::memset(&ov, 0, sizeof(ov));
		ov.hEvent = ev;
		ResetEvent(ev);
		DWORD n = 0;
		const BOOL ok =
			ReadFile(h, data + got, static_cast<DWORD>(len - got), &n, &ov);
		if (!ok) {
			const DWORD err = GetLastError();
			if (err != ERROR_IO_PENDING)
				return false;
			if (!await_ov(h, ev, stop_event, ov, INFINITE, n))
				return false;
		}
		if (n == 0)
			return false;
		got += n;
	}
	return true;
}

bool write_exact(HANDLE h, HANDLE ev, OVERLAPPED &ov, HANDLE stop_event,
		 const uint8_t *data, size_t len)
{
	size_t sent = 0;
	while (sent < len) {
		if (WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0)
			return false;
		std::memset(&ov, 0, sizeof(ov));
		ov.hEvent = ev;
		ResetEvent(ev);
		DWORD n = 0;
		const BOOL ok =
			WriteFile(h, data + sent, static_cast<DWORD>(len - sent), &n, &ov);
		if (!ok) {
			const DWORD err = GetLastError();
			if (err != ERROR_IO_PENDING)
				return false;
			if (!await_ov(h, ev, stop_event, ov, 2000, n))
				return false;
		}
		if (n == 0)
			return false;
		sent += n;
	}
	return true;
}

bool write_frame(HANDLE h, HANDLE ev, OVERLAPPED &ov, HANDLE stop_event, uint16_t kind,
		 const std::vector<uint8_t> &payload)
{
	std::vector<uint8_t> bytes;
	if (!omm::encode_frame(kind, payload, bytes))
		return false;
	return write_exact(h, ev, ov, stop_event, bytes.data(), bytes.size());
}

bool read_frame(HANDLE h, HANDLE ev, OVERLAPPED &ov, HANDLE stop_event, uint16_t &kind,
		std::vector<uint8_t> &payload, std::string &why)
{
	uint8_t hdr[omm::FRAME_HEADER_BYTES];
	if (!read_exact(h, ev, ov, stop_event, hdr, sizeof(hdr))) {
		why = "read failed";
		return false;
	}
	omm::FrameHeader fh;
	omm::DecodeError err = omm::DecodeError::None;
	if (!omm::decode_header(hdr, sizeof(hdr), fh, &err)) {
		why = omm::decode_error_text(err);
		return false;
	}
	payload.resize(fh.length);
	if (fh.length != 0 &&
	    !read_exact(h, ev, ov, stop_event, payload.data(), fh.length)) {
		why = "read failed";
		return false;
	}
	kind = fh.kind;
	return true;
}

void reader_thread(HANDLE pipe, HANDLE read_event, HANDLE stop_event, ReaderState *st,
		   uint64_t expected_nonce)
{
	OVERLAPPED ov = {};
	for (;;) {
		if (WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0)
			return;
		uint16_t kind = 0;
		std::vector<uint8_t> payload;
		std::string why;
		if (!read_frame(pipe, read_event, ov, stop_event, kind, payload, why)) {
			if (WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0)
				return; // intentional shutdown
			fail_state(st, "plugin read failed: " + why, stop_event);
			return;
		}
		switch (kind) {
		case omm::KIND_HELLO: {
			omm::HelloInfo hello;
			std::string pwhy;
			if (!omm::parse_hello(payload, omm::ROLE_PLUGIN, hello, pwhy)) {
				fail_state(st, "invalid plugin HELLO: " + pwhy, stop_event);
				return;
			}
			{
				std::lock_guard<std::mutex> lk(st->mu);
				st->hello_received = true;
				st->plugin_version = hello.version;
				st->plugin_obs_version = hello.obs_version;
				++st->frames_received;
			}
			st->cv.notify_all();
			break;
		}
		case omm::KIND_CREDIT: {
			uint16_t credits = 0;
			if (!omm::parse_credit(payload, credits)) {
				fail_state(st, "malformed plugin CREDIT frame", stop_event);
				return;
			}
			{
				std::lock_guard<std::mutex> lk(st->mu);
				++st->credit_frames;
				st->credits_total += credits;
				st->credits_available += static_cast<int64_t>(credits);
				++st->frames_received;
			}
			st->cv.notify_all();
			break;
		}
		case omm::KIND_STATUS: {
			omm::StatusInfo status;
			if (!omm::parse_status(payload, status)) {
				fail_state(st, "malformed plugin STATUS frame", stop_event);
				return;
			}
			if (status.capacity != omm::RING_PACKETS ||
			    status.buffered > status.capacity) {
				fail_state(st,
					   "invalid plugin STATUS (buffered/capacity out of range)",
					   stop_event);
				return;
			}
			{
				std::lock_guard<std::mutex> lk(st->mu);
				++st->status_count;
				st->last_status = status;
				++st->frames_received;
			}
			break;
		}
		case omm::KIND_PONG: {
			uint64_t nonce = 0;
			if (!omm::parse_nonce(payload, nonce)) {
				fail_state(st, "malformed plugin PONG frame", stop_event);
				return;
			}
			{
				std::lock_guard<std::mutex> lk(st->mu);
				++st->pong_count;
				st->last_pong_nonce = nonce;
				if (nonce == expected_nonce)
					st->pong_matched = true;
				++st->frames_received;
			}
			st->cv.notify_all();
			break;
		}
		case omm::KIND_ERROR: {
			std::string msg(reinterpret_cast<const char *>(payload.data()),
					payload.size());
			fail_state(st, "plugin ERROR: " + msg, stop_event);
			return;
		}
		default:
			fail_state(st,
				   "unexpected plugin frame kind " + std::to_string(kind),
				   stop_event);
			return;
		}
	}
}

} // namespace

int main(int argc, char **argv)
{
	double seconds = 15.0;
	if (argc > 1) {
		char *end = nullptr;
		const double v = std::strtod(argv[1], &end);
		if (end != argv[1] && *end == '\0' && v > 0.0) {
			seconds = std::min(v, 300.0);
		} else {
			std::printf("Usage: plugin-tone [seconds] (0 < seconds <= 300, default 15)\n");
			return 2;
		}
	}

	std::wstring pipe_name_w = PIPE_NAME_W;
	std::string pipe_name = PIPE_NAME;
	// Test hook: the integration test overrides the pipe name so it can run
	// alongside a live OBS instance without touching the production pipe.
	{
		wchar_t env_pipe[512];
		const DWORD env_len =
			GetEnvironmentVariableW(L"OMM_PIPE_NAME", env_pipe, 512);
		if (env_len > 0 && env_len < 512) {
			pipe_name_w.assign(env_pipe, env_len);
			const int n = WideCharToMultiByte(CP_UTF8, 0, env_pipe,
							  static_cast<int>(env_len), nullptr, 0,
							  nullptr, nullptr);
			if (n > 0) {
				pipe_name.resize(static_cast<size_t>(n));
				WideCharToMultiByte(CP_UTF8, 0, env_pipe,
						    static_cast<int>(env_len), pipe_name.data(), n,
						    nullptr, nullptr);
			}
		}
	}

	const HANDLE pipe = CreateNamedPipeW(
		pipe_name_w.c_str(), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
		PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 65536, 65536, 0, nullptr);
	if (pipe == INVALID_HANDLE_VALUE) {
		std::printf("CreateNamedPipeW failed (error %lu)\n", GetLastError());
		return 1;
	}
	HANDLE read_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	HANDLE write_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	HANDLE conn_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	HANDLE stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	if (!read_event || !write_event || !conn_event || !stop_event) {
		std::printf("CreateEvent failed (error %lu)\n", GetLastError());
		if (read_event)
			CloseHandle(read_event);
		if (write_event)
			CloseHandle(write_event);
		if (conn_event)
			CloseHandle(conn_event);
		if (stop_event)
			CloseHandle(stop_event);
		CloseHandle(pipe);
		return 1;
	}
	OVERLAPPED write_ov = {};
	OVERLAPPED conn_ov = {};
	conn_ov.hEvent = conn_event;

	std::printf("Waiting for Obs Music Manager OBS plugin on %s ...\n",
		    pipe_name.c_str());
	std::fflush(stdout);
	BOOL connected = ConnectNamedPipe(pipe, &conn_ov);
	if (!connected) {
		const DWORD err = GetLastError();
		if (err == ERROR_IO_PENDING) {
			WaitForSingleObject(conn_event, INFINITE);
			DWORD n = 0;
			connected = GetOverlappedResult(pipe, &conn_ov, &n, TRUE);
		} else if (err == ERROR_PIPE_CONNECTED) {
			connected = TRUE;
		}
	}
	if (!connected) {
		std::printf("ConnectNamedPipe failed (error %lu)\n", GetLastError());
		CloseHandle(pipe);
		CloseHandle(read_event);
		CloseHandle(write_event);
		CloseHandle(conn_event);
		CloseHandle(stop_event);
		return 1;
	}

	ReaderState st;
	std::thread reader(reader_thread, pipe, read_event, stop_event, &st, PING_NONCE);

	auto stop_and_close = [&]() {
		SetEvent(stop_event);
		if (reader.joinable())
			reader.join();
		CloseHandle(pipe);
		CloseHandle(read_event);
		CloseHandle(write_event);
		CloseHandle(conn_event);
		CloseHandle(stop_event);
	};
	auto state_error = [&]() -> std::string {
		std::lock_guard<std::mutex> lk(st.mu);
		return st.failed ? st.error : std::string();
	};
	auto fail_and_close = [&](const std::string &msg) -> int {
		std::printf("%s\n", msg.c_str());
		std::fflush(stdout);
		stop_and_close();
		return 1;
	};

	if (!write_frame(pipe, write_event, write_ov, stop_event, omm::KIND_HELLO,
			 omm::build_hello(omm::ROLE_APP, "0.1.0-phase0-tone", ""))) {
		std::string err = state_error();
		return fail_and_close("Failed to send app HELLO" +
				      (err.empty() ? std::string() : ": " + err));
	}

	// Wait for the plugin's HELLO before streaming (the reader drains it).
	bool hello_ok = false;
	{
		std::unique_lock<std::mutex> lk(st.mu);
		st.cv.wait_for(lk, std::chrono::seconds(2),
			       [&] { return st.hello_received || st.failed; });
		hello_ok = st.hello_received;
	}
	if (!hello_ok) {
		std::string err = state_error();
		if (err.empty())
			err = "timed out waiting for plugin HELLO";
		return fail_and_close("Handshake failed: " + err);
	}
	{
		std::lock_guard<std::mutex> lk(st.mu);
		std::printf("Plugin connected: version %s, protocol %u, OBS %s\n",
			    st.plugin_version.empty() ? "(unknown)" :
							st.plugin_version.c_str(),
			    omm::PROTOCOL_VERSION,
			    st.plugin_obs_version.empty() ? "(unknown)" :
							   st.plugin_obs_version.c_str());
		std::fflush(stdout);
	}

	if (!write_frame(pipe, write_event, write_ov, stop_event, omm::KIND_STATE,
			 omm::build_state(true, omm::ROUTE_PLUGIN))) {
		std::string err = state_error();
		return fail_and_close("Failed to send STATE" +
				      (err.empty() ? std::string() : ": " + err));
	}
	if (!write_frame(pipe, write_event, write_ov, stop_event, omm::KIND_PING,
			 omm::build_nonce_frame(PING_NONCE))) {
		std::string err = state_error();
		return fail_and_close("Failed to send PING" +
				      (err.empty() ? std::string() : ": " + err));
	}

	std::printf("Streaming %.1f s of 440 Hz stereo tone (48 kHz f32) at 100 packets/s...\n",
		    seconds);
	std::fflush(stdout);

	timeBeginPeriod(1);
	const double pi = 3.14159265358979323846;
	const double phase_step = 2.0 * pi * 440.0 / static_cast<double>(omm::SAMPLE_RATE);
	double phase = 0.0;
	const float amplitude = 0.25f;
	float frame_samples[omm::AUDIO_SAMPLES];
	uint64_t seq = 0, sample_pos = 0;
	const uint64_t total_packets = static_cast<uint64_t>(seconds * 100.0);
	const auto start = std::chrono::steady_clock::now();
	uint64_t packets_sent = 0;
	bool stream_ok = true;
	std::string stream_error;

	for (uint64_t p = 0; p < total_packets; ++p) {
		if (p > 0) {
			std::this_thread::sleep_until(
				start + std::chrono::milliseconds(
						static_cast<long long>(10 * p)));
		}
		if (WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0) {
			stream_error = state_error();
			if (stream_error.empty())
				stream_error = "stream stopped";
			stream_ok = false;
			break;
		}
		// Flow control: wait for a CREDIT granted by the plugin.
		{
			std::unique_lock<std::mutex> lk(st.mu);
			st.cv.wait_for(lk, std::chrono::seconds(2), [&] {
				return st.failed || st.credits_available > 0;
			});
			if (st.failed) {
				stream_error = st.error;
				stream_ok = false;
				break;
			}
			if (st.credits_available <= 0) {
				stream_error =
					"no flow-control credit from plugin within 2s";
				stream_ok = false;
				break;
			}
			--st.credits_available;
		}
		for (uint32_t i = 0; i < omm::PACKET_FRAMES; ++i) {
			const float s = static_cast<float>(std::sin(phase)) * amplitude;
			phase += phase_step;
			if (phase > 2.0 * pi)
				phase -= 2.0 * pi;
			frame_samples[i * omm::CHANNELS] = s;
			frame_samples[i * omm::CHANNELS + 1] = s;
		}
		const std::vector<uint8_t> payload =
			omm::build_audio_payload(seq, sample_pos, frame_samples);
		++seq;
		sample_pos += omm::PACKET_FRAMES;
		if (!write_frame(pipe, write_event, write_ov, stop_event, omm::KIND_AUDIO,
				 payload)) {
			const std::string err = state_error();
			stream_error = err.empty() ?
					       "write failed (plugin closed the pipe)" :
					       err;
			stream_ok = false;
			break;
		}
		++packets_sent;
	}
	timeEndPeriod(1);

	// Let the reader receive the plugin's PONG if the run was shorter than the
	// plugin's reply latency (a matching PONG is required for success).
	if (stream_ok) {
		std::unique_lock<std::mutex> lk(st.mu);
		if (!st.pong_matched && !st.failed)
			st.cv.wait_for(lk, PONG_WAIT,
				       [&] { return st.pong_matched || st.failed; });
	}

	// Stop the reader cleanly: signal -> cancel/drain its pending read -> join ->
	// only then close the pipe handle.
	SetEvent(stop_event);
	if (reader.joinable())
		reader.join();

	// Snapshot reader state after the reader has exited.
	bool failed = false;
	bool pong_matched = false;
	std::string error;
	std::string plugin_version, plugin_obs_version;
	uint64_t credits_total = 0, credit_frames = 0, status_count = 0,
		 pong_count = 0, frames_received = 0, last_pong_nonce = 0;
	int64_t credits_available = 0;
	omm::StatusInfo last_status;
	{
		std::lock_guard<std::mutex> lk(st.mu);
		failed = st.failed;
		pong_matched = st.pong_matched;
		error = st.error;
		plugin_version = st.plugin_version;
		plugin_obs_version = st.plugin_obs_version;
		credits_total = st.credits_total;
		credits_available = st.credits_available;
		credit_frames = st.credit_frames;
		status_count = st.status_count;
		last_status = st.last_status;
		pong_count = st.pong_count;
		last_pong_nonce = st.last_pong_nonce;
		frames_received = st.frames_received;
	}
	(void)last_pong_nonce;
	stop_and_close();

	if (stream_ok && failed) {
		stream_ok = false;
		stream_error = error;
	}
	if (stream_ok && !pong_matched) {
		stream_ok = false;
		if (pong_count == 0)
			stream_error =
				"no PONG received from plugin (PING nonce was not answered)";
		else
			stream_error = "PONG nonce mismatch";
	}
	if (!stream_ok) {
		std::printf("Streaming failed after %llu/%llu packets: %s\n",
			    static_cast<unsigned long long>(packets_sent),
			    static_cast<unsigned long long>(total_packets),
			    stream_error.c_str());
		return 1;
	}

	std::printf("Done. Streamed %llu audio packets (%.1f s) at 100 packets/s.\n",
		    static_cast<unsigned long long>(packets_sent), seconds);
	std::printf("Plugin: version %s, protocol %u, OBS %s\n",
		    plugin_version.empty() ? "(unknown)" : plugin_version.c_str(),
		    omm::PROTOCOL_VERSION,
		    plugin_obs_version.empty() ? "(unknown)" : plugin_obs_version.c_str());
	std::printf("Flow control: %llu credits in %llu CREDIT frames (%llu used, %lld remaining)\n",
		    static_cast<unsigned long long>(credits_total),
		    static_cast<unsigned long long>(credit_frames),
		    static_cast<unsigned long long>(packets_sent),
		    static_cast<long long>(credits_available));
	std::printf("Status: %llu frames (last: buffered %u/%u, underruns %u, overflows %u); PONGs: %llu\n",
		    static_cast<unsigned long long>(status_count),
		    static_cast<unsigned>(last_status.buffered),
		    static_cast<unsigned>(last_status.capacity),
		    static_cast<unsigned>(last_status.underruns),
		    static_cast<unsigned>(last_status.overflows),
		    static_cast<unsigned long long>(pong_count));
	std::printf("Plugin frames read: %llu\n",
		    static_cast<unsigned long long>(frames_received));
	std::fflush(stdout);
	return 0;
}
