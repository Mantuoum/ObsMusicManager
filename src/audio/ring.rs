//! Single-producer / single-consumer stereo sample ring between the mixer and
//! the WASAPI render thread.
//!
//! Fixed capacity (no allocation after `new`); on overflow the oldest frames
//! are dropped so the output stays near-live instead of growing or blocking
//! the mixer. Whole stereo frames only: a partial trailing frame is ignored on
//! push and a stray sample can never desynchronise left/right on pop.

use std::collections::VecDeque;
use std::sync::Mutex;

use super::CHANNELS;

pub(crate) struct Ring {
    queue: Mutex<VecDeque<f32>>,
    capacity_samples: usize,
}

impl Ring {
    /// Creates a ring holding `capacity_frames` interleaved stereo frames.
    pub(crate) fn new(capacity_frames: usize) -> Self {
        let capacity_frames = capacity_frames.max(1);
        let capacity_samples = capacity_frames * CHANNELS;
        Self {
            queue: Mutex::new(VecDeque::with_capacity(capacity_samples)),
            capacity_samples,
        }
    }

    #[cfg(test)]
    pub(crate) fn capacity_frames(&self) -> usize {
        self.capacity_samples / CHANNELS
    }

    /// Appends whole frames, dropping the oldest queued frames when the ring
    /// would overflow. A slice longer than the whole ring keeps its newest tail.
    pub(crate) fn push(&self, samples: &[f32]) {
        let whole = samples.len() / CHANNELS * CHANNELS;
        let samples = &samples[..whole];
        if samples.is_empty() {
            return;
        }
        let mut queue = match self.queue.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        let incoming = if samples.len() > self.capacity_samples {
            &samples[samples.len() - self.capacity_samples..]
        } else {
            samples
        };
        let total = queue.len() + incoming.len();
        if total > self.capacity_samples {
            let excess = total - self.capacity_samples;
            queue.drain(..excess);
        }
        queue.extend(incoming.iter().copied());
    }

    /// Moves up to `max_frames` frames to the back of `out`; returns frames moved.
    pub(crate) fn pop_into(&self, out: &mut VecDeque<f32>, max_frames: usize) -> usize {
        if max_frames == 0 {
            return 0;
        }
        let mut queue = match self.queue.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        // Whole frames only. A queue length that is not a multiple of CHANNELS
        // cannot be aligned; the stray tail sample is dropped rather than carried.
        let stray = queue.len() % CHANNELS;
        if stray != 0 {
            let keep = queue.len() - stray;
            queue.truncate(keep);
        }
        let frames = max_frames.min(queue.len() / CHANNELS);
        for _ in 0..frames * CHANNELS {
            if let Some(sample) = queue.pop_front() {
                out.push_back(sample);
            }
        }
        frames
    }

    /// Moves up to `out.len() / CHANNELS` whole frames into `out` from its
    /// front; returns the number of frames moved. Samples after the moved
    /// frames are left untouched, so a caller that needs zero padding must
    /// clear the slice first. Like [`Self::pop_into`], a stray trailing sample
    /// is dropped rather than allowed to shift left/right alignment.
    pub(crate) fn pop_slice(&self, out: &mut [f32]) -> usize {
        let max_frames = out.len() / CHANNELS;
        if max_frames == 0 {
            return 0;
        }
        let mut queue = match self.queue.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        let stray = queue.len() % CHANNELS;
        if stray != 0 {
            let keep = queue.len() - stray;
            queue.truncate(keep);
        }
        let frames = max_frames.min(queue.len() / CHANNELS);
        let samples = frames * CHANNELS;
        for slot in &mut out[..samples] {
            if let Some(sample) = queue.pop_front() {
                *slot = sample;
            }
        }
        frames
    }

    pub(crate) fn is_empty(&self) -> bool {
        let queue = match self.queue.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        // A stray trailing sample is not a frame, so a queue holding only that
        // is effectively empty.
        queue.len() < CHANNELS
    }

    pub(crate) fn clear(&self) {
        let mut queue = match self.queue.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        queue.clear();
    }

    #[cfg(test)]
    pub(crate) fn buffered_frames(&self) -> usize {
        let queue = match self.queue.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        queue.len() / CHANNELS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(values: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(values.len() * CHANNELS);
        for &value in values {
            out.push(value);
            out.push(-value);
        }
        out
    }

    fn popped(ring: &Ring, max_frames: usize) -> Vec<f32> {
        let mut out = VecDeque::new();
        ring.pop_into(&mut out, max_frames);
        out.into_iter().collect()
    }

    #[test]
    fn push_and_pop_preserve_frame_order() {
        let ring = Ring::new(4);
        ring.push(&frames(&[1.0, 2.0]));
        ring.push(&frames(&[3.0]));
        assert_eq!(ring.buffered_frames(), 3);

        let mut out = VecDeque::new();
        assert_eq!(ring.pop_into(&mut out, 2), 2);
        let got: Vec<f32> = out.into_iter().collect();
        assert_eq!(got, frames(&[1.0, 2.0]));
        assert_eq!(ring.buffered_frames(), 1);
        assert_eq!(popped(&ring, 10), frames(&[3.0]));
        assert_eq!(ring.buffered_frames(), 0);
    }

    #[test]
    fn overflow_drops_the_oldest_frames() {
        let ring = Ring::new(4);
        ring.push(&frames(&[1.0, 2.0, 3.0]));
        ring.push(&frames(&[4.0, 5.0]));
        assert_eq!(ring.buffered_frames(), 4);
        assert_eq!(popped(&ring, 4), frames(&[2.0, 3.0, 4.0, 5.0]));
    }

    #[test]
    fn a_push_larger_than_the_ring_keeps_the_newest_tail() {
        let ring = Ring::new(3);
        ring.push(&frames(&[1.0, 2.0, 3.0, 4.0, 5.0]));
        assert_eq!(ring.buffered_frames(), 3);
        assert_eq!(popped(&ring, 10), frames(&[3.0, 4.0, 5.0]));
    }

    #[test]
    fn pop_respects_max_frames_and_leaves_the_rest_queued() {
        let ring = Ring::new(8);
        ring.push(&frames(&[1.0, 2.0, 3.0, 4.0, 5.0]));
        assert_eq!(popped(&ring, 2), frames(&[1.0, 2.0]));
        assert_eq!(ring.buffered_frames(), 3);
        assert_eq!(popped(&ring, 10), frames(&[3.0, 4.0, 5.0]));
        assert_eq!(ring.buffered_frames(), 0);
    }

    #[test]
    fn odd_sample_slices_keep_whole_frames_only() {
        let ring = Ring::new(4);
        // Five samples = two complete frames plus a stray sample that is dropped.
        ring.push(&[0.1, 0.2, 0.3, 0.4, 0.5]);
        assert_eq!(ring.buffered_frames(), 2);
        assert_eq!(popped(&ring, 4), vec![0.1, 0.2, 0.3, 0.4]);

        // Frame alignment survives: the next frame pops as (L, R).
        ring.push(&[0.6, 0.7]);
        assert_eq!(popped(&ring, 4), vec![0.6, 0.7]);
    }

    #[test]
    fn clear_empties_the_ring() {
        let ring = Ring::new(4);
        ring.push(&frames(&[1.0, 2.0, 3.0]));
        ring.clear();
        assert_eq!(ring.buffered_frames(), 0);
        assert!(popped(&ring, 4).is_empty());
    }

    #[test]
    fn zero_max_frames_moves_nothing() {
        let ring = Ring::new(4);
        ring.push(&frames(&[1.0, 2.0]));
        let mut out = VecDeque::new();
        assert_eq!(ring.pop_into(&mut out, 0), 0);
        assert!(out.is_empty());
        assert_eq!(ring.buffered_frames(), 2);
    }

    #[test]
    fn capacity_frames_reports_whole_frames() {
        let ring = Ring::new(7200);
        assert_eq!(ring.capacity_frames(), 7200);
        // Zero capacity is clamped to one frame so the ring can never be a black hole.
        assert_eq!(Ring::new(0).capacity_frames(), 1);
    }
}
