// Obs Music Manager — jitter-buffer ring and prefill/underrun policy for the
// OBS plugin playout thread. Pure C++17 (no locking; callers guard with a mutex).
//
// Copyright (C) 2026 Obs Music Manager contributors
// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once

#include "protocol.h"

#include <cstring>

namespace omm {

class PacketRing {
public:
	enum class Tick {
		Packet, // copied one packet to out
		Silence, // silence, no underrun transition
		Underrun, // prefill ran empty: output silence and count an underrun
	};

	// Pushes one packet. If the ring is full the oldest packet is dropped and
	// true is returned so the caller can count an overflow.
	bool push(const float *samples)
	{
		bool dropped = false;
		if (count_ >= RING_PACKETS) {
			head_ = (head_ + 1) % RING_PACKETS;
			--count_;
			dropped = true;
		}
		const int tail = (head_ + count_) % RING_PACKETS;
		std::memcpy(slots_[tail], samples, sizeof(slots_[tail]));
		++count_;
		return dropped;
	}

	void reset()
	{
		head_ = 0;
		count_ = 0;
		prefill_ = false;
	}

	// Leaves streaming: the next streaming session must prefill again.
	void set_streaming(bool streaming)
	{
		if (!streaming)
			prefill_ = false;
	}

	// Playout step. With streaming active it waits for two buffered packets,
	// then pops one per tick; an empty prefilled ring reports an underrun once
	// and drops back to non-prefilled silence.
	Tick tick(bool streaming, float *out)
	{
		if (!streaming)
			return Tick::Silence;
		if (!prefill_) {
			if (count_ >= 2)
				prefill_ = true;
		}
		if (prefill_ && count_ > 0) {
			std::memcpy(out, slots_[head_], sizeof(slots_[head_]));
			head_ = (head_ + 1) % RING_PACKETS;
			--count_;
			return Tick::Packet;
		}
		if (prefill_ && count_ == 0) {
			prefill_ = false;
			return Tick::Underrun;
		}
		return Tick::Silence;
	}

	int buffered() const
	{
		return count_;
	}
	bool prefill_ready() const
	{
		return prefill_;
	}

private:
	float slots_[RING_PACKETS][AUDIO_SAMPLES] = {};
	int head_ = 0;
	int count_ = 0;
	bool prefill_ = false;
};

} // namespace omm
