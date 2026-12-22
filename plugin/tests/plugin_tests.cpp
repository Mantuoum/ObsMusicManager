// Host-side unit tests for the Obs Music Manager OBS plugin's pure protocol,
// framing, ring-buffer and playout-clock logic. No OBS/libobs headers needed.
//
// Copyright (C) 2026 Obs Music Manager contributors
// SPDX-License-Identifier: GPL-2.0-or-later

#include "playout.h"
#include "protocol.h"
#include "ring.h"

#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <string>
#include <vector>

namespace {

int g_checks = 0;
int g_failures = 0;

#define CHECK(cond)                                                                  \
	do {                                                                         \
		++g_checks;                                                          \
		if (!(cond)) {                                                       \
			++g_failures;                                                \
			std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond);  \
		}                                                                    \
	} while (0)

void print_samples_value(float *buf, float value)
{
	for (size_t i = 0; i < omm::AUDIO_SAMPLES; ++i)
		buf[i] = value;
}

void test_frame_roundtrip()
{
	const std::vector<uint8_t> payload = {0x01, 0x02, 0x03, 0xAA, 0x55};
	std::vector<uint8_t> out;
	CHECK(omm::encode_frame(omm::KIND_AUDIO, payload, out));
	CHECK(out.size() == omm::FRAME_HEADER_BYTES + payload.size());
	CHECK(std::memcmp(out.data(), "OMMA", 4) == 0);
	CHECK(out[4] == 1 && out[5] == 0); // protocol little-endian
	CHECK(out[6] == 3 && out[7] == 0); // kind AUDIO
	CHECK(out[8] == 5 && out[9] == 0 && out[10] == 0 && out[11] == 0);

	omm::FrameHeader hdr;
	omm::DecodeError err = omm::DecodeError::BadMagic;
	CHECK(omm::decode_header(out.data(), out.size(), hdr, &err));
	CHECK(err == omm::DecodeError::None);
	CHECK(hdr.kind == omm::KIND_AUDIO);
	CHECK(hdr.length == payload.size());

	omm::Frame frame;
	CHECK(omm::decode_frame(out.data(), out.size(), frame, &err));
	CHECK(err == omm::DecodeError::None);
	CHECK(frame.kind == omm::KIND_AUDIO);
	CHECK(frame.payload == payload);

	// Empty payload round-trips too.
	std::vector<uint8_t> empty_frame;
	CHECK(omm::encode_frame(omm::KIND_PING, {}, empty_frame));
	CHECK(empty_frame.size() == omm::FRAME_HEADER_BYTES);
	CHECK(omm::decode_frame(empty_frame.data(), empty_frame.size(), frame, &err));
	CHECK(frame.kind == omm::KIND_PING && frame.payload.empty());

	// Bad magic.
	{
		std::vector<uint8_t> bad = out;
		bad[0] = 'X';
		CHECK(!omm::decode_header(bad.data(), bad.size(), hdr, &err));
		CHECK(err == omm::DecodeError::BadMagic);
		CHECK(!omm::decode_frame(bad.data(), bad.size(), frame, &err));
		CHECK(err == omm::DecodeError::BadMagic);
	}
	// Wrong protocol version (both bytes).
	{
		std::vector<uint8_t> bad = out;
		bad[4] = 2;
		CHECK(!omm::decode_header(bad.data(), bad.size(), hdr, &err));
		CHECK(err == omm::DecodeError::ProtocolMismatch);
		bad = out;
		bad[5] = 1;
		CHECK(!omm::decode_frame(bad.data(), bad.size(), frame, &err));
		CHECK(err == omm::DecodeError::ProtocolMismatch);
	}
	// Oversize declared payload rejected at header decode.
	{
		std::vector<uint8_t> bad = out;
		const uint32_t too_big = omm::MAX_PAYLOAD + 1;
		for (int i = 0; i < 4; ++i)
			bad[8 + i] = static_cast<uint8_t>((too_big >> (8 * i)) & 0xff);
		CHECK(!omm::decode_header(bad.data(), bad.size(), hdr, &err));
		CHECK(err == omm::DecodeError::PayloadTooLarge);
	}
	// encode_frame refuses an oversize payload and clears the output.
	{
		std::vector<uint8_t> big(omm::MAX_PAYLOAD + 1, 0);
		std::vector<uint8_t> bad_out = {1, 2, 3};
		CHECK(!omm::encode_frame(omm::KIND_AUDIO, big, bad_out));
		CHECK(bad_out.empty());

		std::vector<uint8_t> max_payload(omm::MAX_PAYLOAD, 0x5A);
		std::vector<uint8_t> max_frame;
		CHECK(omm::encode_frame(omm::KIND_ERROR, max_payload, max_frame));
		CHECK(max_frame.size() == omm::FRAME_HEADER_BYTES + omm::MAX_PAYLOAD);
		CHECK(omm::decode_frame(max_frame.data(), max_frame.size(), frame, &err));
		CHECK(frame.payload.size() == omm::MAX_PAYLOAD);
	}
	// Short header.
	{
		uint8_t short_hdr[omm::FRAME_HEADER_BYTES - 1] = {};
		std::memcpy(short_hdr, "OMMA", 4);
		CHECK(!omm::decode_header(short_hdr, sizeof(short_hdr), hdr, &err));
		CHECK(err == omm::DecodeError::HeaderTooShort);
	}
	// Truncated payload and trailing bytes.
	{
		CHECK(!omm::decode_frame(out.data(), out.size() - 1, frame, &err));
		CHECK(err == omm::DecodeError::Truncated);
		std::vector<uint8_t> extra = out;
		extra.push_back(0xFF);
		CHECK(!omm::decode_frame(extra.data(), extra.size(), frame, &err));
		CHECK(err == omm::DecodeError::LengthMismatch);
	}
	// Every error has a non-empty description; None is ok.
	CHECK(std::string(omm::decode_error_text(omm::DecodeError::None)) == "ok");
	CHECK(std::string(omm::decode_error_text(omm::DecodeError::BadMagic)).size() > 0);
	CHECK(std::string(omm::decode_error_text(omm::DecodeError::ProtocolMismatch)).size() > 0);
	CHECK(std::string(omm::decode_error_text(omm::DecodeError::PayloadTooLarge)).size() > 0);
	CHECK(std::string(omm::decode_error_text(omm::DecodeError::Truncated)).size() > 0);
}

void test_hello()
{
	const std::vector<uint8_t> plugin_hello =
		omm::build_hello(omm::ROLE_PLUGIN, "0.1.0", "33.0.3");
	omm::HelloInfo info;
	std::string why;
	CHECK(omm::parse_hello(plugin_hello, omm::ROLE_PLUGIN, info, why));
	CHECK(info.role == omm::ROLE_PLUGIN);
	CHECK(info.version == "0.1.0");
	CHECK(info.obs_version == "33.0.3");

	// Wrong expected role (app side rejects plugin HELLO when expecting app).
	CHECK(!omm::parse_hello(plugin_hello, omm::ROLE_APP, info, why));
	CHECK(!why.empty());
	// Wrong offered role (receiver expects app role but frame says plugin).
	const std::vector<uint8_t> app_hello = omm::build_hello(omm::ROLE_APP, "0.1.0-phase0", "");
	CHECK(omm::parse_hello(app_hello, omm::ROLE_APP, info, why));
	CHECK(info.role == omm::ROLE_APP);
	CHECK(info.version == "0.1.0-phase0");
	CHECK(info.obs_version.empty());
	CHECK(!omm::parse_hello(app_hello, omm::ROLE_PLUGIN, info, why));

	// Protocol mismatch.
	{
		std::vector<uint8_t> bad = plugin_hello;
		bad[0] = 2; // protocol u16 at offset 0
		CHECK(!omm::parse_hello(bad, omm::ROLE_PLUGIN, info, why));
		CHECK(why.find("protocol") != std::string::npos);
	}
	// Audio format rejections: sample_rate u32 @3, channels u8 @7, format u8 @8,
	// packet_frames u16 @9.
	{
		std::vector<uint8_t> bad = plugin_hello;
		bad[3] ^= 0x01;
		CHECK(!omm::parse_hello(bad, omm::ROLE_PLUGIN, info, why));
		CHECK(why.find("format") != std::string::npos);

		bad = plugin_hello;
		bad[7] = 1; // mono
		CHECK(!omm::parse_hello(bad, omm::ROLE_PLUGIN, info, why));

		bad = plugin_hello;
		bad[8] = 2; // not f32 interleaved
		CHECK(!omm::parse_hello(bad, omm::ROLE_PLUGIN, info, why));

		bad = plugin_hello;
		bad[9] = static_cast<uint8_t>((omm::PACKET_FRAMES + 1) & 0xff);
		CHECK(!omm::parse_hello(bad, omm::ROLE_PLUGIN, info, why));
	}
	// Truncated / malformed payloads.
	{
		CHECK(!omm::parse_hello({}, omm::ROLE_PLUGIN, info, why));
		std::vector<uint8_t> bad = plugin_hello;
		bad.resize(13); // missing version_len
		CHECK(!omm::parse_hello(bad, omm::ROLE_PLUGIN, info, why));
		bad = plugin_hello;
		bad.pop_back(); // missing last byte of obs version
		bad[13] = 255;  // version_len past end
		CHECK(!omm::parse_hello(bad, omm::ROLE_PLUGIN, info, why));
	}
}

void test_state()
{
	omm::StateInfo st;
	CHECK(omm::parse_state(omm::build_state(true, omm::ROUTE_PLUGIN), st));
	CHECK(st.streaming && st.route == omm::ROUTE_PLUGIN);

	CHECK(omm::parse_state(omm::build_state(false, omm::ROUTE_PLUGIN), st));
	CHECK(!st.streaming && st.route == omm::ROUTE_PLUGIN);

	// Streaming flag only means streaming when routed to the plugin.
	CHECK(omm::parse_state(omm::build_state(true, omm::ROUTE_CABLE), st));
	CHECK(!st.streaming && st.route == omm::ROUTE_CABLE);

	// Original wire bytes still parse: streaming=1, route=1, reserved=0.
	{
		std::vector<uint8_t> wire;
		omm::put_u8(wire, 1);
		omm::put_u8(wire, 1);
		omm::put_u16(wire, 0);
		CHECK(omm::parse_state(wire, st));
		CHECK(st.streaming && st.route == omm::ROUTE_PLUGIN);
	}
	for (size_t len = 0; len < 4; ++len)
		CHECK(!omm::parse_state(std::vector<uint8_t>(len, 0), st));
}

void test_audio()
{
	float samples[omm::AUDIO_SAMPLES];
	for (size_t i = 0; i < omm::AUDIO_SAMPLES; ++i)
		samples[i] = (i % 2 == 0 ? 1.0f : -1.0f) * static_cast<float>(i) * 0.001f;
	const std::vector<uint8_t> payload =
		omm::build_audio_payload(42, 960, samples);
	CHECK(payload.size() == omm::AUDIO_PAYLOAD_BYTES);

	omm::AudioPacket pkt;
	CHECK(omm::parse_audio(payload, pkt));
	CHECK(pkt.seq == 42);
	CHECK(pkt.sample_pos == 960);
	CHECK(pkt.frames == omm::PACKET_FRAMES);
	CHECK(pkt.flags == 0);
	for (size_t i = 0; i < omm::AUDIO_SAMPLES; ++i)
		CHECK(pkt.samples[i] == samples[i]);

	// Non-finite inputs are sanitized to zero, finite values preserved.
	samples[0] = std::numeric_limits<float>::quiet_NaN();
	samples[1] = std::numeric_limits<float>::infinity();
	samples[2] = -std::numeric_limits<float>::infinity();
	samples[3] = 0.25f;
	const std::vector<uint8_t> dirty =
		omm::build_audio_payload(7, 1, samples);
	CHECK(omm::parse_audio(dirty, pkt));
	CHECK(pkt.samples[0] == 0.0f);
	CHECK(pkt.samples[1] == 0.0f);
	CHECK(pkt.samples[2] == 0.0f);
	CHECK(pkt.samples[3] == 0.25f);
	CHECK(pkt.samples[4] == samples[4]);

	// Wrong frame count rejected (frames u16 at payload offset 16).
	{
		std::vector<uint8_t> bad = payload;
		bad[16] = static_cast<uint8_t>((omm::PACKET_FRAMES - 1) & 0xff);
		bad[17] = static_cast<uint8_t>((omm::PACKET_FRAMES - 1) >> 8);
		omm::AudioPacket rejected;
		CHECK(!omm::parse_audio(bad, rejected));
	}
	// Truncated header / payload rejected.
	for (size_t trim : {size_t(19), size_t(20), omm::AUDIO_PAYLOAD_BYTES - 4})
	{
		std::vector<uint8_t> bad = payload;
		bad.resize(trim);
		omm::AudioPacket rejected;
		CHECK(!omm::parse_audio(bad, rejected));
	}
	{
		std::vector<uint8_t> bad = payload;
		bad.pop_back();
		omm::AudioPacket rejected;
		CHECK(!omm::parse_audio(bad, rejected));
	}
	// Null sample source builds zeroed payload that still parses.
	{
		omm::AudioPacket zeroed;
		CHECK(omm::parse_audio(omm::build_audio_payload(0, 0, nullptr), zeroed));
		bool all_zero = true;
		for (float s : zeroed.samples)
			all_zero = all_zero && (s == 0.0f);
		CHECK(all_zero);
	}
}

void test_credit_status_nonce()
{
	uint16_t credits = 0;
	for (uint16_t v : {uint16_t(1), uint16_t(8), uint16_t(65535)}) {
		CHECK(omm::parse_credit(omm::build_credit(v), credits));
		CHECK(credits == v);
	}
	CHECK(!omm::parse_credit({}, credits));
	CHECK(!omm::parse_credit({1}, credits));

	omm::StatusInfo in;
	in.buffered = 3;
	in.capacity = omm::RING_PACKETS;
	in.underruns = 12;
	in.overflows = 4;
	in.reserved = 0;
	const std::vector<uint8_t> status_bytes = omm::build_status(in);
	CHECK(status_bytes.size() == 16);
	omm::StatusInfo out;
	CHECK(omm::parse_status(status_bytes, out));
	CHECK(out.buffered == 3 && out.capacity == omm::RING_PACKETS);
	CHECK(out.underruns == 12 && out.overflows == 4 && out.reserved == 0);
	for (size_t len = 0; len < 16; ++len)
		CHECK(!omm::parse_status(std::vector<uint8_t>(len, 0), out));

	uint64_t nonce = 0;
	const uint64_t sent = 0x0123456789ABCDEFULL;
	CHECK(omm::parse_nonce(omm::build_nonce_frame(sent), nonce));
	CHECK(nonce == sent);
	CHECK(!omm::parse_nonce({1, 2, 3}, nonce));
}

void test_ring()
{
	// stereo interleaved packet 960 floats
	float packet[omm::AUDIO_SAMPLES];
	float out[omm::AUDIO_SAMPLES];

	omm::PacketRing ring;
	CHECK(ring.buffered() == 0);
	CHECK(!ring.prefill_ready());
	// Not streaming: always silence and no state change.
	print_samples_value(packet, 1.0f);
	ring.push(packet);
	CHECK(ring.buffered() == 1);
	CHECK(ring.tick(false, out) == omm::PacketRing::Tick::Silence);
	CHECK(ring.buffered() == 1);
	ring.reset();

	// Prefill needs two packets, then drains one per tick, then one underrun.
	print_samples_value(packet, 10.0f);
	CHECK(!ring.push(packet));
	// Only one packet buffered: streaming tick stays silent (no prefill).
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Silence);
	CHECK(ring.buffered() == 1);
	print_samples_value(packet, 20.0f);
	CHECK(!ring.push(packet));
	CHECK(ring.buffered() == 2);
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Packet);
	CHECK(out[0] == 10.0f && out[omm::AUDIO_SAMPLES - 1] == 10.0f);
	CHECK(ring.prefill_ready());
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Packet);
	CHECK(out[0] == 20.0f);
	CHECK(ring.buffered() == 0);
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Underrun);
	CHECK(!ring.prefill_ready());
	// Subsequent empty ticks are plain silence, not repeated underruns.
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Silence);
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Silence);

	// Leaving streaming drops prefill so the next session prefills again.
	ring.reset();
	print_samples_value(packet, 30.0f);
	ring.push(packet);
	print_samples_value(packet, 40.0f);
	ring.push(packet);
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Packet); // prefills, pops 30
	CHECK(out[0] == 30.0f);
	CHECK(ring.buffered() == 1);
	ring.set_streaming(false);
	CHECK(!ring.prefill_ready());
	ring.set_streaming(true);
	// One packet left is not enough to re-prefill.
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Silence);
	print_samples_value(packet, 50.0f);
	ring.push(packet);
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Packet);
	CHECK(out[0] == 40.0f); // oldest kept packet pops first
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Packet);
	CHECK(out[0] == 50.0f);

	// Overflow drops the oldest packet (packet 0) and reports true.
	ring.reset();
	for (int i = 0; i < omm::RING_PACKETS; ++i) {
		print_samples_value(packet, static_cast<float>(i));
		CHECK(!ring.push(packet));
	}
	CHECK(ring.buffered() == omm::RING_PACKETS);
	print_samples_value(packet, 8.0f);
	CHECK(ring.push(packet)); // ring full: drops value 0
	CHECK(ring.buffered() == omm::RING_PACKETS);
	for (int expected = 1; expected <= 8; ++expected) {
		CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Packet);
		CHECK(out[0] == static_cast<float>(expected));
	}
	CHECK(ring.buffered() == 0);
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Underrun);

	// reset clears buffered data and prefill.
	ring.reset();
	print_samples_value(packet, 99.0f);
	ring.push(packet);
	ring.push(packet);
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Packet);
	ring.reset();
	CHECK(ring.buffered() == 0 && !ring.prefill_ready());
	CHECK(ring.tick(true, out) == omm::PacketRing::Tick::Silence);
}

void test_playout_clock()
{
	using omm::PlayoutClock;
	const uint64_t base = 1'000'000'000ULL;
	PlayoutClock clock(base);
	CHECK(clock.target() == base);

	// Normal cadence: slightly late fresh reads still stamp the exact 10 ms grid.
	uint64_t ts0 = clock.aim(base + 500'000); // 0.5 ms late
	CHECK(ts0 == base);
	CHECK(clock.target() == base + PlayoutClock::TICK_NS);
	uint64_t ts1 = clock.aim(base + PlayoutClock::TICK_NS + 300'000);
	CHECK(ts1 == base + PlayoutClock::TICK_NS);
	uint64_t ts2 = clock.aim(base + 2 * PlayoutClock::TICK_NS + 700'000);
	CHECK(ts2 == base + 2 * PlayoutClock::TICK_NS);
	CHECK(ts1 - ts0 == PlayoutClock::TICK_NS);
	CHECK(ts2 - ts1 == PlayoutClock::TICK_NS);

	// Slightly early wake: timestamp stays on the grid (never backward).
	uint64_t ts3 = clock.aim(base + 3 * PlayoutClock::TICK_NS - 200'000);
	CHECK(ts3 == base + 3 * PlayoutClock::TICK_NS);
	CHECK(ts3 > ts2);

	// Late by exactly the threshold does not resync.
	const uint64_t target4 = base + 4 * PlayoutClock::TICK_NS;
	uint64_t ts4 = clock.aim(target4 + PlayoutClock::STALL_RESYNC_NS);
	CHECK(ts4 == target4);
	CHECK(clock.target() == target4 + PlayoutClock::TICK_NS);

	// Stall > 20 ms resyncs the grid to the fresh clock read; following ticks
	// stay aligned to real time instead of lagging behind permanently.
	const uint64_t stall_now = target4 + 1'500'000'000ULL; // 1.5 s stall
	uint64_t ts5 = clock.aim(stall_now);
	CHECK(ts5 == stall_now);
	CHECK(ts5 > ts4);
	CHECK(clock.target() == stall_now + PlayoutClock::TICK_NS);
	uint64_t ts6 = clock.aim(stall_now + PlayoutClock::TICK_NS + 400'000);
	CHECK(ts6 == stall_now + PlayoutClock::TICK_NS);
	CHECK(ts6 - ts5 == PlayoutClock::TICK_NS);
	uint64_t ts7 = clock.aim(stall_now + 2 * PlayoutClock::TICK_NS + 100'000);
	CHECK(ts7 == stall_now + 2 * PlayoutClock::TICK_NS);
	CHECK(ts7 - ts6 == PlayoutClock::TICK_NS);
	// Not still stuck on the pre-stall base + tick grid.
	CHECK(ts5 - ts4 >= 1'000'000'000ULL);

	// A second stall resyncs again, monotonically.
	const uint64_t stall2 = stall_now + 5'000'000'000ULL;
	uint64_t ts8 = clock.aim(stall2);
	CHECK(ts8 == stall2);
	CHECK(ts8 > ts7);
	uint64_t ts9 = clock.aim(stall2 + PlayoutClock::TICK_NS + 100'000);
	CHECK(ts9 == stall2 + PlayoutClock::TICK_NS);
	CHECK(ts9 - ts8 == PlayoutClock::TICK_NS);

	// Reset re-bases the grid.
	clock.reset(42);
	CHECK(clock.target() == 42);
	CHECK(clock.aim(43) == 42);
	CHECK(clock.target() == 42 + PlayoutClock::TICK_NS);
}

} // namespace

int main()
{
	test_frame_roundtrip();
	test_hello();
	test_state();
	test_audio();
	test_credit_status_nonce();
	test_ring();
	test_playout_clock();

	if (g_failures == 0) {
		std::printf("plugin host tests: %d checks passed\n", g_checks);
		return 0;
	}
	std::printf("plugin host tests: %d of %d checks FAILED\n", g_failures, g_checks);
	return 1;
}
