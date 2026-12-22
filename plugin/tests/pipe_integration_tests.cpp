// Host-side Windows integration tests for plugin-tone.exe and the named-pipe
// protocol v1 handshake. This test acts as the mock plugin client over a
// per-run pipe name (OMM_PIPE_NAME) so it never touches a live OBS/plugin.
//
// Scenarios:
//   - valid: app HELLO first -> plugin HELLO/CREDIT -> STATE/PING -> matching
//     PONG + per-packet CREDIT flow control -> plugin-tone exits 0.
//   - missing PONG: plugin-tone exits non-zero after streaming.
//   - wrong PONG nonce: plugin-tone exits non-zero.
//   - plugin ERROR: plugin-tone exits non-zero.
//
// Copyright (C) 2026 Obs Music Manager contributors
// SPDX-License-Identifier: GPL-2.0-or-later

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <timeapi.h>

#include "protocol.h"

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <string>
#include <utility>
#include <vector>

namespace {

enum class Mode { Valid, NoPong, WrongNonce, PluginError };

enum class ReadStatus { Ok, Closed, Timeout, Malformed };

struct ScopedEnv {
	std::wstring name;
	bool had_old = false;
	std::wstring old;

	explicit ScopedEnv(std::wstring n) : name(std::move(n))
	{
		const DWORD need = GetEnvironmentVariableW(name.c_str(), nullptr, 0);
		if (need > 0) {
			old.resize(need);
			const DWORD got =
				GetEnvironmentVariableW(name.c_str(), old.data(), need);
			if (got > 0 && got < need) {
				old.resize(got);
				had_old = true;
			} else {
				old.clear();
			}
		}
	}

	void set(const std::wstring &value)
	{
		SetEnvironmentVariableW(name.c_str(), value.c_str());
	}

	~ScopedEnv()
	{
		SetEnvironmentVariableW(name.c_str(),
					had_old ? old.c_str() : nullptr);
	}
};

struct ChildProcess {
	PROCESS_INFORMATION pi = {};
	bool open = false;

	~ChildProcess() { terminate_and_close(); }

	bool launch(const std::wstring &exe, double seconds)
	{
		std::wstring cmd = L"\"" + exe + L"\" " + std::to_wstring(seconds);
		STARTUPINFOW si = {};
		si.cb = sizeof(si);
		if (!CreateProcessW(exe.c_str(), cmd.data(), nullptr, nullptr, TRUE, 0,
				    nullptr, nullptr, &si, &pi))
			return false;
		open = true;
		return true;
	}

	bool wait(DWORD timeout_ms, DWORD &exit_code)
	{
		if (!open)
			return false;
		if (WaitForSingleObject(pi.hProcess, timeout_ms) !=
		    WAIT_OBJECT_0)
			return false;
		const BOOL ok = GetExitCodeProcess(pi.hProcess, &exit_code);
		close();
		return ok != FALSE;
	}

	void terminate_and_close()
	{
		if (!open)
			return;
		TerminateProcess(pi.hProcess, 1);
		WaitForSingleObject(pi.hProcess, 2000);
		close();
	}

	void close()
	{
		if (!open)
			return;
		CloseHandle(pi.hThread);
		CloseHandle(pi.hProcess);
		open = false;
	}
};

struct PipeHandle {
	HANDLE h = INVALID_HANDLE_VALUE;
	~PipeHandle()
	{
		if (h != INVALID_HANDLE_VALUE)
			CloseHandle(h);
	}
};

HANDLE connect_pipe(const std::wstring &pipe_name, DWORD timeout_ms)
{
	const ULONGLONG deadline = GetTickCount64() + timeout_ms;
	for (;;) {
		HANDLE h = CreateFileW(pipe_name.c_str(), GENERIC_READ | GENERIC_WRITE,
				       0, nullptr, OPEN_EXISTING, 0, nullptr);
		if (h != INVALID_HANDLE_VALUE)
			return h;
		if (GetTickCount64() >= deadline)
			return INVALID_HANDLE_VALUE;
		Sleep(5);
	}
}

ReadStatus read_exact(HANDLE h, uint8_t *buf, size_t len, ULONGLONG deadline_ms)
{
	size_t got = 0;
	while (got < len) {
		DWORD avail = 0;
		if (!PeekNamedPipe(h, nullptr, 0, nullptr, &avail, nullptr))
			return ReadStatus::Closed;
		if (avail == 0) {
			if (GetTickCount64() >= deadline_ms)
				return ReadStatus::Timeout;
			Sleep(1);
			continue;
		}
		const DWORD want =
			static_cast<DWORD>(std::min<size_t>(avail, len - got));
		DWORD n = 0;
		if (!ReadFile(h, buf + got, want, &n, nullptr) || n == 0)
			return ReadStatus::Closed;
		got += n;
	}
	return ReadStatus::Ok;
}

ReadStatus read_frame(HANDLE h, uint16_t &kind, std::vector<uint8_t> &payload,
		      ULONGLONG deadline_ms, std::string &why)
{
	uint8_t hdr[omm::FRAME_HEADER_BYTES];
	ReadStatus rs = read_exact(h, hdr, sizeof(hdr), deadline_ms);
	if (rs != ReadStatus::Ok) {
		if (rs == ReadStatus::Timeout)
			why = "timeout";
		else if (rs == ReadStatus::Closed)
			why = "pipe closed";
		return rs;
	}
	omm::FrameHeader fh;
	omm::DecodeError err = omm::DecodeError::None;
	if (!omm::decode_header(hdr, sizeof(hdr), fh, &err)) {
		why = omm::decode_error_text(err);
		return ReadStatus::Malformed;
	}
	payload.resize(fh.length);
	if (fh.length != 0) {
		rs = read_exact(h, payload.data(), fh.length, deadline_ms);
		if (rs != ReadStatus::Ok) {
			if (rs == ReadStatus::Timeout)
				why = "timeout";
			else if (rs == ReadStatus::Closed)
				why = "pipe closed";
			return rs;
		}
	}
	kind = fh.kind;
	return ReadStatus::Ok;
}

bool write_all(HANDLE h, const uint8_t *data, size_t len)
{
	size_t sent = 0;
	while (sent < len) {
		DWORD n = 0;
		if (!WriteFile(h, data + sent, static_cast<DWORD>(len - sent), &n,
			       nullptr) ||
		    n == 0)
			return false;
		sent += n;
	}
	return true;
}

bool send_frame(HANDLE h, uint16_t kind, const std::vector<uint8_t> &payload)
{
	std::vector<uint8_t> bytes;
	if (!omm::encode_frame(kind, payload, bytes))
		return false;
	return write_all(h, bytes.data(), bytes.size());
}

std::string run_scenario(const std::wstring &exe, Mode mode, double seconds,
			 const wchar_t *tag)
{
	const std::wstring pipe_name =
		L"\\\\.\\pipe\\obs-music-manager-audio-pitest-" +
		std::to_wstring(GetCurrentProcessId()) + L"-" + tag;
	ScopedEnv env(L"OMM_PIPE_NAME");
	env.set(pipe_name);

	ChildProcess child;
	if (!child.launch(exe, seconds)) {
		char buf[128];
		std::snprintf(buf, sizeof(buf),
			      "CreateProcessW failed (error %lu)", GetLastError());
		return buf;
	}

	PipeHandle pipe;
	pipe.h = connect_pipe(pipe_name, 4000);
	if (pipe.h == INVALID_HANDLE_VALUE)
		return "could not connect to plugin-tone pipe";

	const ULONGLONG start = GetTickCount64();
	const ULONGLONG hello_deadline = start + 4000;
	const ULONGLONG overall_deadline =
		start + static_cast<ULONGLONG>((seconds + 6.0) * 1000.0);
	const uint64_t expected_packets =
		static_cast<uint64_t>(seconds * 100.0);

	uint16_t kind = 0;
	std::vector<uint8_t> payload;
	std::string why;

	// App-side handshake must start with APP HELLO.
	ReadStatus rs =
		read_frame(pipe.h, kind, payload, hello_deadline, why);
	if (rs != ReadStatus::Ok)
		return "app HELLO not received (" + why + ")";
	if (kind != omm::KIND_HELLO)
		return "first app frame was not HELLO (kind " +
		       std::to_string(kind) + ")";
	omm::HelloInfo app_hello;
	if (!omm::parse_hello(payload, omm::ROLE_APP, app_hello, why))
		return "invalid app HELLO: " + why;

	if (!send_frame(pipe.h, omm::KIND_HELLO,
			omm::build_hello(omm::ROLE_PLUGIN, "0.1.0-pipetest",
					 "33.0.3")))
		return "failed to send plugin HELLO";
	if (!send_frame(pipe.h, omm::KIND_CREDIT,
			omm::build_credit(omm::RING_PACKETS)))
		return "failed to send initial CREDIT";

	bool saw_state = false;
	bool saw_ping = false;
	uint64_t pong_sent = 0;
	bool pong_matched = false;
	bool error_sent = false;
	uint64_t audio_packets = 0;
	bool read_done = false;

	for (;;) {
		rs = read_frame(pipe.h, kind, payload, overall_deadline, why);
		if (rs == ReadStatus::Closed)
			break;
		if (rs == ReadStatus::Timeout)
			return "timed out waiting for plugin-tone frames";
		if (rs == ReadStatus::Malformed)
			return "malformed frame from plugin-tone: " + why;

		switch (kind) {
		case omm::KIND_STATE: {
			omm::StateInfo state;
			if (!omm::parse_state(payload, state))
				return "malformed STATE from plugin-tone";
			if (!state.streaming ||
			    state.route != omm::ROUTE_PLUGIN)
				return "STATE not streaming/ROUTE_PLUGIN";
			saw_state = true;
			break;
		}
		case omm::KIND_PING: {
			uint64_t nonce = 0;
			if (!omm::parse_nonce(payload, nonce))
				return "malformed PING from plugin-tone";
			saw_ping = true;
			if (mode == Mode::Valid) {
				if (!send_frame(pipe.h, omm::KIND_PONG,
						omm::build_nonce_frame(nonce)))
					return "failed to send PONG";
				++pong_sent;
				pong_matched = true;
			} else if (mode == Mode::WrongNonce) {
				if (!send_frame(pipe.h, omm::KIND_PONG,
						omm::build_nonce_frame(nonce ^ 1)))
					return "failed to send wrong-nonce PONG";
				++pong_sent;
			} else if (mode == Mode::PluginError) {
				static const char msg[] =
					"simulated plugin failure";
				const std::vector<uint8_t> err_payload(
					msg, msg + sizeof(msg) - 1);
				if (!send_frame(pipe.h, omm::KIND_ERROR,
						err_payload))
					return "failed to send plugin ERROR";
				error_sent = true;
			}
			// NoPong: deliberately do not answer the PING.
			break;
		}
		case omm::KIND_AUDIO: {
			omm::AudioPacket pkt;
			if (!omm::parse_audio(payload, pkt))
				return "malformed AUDIO from plugin-tone";
			if (pkt.seq != audio_packets)
				return "unexpected AUDIO seq " +
				       std::to_string(pkt.seq);
			++audio_packets;
			// No credit is needed for the final packet: plugin-tone closes
			// the pipe as soon as it has written the last AUDIO frame, so a
			// trailing CREDIT(1) can legitimately hit a closed pipe. Treat a
			// late credit write failure as end-of-stream; the packet-count
			// checks below catch an early close.
			if (audio_packets < expected_packets &&
			    !send_frame(pipe.h, omm::KIND_CREDIT,
					omm::build_credit(1)))
				read_done = true;
			break;
		}
		default:
			return "unexpected frame kind from plugin-tone " +
			       std::to_string(kind);
		}
		if (read_done)
			break;
	}

	DWORD exit_code = 0;
	if (!child.wait(4000, exit_code))
		return "plugin-tone did not exit after the pipe closed";

	if (mode == Mode::Valid) {
		if (exit_code != 0)
			return "expected exit 0, got " +
			       std::to_string(exit_code);
		if (!saw_state)
			return "no STATE received";
		if (!saw_ping)
			return "no PING received";
		if (!pong_matched || pong_sent != 1)
			return "matching PONG was not sent";
		if (audio_packets != expected_packets)
			return "expected " + std::to_string(expected_packets) +
			       " AUDIO packets, got " +
			       std::to_string(audio_packets);
		return {};
	}

	if (exit_code == 0)
		return "expected non-zero exit for failure scenario";
	if (!saw_ping)
		return "no PING received";
	if (mode == Mode::NoPong) {
		if (pong_sent != 0)
			return "test bug: PONG was sent";
		if (audio_packets != expected_packets)
			return "expected full stream (" +
			       std::to_string(expected_packets) +
			       " packets) before missing-PONG failure, got " +
			       std::to_string(audio_packets);
	} else if (mode == Mode::WrongNonce) {
		if (pong_sent != 1 || pong_matched)
			return "test bug: wrong-nonce PONG state";
		if (audio_packets != expected_packets)
			return "expected full stream before PONG mismatch failure";
	} else if (mode == Mode::PluginError) {
		if (!error_sent)
			return "test bug: plugin ERROR was not sent";
	}
	return {};
}

std::wstring widen(const char *text)
{
	if (!text || !*text)
		return {};
	const int n = MultiByteToWideChar(CP_ACP, 0, text, -1, nullptr, 0);
	if (n <= 1)
		return {};
	std::wstring out(static_cast<size_t>(n), L'\0');
	if (MultiByteToWideChar(CP_ACP, 0, text, -1, out.data(), n) == 0)
		return {};
	out.resize(static_cast<size_t>(n - 1));
	return out;
}

} // namespace

int main(int argc, char **argv)
{
	if (argc < 2) {
		std::printf("Usage: plugin-pipe-tests <path-to-plugin-tone.exe>\n");
		return 2;
	}
	const std::wstring exe = widen(argv[1]);
	if (exe.empty()) {
		std::printf("Invalid plugin-tone path\n");
		return 2;
	}

	struct Case {
		Mode mode;
		double seconds;
		const wchar_t *tag;
		const char *label;
	};
	const Case cases[] = {
		{Mode::Valid, 0.3, L"valid",
		 "valid handshake + credit flow + matching PONG -> exit 0"},
		{Mode::NoPong, 0.2, L"nopong", "missing PONG -> non-zero exit"},
		{Mode::WrongNonce, 0.2, L"badnonce",
		 "wrong PONG nonce -> non-zero exit"},
		{Mode::PluginError, 0.2, L"error",
		 "plugin ERROR -> non-zero exit"},
	};

	// Raise the timer resolution so the 1 ms PeekNamedPipe poll does not
	// sleep ~15 ms per step and lag behind plugin-tone's 100 Hz stream.
	timeBeginPeriod(1);

	int failures = 0;
	for (const Case &c : cases) {
		const std::string err =
			run_scenario(exe, c.mode, c.seconds, c.tag);
		if (err.empty()) {
			std::printf("PASS %s\n", c.label);
		} else {
			std::printf("FAIL %s: %s\n", c.label, err.c_str());
			++failures;
		}
	}
	timeEndPeriod(1);
	if (failures != 0) {
		std::printf("%d pipe integration scenario(s) failed\n", failures);
		return 1;
	}
	std::printf("All %zu pipe integration scenarios passed\n",
		    sizeof(cases) / sizeof(cases[0]));
	return 0;
}
