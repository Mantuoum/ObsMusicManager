// Obs Music Manager — 100 Hz playout timestamp clock for the OBS plugin.
// Pure C++17 so the cadence and stall-resync rules are host-testable.
//
// Timestamps are derived from `next_tick` (not a fixed base + tick_count), and
// the playout thread passes a clock value read *after* waiting to `next_tick`.
// A stall of more than 20 ms resyncs the grid to that fresh time so later
// timestamps stay aligned with real time instead of lagging permanently.
//
// Copyright (C) 2026 Obs Music Manager contributors
// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once

#include <cstdint>

namespace omm {

struct PlayoutClock {
	static constexpr uint64_t TICK_NS = 10'000'000ULL; // 10 ms / 480 frames at 48 kHz
	static constexpr uint64_t STALL_RESYNC_NS = 20'000'000ULL;

	uint64_t next_tick = 0;

	PlayoutClock() = default;
	explicit PlayoutClock(uint64_t start_ns) : next_tick(start_ns) {}

	void reset(uint64_t now_ns)
	{
		next_tick = now_ns;
	}

	// Timestamp the current tick will be stamped with / wait target.
	uint64_t target() const
	{
		return next_tick;
	}

	// Advance one tick using a fresh monotonic clock reading taken AFTER waiting
	// to target(). Returns the timestamp for this tick. Normal cadence keeps the
	// exact 10 ms grid; a late wake of more than 20 ms resyncs to fresh_now_ns.
	uint64_t aim(uint64_t fresh_now_ns)
	{
		if (fresh_now_ns > next_tick &&
		    fresh_now_ns - next_tick > STALL_RESYNC_NS)
			next_tick = fresh_now_ns;
		const uint64_t timestamp = next_tick;
		next_tick += TICK_NS;
		return timestamp;
	}
};

} // namespace omm
