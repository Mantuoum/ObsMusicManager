// Phase 0 test tone server for the Obs Music Manager OBS plugin.
//
// Creates the named pipe the plugin connects to, sends protocol v1 HELLO/STATE
// and streams a 440 Hz stereo sine at 100 packets/s (480 frames, 48 kHz f32).
// Run it while OBS is open with an "Obs Music Manager (Direct)" source in the
// active scene; record or monitor that source in OBS to verify direct audio.

#include <windows.h>
#include <timeapi.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

namespace {

constexpr const char *PIPE_NAME = "\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr const wchar_t *PIPE_NAME_W = L"\\\\.\\pipe\\obs-music-manager-audio-v1";
constexpr uint16_t PROTOCOL_VERSION = 1;
constexpr uint32_t SAMPLE_RATE = 48000;
constexpr uint16_t PACKET_FRAMES = 480;
constexpr uint8_t CHANNELS = 2;
constexpr uint8_t SAMPLE_FORMAT_F32_INTERLEAVED = 1;
constexpr uint32_t MAX_PAYLOAD = 16 * 1024;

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

void put_u8(std::vector<uint8_t> &out, uint8_t v)
{
	out.push_back(v);
}
void put_u16(std::vector<uint8_t> &out, uint16_t v)
{
	out.push_back(static_cast<uint8_t>(v & 0xff));
	out.push_back(static_cast<uint8_t>((v >> 8) & 0xff));
}
void put_u32(std::vector<uint8_t> &out, uint32_t v)
{
	for (int i = 0; i < 4; ++i)
		out.push_back(static_cast<uint8_t>((v >> (8 * i)) & 0xff));
}
void put_u64(std::vector<uint8_t> &out, uint64_t v)
{
	for (int i = 0; i < 8; ++i)
		out.push_back(static_cast<uint8_t>((v >> (8 * i)) & 0xff));
}

bool await_ov(HANDLE h, HANDLE ev, OVERLAPPED &ov, DWORD timeout_ms, DWORD &n)
{
	const DWORD wr = WaitForSingleObject(ev, timeout_ms);
	if (wr == WAIT_OBJECT_0)
		return GetOverlappedResult(h, &ov, &n, FALSE) != FALSE;
	CancelIoEx(h, &ov);
	DWORD dummy = 0;
	GetOverlappedResult(h, &ov, &dummy, TRUE);
	return false;
}

bool write_exact_ov(HANDLE h, HANDLE ev, OVERLAPPED &ov, const uint8_t *data, size_t len)
{
	size_t sent = 0;
	while (sent < len) {
		std::memset(&ov, 0, sizeof(ov));
		ov.hEvent = ev;
		ResetEvent(ev);
		DWORD n = 0;
		const BOOL ok = WriteFile(h, data + sent, static_cast<DWORD>(len - sent), &n, &ov);
		if (!ok) {
			const DWORD err = GetLastError();
			if (err != ERROR_IO_PENDING)
				return false;
			if (!await_ov(h, ev, ov, INFINITE, n))
				return false;
		}
		if (n == 0)
			return false;
		sent += n;
	}
	return true;
}

bool read_exact_ov(HANDLE h, HANDLE ev, OVERLAPPED &ov, DWORD timeout_ms, uint8_t *data,
		   size_t len)
{
	size_t got = 0;
	while (got < len) {
		std::memset(&ov, 0, sizeof(ov));
		ov.hEvent = ev;
		ResetEvent(ev);
		DWORD n = 0;
		const BOOL ok = ReadFile(h, data + got, static_cast<DWORD>(len - got), &n, &ov);
		if (!ok) {
			const DWORD err = GetLastError();
			if (err != ERROR_IO_PENDING)
				return false;
			if (!await_ov(h, ev, ov, timeout_ms, n))
				return false;
		}
		if (n == 0)
			return false;
		got += n;
	}
	return true;
}

bool write_frame(HANDLE h, HANDLE ev, OVERLAPPED &ov, uint16_t kind,
		 const std::vector<uint8_t> &payload)
{
	if (payload.size() > MAX_PAYLOAD)
		return false;
	std::vector<uint8_t> out;
	out.reserve(12 + payload.size());
	out.insert(out.end(), {'O', 'M', 'M', 'A'});
	out.push_back(static_cast<uint8_t>(PROTOCOL_VERSION & 0xff));
	out.push_back(static_cast<uint8_t>((PROTOCOL_VERSION >> 8) & 0xff));
	out.push_back(static_cast<uint8_t>(kind & 0xff));
	out.push_back(static_cast<uint8_t>((kind >> 8) & 0xff));
	uint32_t len = static_cast<uint32_t>(payload.size());
	for (int i = 0; i < 4; ++i)
		out.push_back(static_cast<uint8_t>((len >> (8 * i)) & 0xff));
	out.insert(out.end(), payload.begin(), payload.end());
	return write_exact_ov(h, ev, ov, out.data(), out.size());
}

bool read_frame(HANDLE h, HANDLE ev, OVERLAPPED &ov, DWORD timeout_ms, uint16_t &kind,
		std::vector<uint8_t> &payload)
{
	uint8_t hdr[12];
	if (!read_exact_ov(h, ev, ov, timeout_ms, hdr, sizeof(hdr)))
		return false;
	if (std::memcmp(hdr, "OMMA", 4) != 0)
		return false;
	kind = static_cast<uint16_t>(hdr[6]) | (static_cast<uint16_t>(hdr[7]) << 8);
	uint32_t len = 0;
	for (int i = 0; i < 4; ++i)
		len |= static_cast<uint32_t>(hdr[8 + i]) << (8 * i);
	if (len > MAX_PAYLOAD)
		return false;
	payload.resize(len);
	return len == 0 || read_exact_ov(h, ev, ov, timeout_ms, payload.data(), len);
}

bool get_u16(const std::vector<uint8_t> &in, size_t &off, uint16_t &v)
{
	if (off + 2 > in.size())
		return false;
	v = static_cast<uint16_t>(in[off]) | (static_cast<uint16_t>(in[off + 1]) << 8);
	off += 2;
	return true;
}
bool get_u32(const std::vector<uint8_t> &in, size_t &off, uint32_t &v)
{
	if (off + 4 > in.size())
		return false;
	v = 0;
	for (int i = 0; i < 4; ++i)
		v |= static_cast<uint32_t>(in[off + i]) << (8 * i);
	off += 4;
	return true;
}
bool get_u8(const std::vector<uint8_t> &in, size_t &off, uint8_t &v)
{
	if (off + 1 > in.size())
		return false;
	v = in[off++];
	return true;
}

std::vector<uint8_t> build_hello()
{
	std::vector<uint8_t> p;
	put_u16(p, PROTOCOL_VERSION);
	put_u8(p, 0); // role app
	put_u32(p, SAMPLE_RATE);
	put_u8(p, CHANNELS);
	put_u8(p, SAMPLE_FORMAT_F32_INTERLEAVED);
	put_u16(p, PACKET_FRAMES);
	put_u16(p, 0);
	const std::string version = "0.1.0-phase0-tone";
	const std::string obs = "";
	put_u8(p, static_cast<uint8_t>(version.size()));
	p.insert(p.end(), version.begin(), version.end());
	put_u8(p, 0);
	(void)obs;
	return p;
}

void print_plugin_hello(const std::vector<uint8_t> &payload)
{
	size_t off = 0;
	uint16_t protocol = 0, packet_frames = 0, reserved = 0;
	uint8_t role = 0, channels = 0, format = 0, vlen = 0, olen = 0;
	uint32_t rate = 0;
	if (!get_u16(payload, off, protocol) || !get_u8(payload, off, role) ||
	    !get_u32(payload, off, rate) || !get_u8(payload, off, channels) ||
	    !get_u8(payload, off, format) || !get_u16(payload, off, packet_frames) ||
	    !get_u16(payload, off, reserved) || !get_u8(payload, off, vlen) ||
	    off + vlen > payload.size())
		return;
	std::string version(reinterpret_cast<const char *>(payload.data() + off), vlen);
	off += vlen;
	std::string obs;
	if (get_u8(payload, off, olen) && off + olen <= payload.size())
		obs.assign(reinterpret_cast<const char *>(payload.data() + off), olen);
	std::printf("Plugin connected: version %s, protocol %u, OBS %s%s\n", version.c_str(),
		    protocol, obs.empty() ? "(unknown)" : obs.c_str(),
		    role == 1 ? "" : " (unexpected role)");
	std::fflush(stdout);
	(void)rate;
	(void)channels;
	(void)format;
	(void)packet_frames;
	(void)reserved;
}

} // namespace

int main(int argc, char **argv)
{
	double seconds = 15.0;
	if (argc > 1) {
		double v = std::atof(argv[1]);
		if (v > 0.0)
			seconds = std::min(v, 300.0);
	}

	HANDLE pipe = CreateNamedPipeW(
		PIPE_NAME_W, PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
		PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 65536, 65536, 0, nullptr);
	if (pipe == INVALID_HANDLE_VALUE) {
		std::printf("CreateNamedPipeW failed (error %lu)\n", GetLastError());
		return 1;
	}
	HANDLE read_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	HANDLE write_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	HANDLE conn_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
	OVERLAPPED read_ov = {};
	OVERLAPPED write_ov = {};
	OVERLAPPED conn_ov = {};
	conn_ov.hEvent = conn_event;
	std::printf("Waiting for Obs Music Manager OBS plugin on %s ...\n", PIPE_NAME);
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
		return 1;
	}
	std::printf("Plugin client connected. Streaming %.1f s of 440 Hz stereo tone (48 kHz f32) at 100 packets/s...\n",
		    seconds);
	std::fflush(stdout);

	if (!write_frame(pipe, write_event, write_ov, KIND_HELLO, build_hello())) {
		std::printf("Failed to send app HELLO\n");
		CloseHandle(pipe);
		return 1;
	}
	{
		std::vector<uint8_t> state;
		put_u8(state, 1); // streaming
		put_u8(state, 1); // route plugin
		put_u16(state, 0);
		if (!write_frame(pipe, write_event, write_ov, KIND_STATE, state)) {
			std::printf("Failed to send STATE\n");
			CloseHandle(pipe);
			return 1;
		}
	}
	// Read the plugin's HELLO once; then run send-only (the real app in Phase 1 is
	// full-duplex with separate overlapped handles/threads).
	{
		uint16_t kind = 0;
		std::vector<uint8_t> payload;
		if (read_frame(pipe, read_event, read_ov, 2000, kind, payload) && kind == KIND_HELLO)
			print_plugin_hello(payload);
		else
			std::printf("(no plugin HELLO received before timeout)\n");
	}

	timeBeginPeriod(1);
	const double phase_step = 2.0 * 3.14159265358979323846 * 440.0 / SAMPLE_RATE;
	double phase = 0.0;
	const float amplitude = 0.25f;
	uint64_t seq = 0, sample_pos = 0;
	auto start = std::chrono::steady_clock::now();
	const uint64_t total_packets = static_cast<uint64_t>(seconds * 100.0);
	for (uint64_t p = 0; p < total_packets; ++p) {
		std::vector<uint8_t> payload;
		payload.reserve(20 + PACKET_FRAMES * CHANNELS * sizeof(float));
		put_u64(payload, seq++);
		put_u64(payload, sample_pos);
		sample_pos += PACKET_FRAMES;
		put_u16(payload, PACKET_FRAMES);
		put_u16(payload, 0);
		for (uint32_t i = 0; i < PACKET_FRAMES; ++i) {
			float s = static_cast<float>(std::sin(phase)) * amplitude;
			phase += phase_step;
			if (phase > 2.0 * 3.14159265358979323846)
				phase -= 2.0 * 3.14159265358979323846;
			for (int c = 0; c < CHANNELS; ++c) {
				uint8_t b[4];
				std::memcpy(b, &s, 4);
				payload.insert(payload.end(), b, b + 4);
			}
		}
		if (!write_frame(pipe, write_event, write_ov, KIND_AUDIO, payload)) {
			std::printf("Write failed at packet %llu (plugin closed the pipe)\n",
				    static_cast<unsigned long long>(p));
			break;
		}
		auto target = start + std::chrono::milliseconds(10 * static_cast<long long>(p + 1));
		std::this_thread::sleep_until(target);
	}
	timeEndPeriod(1);
	std::printf("Done. Closing pipe.\n");
	std::fflush(stdout);
	CloseHandle(pipe);
	return 0;
}
