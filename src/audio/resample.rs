//! Linear resampling from the canonical 48 kHz stereo stream to the device mix
//! rate, inside the WASAPI render thread.
//!
//! The resampler owns a small carry queue of unconsumed 48 kHz source frames
//! (filled from the [`Ring`]) and a fractional read position, so the output is
//! independent of how the source was chunked and of how the device calls in.
//! When the ring runs dry, the missing part of a device period is rendered as
//! silence and the timeline resets, so fresh audio resumes at its first frame
//! instead of being skipped as stale.

use std::collections::VecDeque;

use super::ring::Ring;
use super::{CHANNELS, SAMPLE_RATE};

/// Upper bound on frames pulled from the ring per fill step (one lock hold).
const MAX_PULL_FRAMES: usize = 4096;

pub(crate) struct DeviceResampler {
    /// Source (48 kHz) frames per device frame: 48000 / device_rate.
    step: f64,
    /// Fractional frame index of the next output frame in `pending`.
    position: f64,
    /// Interleaved stereo 48 kHz source frames not yet consumed.
    pending: VecDeque<f32>,
}

impl DeviceResampler {
    pub(crate) fn new(device_rate: u32) -> Self {
        let rate = if device_rate == 0 {
            SAMPLE_RATE
        } else {
            device_rate
        };
        Self {
            step: SAMPLE_RATE as f64 / rate as f64,
            position: 0.0,
            pending: VecDeque::new(),
        }
    }

    /// Renders `frames` device frames (interleaved stereo) into `out`, pulling
    /// source frames from `ring` as needed. Missing source renders as silence.
    /// `out` must hold at least `frames * CHANNELS` samples.
    pub(crate) fn render(&mut self, ring: &Ring, out: &mut [f32], frames: usize) {
        let frames = frames.min(out.len() / CHANNELS);
        if frames == 0 {
            return;
        }

        // Fill enough source frames for every interpolation endpoint this
        // period touches (plus the two lookahead frames the position may reach).
        let needed = (self.position + frames as f64 * self.step).ceil() as usize + 2;
        while self.pending.len() / CHANNELS < needed {
            let want = (needed - self.pending.len() / CHANNELS).min(MAX_PULL_FRAMES);
            if ring.pop_into(&mut self.pending, want) == 0 {
                break;
            }
        }

        let available = self.pending.len() / CHANNELS;
        for frame in 0..frames {
            let index = self.position as usize;
            let frac = (self.position - index as f64) as f32;
            let (left, right) = if index + 1 < available {
                let a = index * CHANNELS;
                let b = a + CHANNELS;
                (
                    self.pending[a] + (self.pending[b] - self.pending[a]) * frac,
                    self.pending[a + 1] + (self.pending[b + 1] - self.pending[a + 1]) * frac,
                )
            } else if index < available {
                // Last frame without its right neighbour yet: hold it for the
                // fractional window; the frames after it are silence.
                (
                    self.pending[index * CHANNELS],
                    self.pending[index * CHANNELS + 1],
                )
            } else {
                (0.0, 0.0)
            };
            out[frame * CHANNELS] = left;
            out[frame * CHANNELS + 1] = right;
            self.position += self.step;
        }

        // Drop source frames that lie entirely behind the read position; the
        // frame at `floor(position)` is kept as the left endpoint of the next
        // interpolation.
        let keep_from = (self.position.floor() as usize).min(available);
        if keep_from > 0 {
            self.pending.drain(..keep_from * CHANNELS);
            self.position -= keep_from as f64;
        }
        // An empty carry queue has no timeline to hold on to: start the next
        // arriving frame at position 0 instead of skipping it.
        if self.pending.len() < CHANNELS {
            self.pending.clear();
            self.position = 0.0;
        }
    }

    #[cfg(test)]
    fn buffered_frames(&self) -> usize {
        self.pending.len() / CHANNELS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_frames(frames: usize, rate: f64, hz: f32, amp: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * CHANNELS);
        for i in 0..frames {
            let t = (i as f32 / rate as f32) * hz * std::f32::consts::TAU;
            // Distinct left/right phase so an L/R mix-up is caught too.
            out.push(t.sin() * amp);
            out.push((t + 0.5).sin() * amp);
        }
        out
    }

    #[test]
    fn a_48k_device_is_a_passthrough() {
        let ring = Ring::new(4096);
        let source = sine_frames(480, 48_000.0, 440.0, 0.5);
        ring.push(&source);

        let mut resampler = DeviceResampler::new(48_000);
        let mut out = vec![0.0f32; 480 * CHANNELS];
        // Render in two device periods to exercise the carry path.
        resampler.render(&ring, &mut out[..240 * CHANNELS], 240);
        resampler.render(&ring, &mut out[240 * CHANNELS..], 240);

        assert_eq!(out, source);
        assert!(resampler.buffered_frames() <= 2);
    }

    #[test]
    fn a_44k1_device_resamples_with_linear_interpolation() {
        let source_frames = 4800usize; // 0.1 s at 48 kHz
        let source = sine_frames(source_frames, 48_000.0, 440.0, 0.5);
        let ring = Ring::new(8192);
        ring.push(&source);

        let step = 48_000.0f64 / 44_100.0;
        let mut resampler = DeviceResampler::new(44_100);
        let mut out: Vec<f32> = Vec::new();
        let mut buf = vec![0.0f32; 441 * CHANNELS];
        // 441 frames = 10 ms at 44.1 kHz; render 12 periods (0.12 s) to drain.
        for _ in 0..12 {
            resampler.render(&ring, &mut buf, 441);
            out.extend_from_slice(&buf);
        }

        let out_frames = out.len() / CHANNELS;
        let expected_frames = (source_frames as f64 / step).round() as usize;
        assert!(
            out_frames >= expected_frames,
            "rendered {out_frames} frames, expected at least {expected_frames}"
        );

        // Interior frames (well clear of the source boundary, so both
        // interpolation endpoints exist) must equal the exact linear
        // interpolation of the source.
        let interior = expected_frames - 2;
        for i in 0..interior {
            let t = i as f64 * step;
            let i0 = t.floor() as usize;
            let frac = (t - i0 as f64) as f32;
            let a = i0 * CHANNELS;
            let b = a + CHANNELS;
            let want_l = source[a] + (source[b] - source[a]) * frac;
            let want_r = source[a + 1] + (source[b + 1] - source[a + 1]) * frac;
            let got_l = out[i * CHANNELS];
            let got_r = out[i * CHANNELS + 1];
            assert!(
                (got_l - want_l).abs() < 1e-5,
                "frame {i} L: {got_l} vs {want_l}"
            );
            assert!(
                (got_r - want_r).abs() < 1e-5,
                "frame {i} R: {got_r} vs {want_r}"
            );
        }
        // Tail past the source is silence, never NaN or stale garbage. The one
        // boundary frame may hold the final source sample (position rounding).
        for i in expected_frames + 1..out_frames {
            assert_eq!(out[i * CHANNELS], 0.0);
            assert_eq!(out[i * CHANNELS + 1], 0.0);
        }
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn output_is_independent_of_device_period_size() {
        let source = sine_frames(2400, 48_000.0, 330.0, 0.4);
        // 2400 source frames at 32 kHz become 1600 device frames; render a
        // little past the end so both runs include the silent tail.
        let total_frames = 2000usize;

        let run = |period: usize| -> Vec<f32> {
            let ring = Ring::new(8192);
            ring.push(&source);
            let mut resampler = DeviceResampler::new(32_000);
            let mut out = Vec::new();
            let mut buf = vec![0.0f32; period * CHANNELS];
            while out.len() / CHANNELS < total_frames {
                resampler.render(&ring, &mut buf, period);
                out.extend_from_slice(&buf);
            }
            out.truncate(total_frames * CHANNELS);
            out
        };

        let a = run(160); // 5 ms at 32 kHz
        let b = run(352); // 11 ms at 32 kHz
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
            assert!((x - y).abs() < 1e-6, "sample {i}: {x} vs {y}");
        }
    }

    #[test]
    fn a_96k_device_doubles_the_frame_count() {
        let ring = Ring::new(2048);
        let source = sine_frames(480, 48_000.0, 1000.0, 0.5);
        ring.push(&source);

        let mut resampler = DeviceResampler::new(96_000);
        let mut out = vec![0.0f32; 960 * CHANNELS];
        resampler.render(&ring, &mut out, 960);

        // Step is 0.5: even output frames land exactly on source frames.
        for i in 0..480 {
            let a = i * CHANNELS;
            let b = (i * 2) * CHANNELS;
            assert!((out[b] - source[a]).abs() < 1e-6);
            assert!((out[b + 1] - source[a + 1]).abs() < 1e-6);
        }
        // Odd output frames interpolate between neighbours.
        let mid_l = (source[0] + source[2]) * 0.5;
        assert!((out[CHANNELS] - mid_l).abs() < 1e-6);
    }

    #[test]
    fn an_empty_ring_renders_silence() {
        let ring = Ring::new(64);
        let mut resampler = DeviceResampler::new(44_100);
        let mut out = vec![1.0f32; 200 * CHANNELS];
        resampler.render(&ring, &mut out, 200);
        assert!(out.iter().all(|s| *s == 0.0));
        assert_eq!(resampler.buffered_frames(), 0);
    }

    #[test]
    fn audio_after_an_underrun_starts_at_its_first_frame() {
        let ring = Ring::new(4096);
        let mut resampler = DeviceResampler::new(48_000);
        let mut out = vec![0.0f32; 240 * CHANNELS];

        // Two periods of silence (ring empty).
        resampler.render(&ring, &mut out, 240);
        resampler.render(&ring, &mut out, 240);
        assert!(out.iter().all(|s| *s == 0.0));

        // Data arrives later: it must play from its very first frame, not be
        // treated as stale behind a grown read position.
        let mut source = vec![0.0f32; 240 * CHANNELS];
        source[0] = 0.75;
        source[1] = -0.5;
        ring.push(&source);
        resampler.render(&ring, &mut out, 240);
        assert_eq!(out[0], 0.75);
        assert_eq!(out[1], -0.5);
    }

    #[test]
    fn an_underrun_mid_stream_inserts_silence_without_skipping_source() {
        let ring = Ring::new(4096);
        let mut resampler = DeviceResampler::new(48_000);
        let mut out = vec![0.0f32; 240 * CHANNELS];

        // 100 frames available, device asks for 240: first 100 play, rest is silence.
        let mut first = vec![0.1f32; 100 * CHANNELS];
        first[0] = 0.25;
        ring.push(&first);
        resampler.render(&ring, &mut out, 240);
        assert_eq!(out[0], 0.25);
        assert_eq!(out[99 * CHANNELS], 0.1);
        assert_eq!(out[100 * CHANNELS], 0.0);
        assert_eq!(resampler.buffered_frames(), 0);

        // Next period with data plays that data from its start.
        let mut second = vec![0.0f32; 240 * CHANNELS];
        second[0] = -0.75;
        ring.push(&second);
        resampler.render(&ring, &mut out, 240);
        assert_eq!(out[0], -0.75);
    }

    #[test]
    fn a_zero_rate_falls_back_to_passthrough_instead_of_dividing() {
        let ring = Ring::new(64);
        ring.push(&[0.25f32, -0.25, 0.5, -0.5]);
        let mut resampler = DeviceResampler::new(0);
        let mut out = vec![0.0f32; 2 * CHANNELS];
        resampler.render(&ring, &mut out, 2);
        assert_eq!(out, vec![0.25, -0.25, 0.5, -0.5]);
    }
}
