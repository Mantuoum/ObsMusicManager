use super::*;
use crossbeam_channel::{bounded, unbounded};

struct Fixture {
    core: MixerCore,
    frames: Arc<AtomicU64>,
    voice_token: Arc<AtomicU64>,
    ev_rx: Receiver<AudioEvent>,
}

fn fixture() -> Fixture {
    let (ev_tx, ev_rx) = unbounded();
    let frames = Arc::new(AtomicU64::new(0));
    let voice_token = Arc::new(AtomicU64::new(0));
    let core = MixerCore::new(Arc::clone(&frames), Arc::clone(&voice_token), ev_tx);
    Fixture {
        core,
        frames,
        voice_token,
        ev_rx,
    }
}

impl Fixture {
    fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    fn token(&self) -> u64 {
        self.voice_token.load(Ordering::Relaxed)
    }

    fn ended_events(&self) -> usize {
        let mut ended = 0;
        while let Ok(event) = self.ev_rx.try_recv() {
            if matches!(event, AudioEvent::TrackEnded { .. }) {
                ended += 1;
            }
        }
        ended
    }

    /// Renders `chunks` mixer chunks, appending every rendered chunk to the sink.
    fn render(&mut self, chunks: usize, sink: &mut Vec<f32>) -> Vec<f32> {
        let mut buf = vec![0.0f32; MIX_CHUNK_FRAMES * CHANNELS];
        let mut last = Vec::new();
        for _ in 0..chunks {
            self.core.render(&mut buf);
            sink.extend_from_slice(&buf);
            last = buf.clone();
        }
        last
    }
}

/// Interleaved stereo frames with a constant (left, right) value.
fn stereo(frames: usize, left: f32, right: f32) -> Vec<f32> {
    let mut samples = Vec::with_capacity(frames * CHANNELS);
    for _ in 0..frames {
        samples.push(left);
        samples.push(right);
    }
    samples
}

/// Interleaved stereo frames whose value is `frame_index / 1000` on both
/// channels, so each frame's absolute source position is identifiable.
fn ramp(frames: usize) -> Vec<f32> {
    let mut samples = Vec::with_capacity(frames * CHANNELS);
    for i in 0..frames {
        let value = i as f32 / 1000.0;
        samples.push(value);
        samples.push(value);
    }
    samples
}

fn chunk_of(frames: usize, left: f32, right: f32) -> StreamMsg {
    StreamMsg::Chunk {
        samples: stereo(frames, left, right),
    }
}

#[test]
fn chunks_are_consumed_into_expected_frames_and_end_fires_once() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    assert!(!fx.core.play(rx), "no voice was active yet");
    tx.send(StreamMsg::Chunk {
        samples: stereo(1024, 0.5, -0.25),
    })
    .unwrap();
    tx.send(StreamMsg::Chunk {
        samples: stereo(500, 0.25, 0.25),
    })
    .unwrap();
    tx.send(StreamMsg::End).unwrap();

    // 1024 + 500 = 1524 frames = 6 full 240-frame chunks + 84 frames.
    let mut sink = Vec::new();
    let first = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240, "first 240-frame chunk consumed");
    assert_eq!(fx.ended_events(), 0, "end not reached after one chunk");

    fx.render(5, &mut sink);
    assert_eq!(fx.frames(), 1440);
    assert_eq!(fx.ended_events(), 0, "end not reached while samples remain");

    let seventh = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 1524, "every sample of both chunks consumed");
    assert_eq!(fx.ended_events(), 1, "TrackEnded fires exactly once");
    assert!(!fx.core.has_voice(), "voice goes idle after the end");
    // The rest of the finishing chunk is silence.
    assert!(seventh[84 * 2..].iter().all(|s| *s == 0.0));

    // Idle renders are silent and never re-emit TrackEnded.
    let eighth = fx.render(1, &mut sink);
    assert!(eighth.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);
    assert_eq!(fx.frames(), 1524, "progress freezes after the end");

    // Interior samples keep left/right and the source values unmodified.
    // Frame 300 sits well past the fade-in and before the final fade.
    assert!((sink[300 * 2] - 0.5).abs() < 1e-6);
    assert!((sink[300 * 2 + 1] + 0.25).abs() < 1e-6);
    // Frame 1030 is the second chunk, before its natural end fade begins
    // (500 frames remain there, so the fade starts 20 frames into it).
    assert!((sink[1030 * 2] - 0.25).abs() < 1e-6);
    // Fade-in starts at zero and ramps up.
    assert_eq!(first[0], 0.0);
    assert!(first[2] > 0.0 && first[2] < first[2 * 100]);
    // Natural end fade: the last frame is almost zero, and the tail decreases.
    let last = 1524 - 1;
    assert!((sink[last * 2] - 0.25 / FADE_OUT_FRAMES as f32).abs() < 1e-6);
    assert!(sink[last * 2].abs() < sink[(last - 1) * 2].abs());
}

#[test]
fn frames_played_resets_on_play() {
    let mut fx = fixture();
    let (tx1, rx1) = bounded(8);
    fx.core.play(rx1);
    tx1.send(chunk_of(1000, 0.5, 0.5)).unwrap();

    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 480);

    let (tx2, rx2) = bounded(8);
    assert!(
        fx.core.play(rx2),
        "playing while a voice was active reports replacement"
    );
    assert_eq!(fx.frames(), 0, "frames_played resets on Play");
    assert_eq!(
        fx.ended_events(),
        0,
        "replacing a voice emits no TrackEnded"
    );
    assert!(
        tx1.send(chunk_of(10, 0.5, 0.5)).is_err(),
        "old voice dropped its receiver"
    );

    tx2.send(chunk_of(600, 0.5, 0.5)).unwrap();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240, "new voice counts from zero");
}

#[test]
fn paused_consumes_nothing_and_resume_continues() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(StreamMsg::Chunk {
        samples: ramp(1000),
    })
    .unwrap();
    tx.send(StreamMsg::End).unwrap();

    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 480);

    fx.core.set_paused(true);
    let paused = fx.render(3, &mut sink);
    assert!(paused.iter().all(|s| *s == 0.0), "paused output is silence");
    assert_eq!(fx.frames(), 480, "paused does not advance frames_played");
    assert!(fx.core.has_voice(), "paused keeps the voice");
    assert_eq!(fx.ended_events(), 0);

    fx.core.set_paused(false);
    let resumed = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 720, "resume continues from the same frame");
    // Source frame 480 is the next one consumed (ramp value 480/1000).
    assert!((resumed[0] - 480.0 / 1000.0).abs() < 1e-6);
    assert!((resumed[2] - 481.0 / 1000.0).abs() < 1e-6);
}

#[test]
fn stop_fades_out_drops_the_voice_and_emits_track_ended_once() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();

    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);

    fx.core.stop();
    // 480-frame fade = two 240-frame chunks, then finish.
    let fade_a = fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 0, "fade not done after one chunk");
    assert_eq!(fx.frames(), 480);
    assert!(
        fade_a[0] > 0.0,
        "fade starts from full level (envelope 480/480)"
    );
    assert!(
        fade_a[0] > fade_a[200 * 2],
        "envelope decreases during the fade"
    );

    let fade_b = fx.render(1, &mut sink);
    assert_eq!(
        fx.ended_events(),
        1,
        "TrackEnded fires once the fade drains"
    );
    assert!(!fx.core.has_voice());
    assert_eq!(fx.frames(), 720, "fade frames count as consumed");
    let last = fade_b[(MIX_CHUNK_FRAMES - 1) * 2];
    assert!(
        (last - 0.5 / FADE_OUT_FRAMES as f32).abs() < 1e-5,
        "fade reaches near zero: {last}"
    );

    // Idle afterwards: silence, no repeat events, a second Stop is a no-op.
    let after = fx.render(2, &mut sink);
    assert!(after.iter().all(|s| *s == 0.0));
    fx.core.stop();
    assert_eq!(fx.ended_events(), 0, "Stop while idle emits nothing");
    assert!(
        tx.send(chunk_of(10, 0.5, 0.5)).is_err(),
        "voice receiver was dropped"
    );
}

#[test]
fn stop_while_paused_drops_the_voice_and_emits_track_ended_once() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(2000, 0.5, 0.5)).unwrap();

    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    fx.core.set_paused(true);
    fx.render(2, &mut sink);

    fx.core.stop();
    assert_eq!(fx.ended_events(), 1, "stop while paused ends immediately");
    assert!(!fx.core.has_voice());
    assert_eq!(fx.frames(), 240, "no frames were consumed while paused");

    let after = fx.render(1, &mut sink);
    assert!(after.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);

    // Stop cleared the pause gate: the next Play sounds without SetPaused(false).
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let played = fx.render(1, &mut sink);
    assert!(played.iter().any(|s| s.abs() > 0.0));
}

#[test]
fn a_disconnected_channel_counts_as_end() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(100, 0.5, 0.5)).unwrap();
    drop(tx); // decoder thread died without sending End

    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 100);
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
}

#[test]
fn underrun_yields_silence_without_finishing() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(100, 0.5, 0.5)).unwrap();

    let mut sink = Vec::new();
    let first = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 100, "only the available frames are consumed");
    assert!(
        first[100 * 2..].iter().all(|s| *s == 0.0),
        "underrun is silence"
    );
    assert_eq!(fx.ended_events(), 0, "underrun is not an end");
    assert!(fx.core.has_voice());

    let second = fx.render(2, &mut sink);
    assert!(second.iter().all(|s| *s == 0.0));
    assert_eq!(fx.frames(), 100, "no progress while starved");
    assert_eq!(fx.ended_events(), 0);

    // The stream resumes where it left off and then ends normally.
    tx.send(chunk_of(50, 0.5, 0.5)).unwrap();
    tx.send(StreamMsg::End).unwrap();
    let third = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 150);
    assert_eq!(fx.ended_events(), 1);
    assert!(third[0] > 0.0, "buffered frames resume after the underrun");
}

#[test]
fn end_in_the_middle_of_a_chunk_finishes_at_the_last_frame() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(300, 0.5, 0.5)).unwrap();
    tx.send(StreamMsg::End).unwrap();

    let mut sink = Vec::new();
    let first = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    assert_eq!(fx.ended_events(), 0, "60 frames still queued in the chunk");
    assert!(fx.core.has_voice());
    // Those final 60 frames are in the natural fade window (60 <= 480).
    let tail_value = first[239 * 2];
    assert!(tail_value > 0.0 && tail_value < 0.5);

    let second = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 300);
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
    assert!(second[60 * 2..].iter().all(|s| *s == 0.0));
}

#[test]
fn an_empty_final_chunk_still_ends_the_voice() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(StreamMsg::Chunk {
        samples: Vec::new(),
    })
    .unwrap();
    tx.send(StreamMsg::End).unwrap();

    let mut sink = Vec::new();
    let out = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 0);
    assert_eq!(fx.ended_events(), 1);
    assert!(out.iter().all(|s| *s == 0.0));
}

#[test]
fn an_odd_chunk_length_keeps_whole_frames_only() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    // 3 samples = one whole frame plus a stray sample.
    tx.send(StreamMsg::Chunk {
        samples: vec![0.25, -0.25, 0.5],
    })
    .unwrap();
    tx.send(StreamMsg::End).unwrap();

    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 1, "one complete frame consumed");
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
}

#[test]
fn volume_ramps_within_a_chunk_and_set_volume_is_live() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(2000, 1.0, 1.0)).unwrap();

    let mut sink = Vec::new();
    let first = fx.render(1, &mut sink);
    // Fade-in done at frame 240? 240 < 288, so frame 239 envelope = 239/288.
    assert!((first[239 * 2] - 239.0 / 288.0).abs() < 1e-5);

    let second = fx.render(1, &mut sink);
    // fade-in is 288 frames, so the 240-frame mark is still ramping.
    assert!((second[0] - 240.0 / 288.0).abs() < 1e-5);
    assert!((second[48 * 2] - 1.0).abs() < 1e-6, "steady at unity gain");

    fx.core.set_volume(0.5);
    let third = fx.render(1, &mut sink);
    // Frame i gain = 1.0 + (-0.5) * (i+1)/240.
    let i = 100usize;
    let want = 1.0 - 0.5 * (i + 1) as f32 / 240.0;
    assert!(
        (third[i * 2] - want).abs() < 1e-6,
        "{} vs {want}",
        third[i * 2]
    );

    let fourth = fx.render(1, &mut sink);
    assert!((fourth[0] - 0.5).abs() < 1e-6, "settles at the new volume");

    // Non-finite volume is ignored; out-of-range values clamp to 0..=1.
    fx.core.set_volume(f32::NAN);
    let fifth = fx.render(1, &mut sink);
    assert!((fifth[0] - 0.5).abs() < 1e-6, "NaN volume ignored");
    fx.core.set_volume(-2.0);
    let sixth = fx.render(1, &mut sink);
    assert!(
        sixth[239 * 2].abs() < 1e-6,
        "negative volume clamps to zero"
    );
    fx.core.set_volume(5.0);
    let seventh = fx.render(1, &mut sink);
    assert!(
        (seventh[239 * 2] - 1.0).abs() < 1e-6,
        "volume clamps to unity"
    );
}

#[test]
fn samples_are_clipped_and_non_finite_samples_become_silence() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    let mut samples = stereo(400, 2.0, -3.0);
    // Frame 320: NaN left, infinity right.
    samples[320 * 2] = f32::NAN;
    samples[320 * 2 + 1] = f32::INFINITY;
    tx.send(StreamMsg::Chunk { samples }).unwrap();

    let mut sink = Vec::new();
    let out = fx.render(2, &mut sink);
    // `out` is the second chunk (voice frames 240..480). Frame 319 is at
    // chunk index 79, past the fade-in and before any end fade: clipped to ±1.
    let frame_319 = 319 - 240;
    assert_eq!(out[frame_319 * 2], 1.0);
    assert_eq!(out[frame_319 * 2 + 1], -1.0);
    // Frame 320: NaN left, infinity right → silence.
    let frame_320 = 320 - 240;
    assert_eq!(out[frame_320 * 2], 0.0);
    assert_eq!(out[frame_320 * 2 + 1], 0.0);
    assert!(out.iter().all(|s| s.is_finite()));
    assert!(sink.iter().all(|s| s.is_finite()));
}

#[test]
fn gapless_play_after_natural_end_keeps_the_new_voice_on_its_own_timeline() {
    let mut fx = fixture();
    let (tx1, rx1) = bounded(8);
    fx.core.play(rx1);
    tx1.send(chunk_of(100, 0.5, 0.5)).unwrap();
    tx1.send(StreamMsg::End).unwrap();

    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());

    let (tx2, rx2) = bounded(8);
    assert!(!fx.core.play(rx2), "idle: nothing replaced");
    assert_eq!(fx.frames(), 0);
    tx2.send(chunk_of(400, 0.25, 0.25)).unwrap();
    let out = fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 400, "only the frames the second voice had");
    assert_eq!(fx.ended_events(), 0, "still playing the second voice");
    // Frame 300 of the second voice sits in the second chunk.
    let frame = 300 - 240;
    assert!((out[frame * 2] - 0.25).abs() < 1e-6);
}

#[test]
fn drop_voice_is_silent_and_emits_nothing() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(500, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);

    fx.core.drop_voice();
    assert!(!fx.core.has_voice());
    assert_eq!(
        fx.ended_events(),
        0,
        "SetDevice-style drop emits no TrackEnded"
    );
    assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err(), "receiver dropped");

    let out = fx.render(1, &mut sink);
    assert!(out.iter().all(|s| *s == 0.0));
    assert_eq!(fx.frames(), 240, "progress is not reset by a drop");
}

#[test]
fn end_voice_now_emits_track_ended_only_when_a_voice_is_active() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(500, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);

    fx.core.end_voice_now();
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
    fx.core.end_voice_now();
    assert_eq!(fx.ended_events(), 0, "no voice, no second event");
    assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err());
}

#[test]
fn a_starved_stop_fade_finishes_instead_of_hanging() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(10, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 10);

    // Source starved mid-stream, then Stop: the fade cannot advance, so the
    // voice must still finish with exactly one TrackEnded.
    fx.core.stop();
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
    drop(tx);
}

#[test]
fn fade_in_starts_from_zero_and_reaches_unity() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(600, 1.0, 1.0)).unwrap();

    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    assert_eq!(sink[0], 0.0);
    assert!((sink[2] - 1.0 / 288.0).abs() < 1e-6);
    assert!((sink[100 * 2] - 100.0 / 288.0).abs() < 1e-6);
    assert!((sink[287 * 2] - 287.0 / 288.0).abs() < 1e-6);
    assert!((sink[288 * 2] - 1.0).abs() < 1e-6);
}

#[test]
fn ring_capacity_and_chunk_constants_match_the_contract() {
    // Guard: the default mixer ring is 0.15 s (7200 frames / 14400 samples).
    assert_eq!(RING_FRAMES, 7200);
    let ring = Ring::new(RING_FRAMES);
    assert_eq!(ring.capacity_frames(), 7200);
    // Sanity on chunk constants: 5 ms at 48 kHz.
    assert_eq!(MIX_CHUNK_FRAMES, (SAMPLE_RATE as usize) / 200);
}

// -----------------------------------------------------------------------
// FadeOut
// -----------------------------------------------------------------------

#[test]
fn fade_out_custom_duration_is_linear_and_ends_once() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();

    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames: past the 288-frame Play fade-in
    assert_eq!(fx.frames(), 480);
    assert_eq!(fx.ended_events(), 0);

    fx.core.fade_out(50); // 50 ms = 2400 frames = 10 chunks
    for _ in 0..9 {
        fx.render(1, &mut sink);
        assert_eq!(fx.ended_events(), 0, "fade not done before its duration");
    }
    assert_eq!(fx.frames(), 480 + 9 * MIX_CHUNK_FRAMES as u64);
    assert!(fx.core.has_voice());

    let last = fx.render(1, &mut sink);
    assert_eq!(
        fx.ended_events(),
        1,
        "TrackEnded once at the end of the fade"
    );
    assert!(!fx.core.has_voice());
    assert_eq!(fx.frames(), 480 + 2400, "fade frames count as consumed");
    let tail = last[(MIX_CHUNK_FRAMES - 1) * 2];
    assert!((tail - 0.5 / 2400.0).abs() < 1e-6, "tail {tail}");

    // The fade spans exactly 2400 frames and is linear to zero.
    let fade_start = 480 * CHANNELS;
    let fade = &sink[fade_start..fade_start + 2400 * CHANNELS];
    assert!((fade[0] - 0.5).abs() < 1e-6, "fade starts at full level");
    let mut prev = f32::INFINITY;
    for frame in 0..2400 {
        let value = fade[frame * CHANNELS];
        assert!(value > 0.0 && value < prev, "monotonic fade at {frame}");
        let expected = 0.5 * (2400 - frame) as f32 / 2400.0;
        assert!((value - expected).abs() < 1e-6, "{value} vs {expected}");
        prev = value;
    }

    // Idle afterwards: silence, no repeat events.
    let after = fx.render(1, &mut sink);
    assert!(after.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn fade_out_zero_is_immediate() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(2000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);

    assert!(fx.core.fade_out(0), "0 ms ends immediately");
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
    assert_eq!(fx.frames(), 240, "no fade frames consumed");
    assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err(), "voice dropped");

    let after = fx.render(1, &mut sink);
    assert!(after.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn fade_out_while_paused_ends_immediately_and_clears_pause() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(2000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    fx.core.set_paused(true);
    fx.render(2, &mut sink);

    assert!(fx.core.fade_out(50));
    assert_eq!(fx.ended_events(), 1, "paused FadeOut ends at once");
    assert!(!fx.core.has_voice());
    assert_eq!(fx.frames(), 240, "no frames consumed while paused");
    assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err());

    // Pause gate cleared: the next Play sounds without SetPaused(false).
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let played = fx.render(1, &mut sink);
    assert!(played.iter().any(|s| s.abs() > 0.0));
}

#[test]
fn fade_out_idle_emits_nothing_and_clears_pause_gate() {
    let mut fx = fixture();
    fx.core.set_paused(true);
    assert!(!fx.core.fade_out(50));
    assert_eq!(fx.ended_events(), 0);
    assert!(!fx.core.has_voice());

    // The idle FadeOut cleared the pause gate just like Stop idle.
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    let out = fx.render(1, &mut sink);
    assert!(
        out.iter().any(|s| s.abs() > 0.0),
        "unpaused after idle FadeOut"
    );
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn fade_out_with_starved_or_ended_stream_finishes_promptly() {
    // Starved source: the fade cannot advance, so it finishes in one chunk.
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(10, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 10);

    fx.core.fade_out(50);
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
    drop(tx);

    // Stream ending before the fade completes: ends when the stream runs out.
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    tx.send(StreamMsg::End).unwrap();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    fx.core.fade_out(50); // 2400 frames, but only 760 remain
    fx.render(3, &mut sink);
    assert_eq!(fx.frames(), 960);
    assert_eq!(fx.ended_events(), 0, "still audio left");
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 1000);
    assert_eq!(fx.ended_events(), 1, "ended when the stream ran out");
    assert!(!fx.core.has_voice());
}

// -----------------------------------------------------------------------
// Transition
// -----------------------------------------------------------------------

#[test]
fn transition_fades_old_out_then_fades_new_in_and_resets_position() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 480);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(5000, 1.0, 1.0)).unwrap();
    assert!(
        !fx.core.transition(rx_new, 50, 20),
        "old fades, not dropped immediately"
    );
    assert_eq!(fx.ended_events(), 0);
    assert!(fx.core.has_voice());
    assert!(
        tx_old.send(chunk_of(10, 0.5, 0.5)).is_ok(),
        "old keeps consuming audio while it fades"
    );

    // Old voice fades out over 50 ms = 2400 frames = 10 chunks.
    let old_fade_start = sink.len();
    let mut old_frames = 480u64;
    for _ in 0..9 {
        fx.render(1, &mut sink);
        old_frames += MIX_CHUNK_FRAMES as u64;
        assert_eq!(fx.ended_events(), 0, "never TrackEnded for the old voice");
        assert_eq!(
            fx.frames(),
            old_frames,
            "frames_played keeps reporting the old voice while it fades"
        );
    }
    fx.render(1, &mut sink);
    assert_eq!(
        fx.ended_events(),
        0,
        "still no TrackEnded for the old voice"
    );
    assert_eq!(
        fx.frames(),
        0,
        "frames_played resets when the new voice starts"
    );
    assert!(fx.core.has_voice());

    // Old fade envelope: starts at 0.5 and decreases linearly over 2400 frames.
    let fade = &sink[old_fade_start..old_fade_start + 2400 * CHANNELS];
    assert!((fade[0] - 0.5).abs() < 1e-6);
    let mut prev = f32::INFINITY;
    for frame in 0..2400 {
        let value = fade[frame * CHANNELS];
        assert!(value > 0.0 && value < prev);
        let expected = 0.5 * (2400 - frame) as f32 / 2400.0;
        assert!((value - expected).abs() < 1e-6, "{value} vs {expected}");
        prev = value;
    }

    // New voice starts at zero and fades in over 20 ms = 960 frames = 4 chunks.
    let new_sink_start = sink.len();
    fx.render(4, &mut sink);
    let new_fade = &sink[new_sink_start..new_sink_start + 960 * CHANNELS];
    assert_eq!(fx.frames(), 960);
    assert_eq!(fx.ended_events(), 0);
    let mut prev = -1.0f32;
    for frame in 0..960 {
        let value = new_fade[frame * CHANNELS];
        assert!(value > prev, "linear fade-in at {frame}");
        let expected = frame as f32 / 960.0;
        assert!((value - expected).abs() < 1e-6, "{value} vs {expected}");
        prev = value;
    }
    // Afterwards the new voice plays at unity until Stop fades it out (10 ms).
    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 1.0).abs() < 1e-6, "new voice reaches unity");
    fx.core.stop();
    fx.render(2, &mut sink);
    assert_eq!(fx.ended_events(), 1, "Stop on the new voice ends normally");
    assert!(!fx.core.has_voice());
}

#[test]
fn transition_from_idle_starts_immediately_with_fade_in() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    tx.send(chunk_of(600, 1.0, 1.0)).unwrap();
    assert!(!fx.core.transition(rx, 50, 10), "idle: nothing replaced");
    assert_eq!(fx.frames(), 0);
    assert_eq!(fx.ended_events(), 0);

    let mut sink = Vec::new();
    let out = fx.render(1, &mut sink);
    // fade_in 10 ms = 480 frames.
    assert_eq!(fx.frames(), 240);
    assert_eq!(out[0], 0.0);
    assert!((out[2] - 1.0 / 480.0).abs() < 1e-6);
    assert!((out[239 * 2] - 239.0 / 480.0).abs() < 1e-6);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn transition_with_fade_in_zero_starts_at_full_level() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    tx.send(chunk_of(600, 0.75, 0.75)).unwrap();
    assert!(!fx.core.transition(rx, 100, 0));
    let mut sink = Vec::new();
    let out = fx.render(1, &mut sink);
    assert!(
        (out[0] - 0.75).abs() < 1e-6,
        "no fade-in starts at full level"
    );
    assert_eq!(fx.frames(), 240);
}

#[test]
fn transition_fade_in_ramps_to_unity() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.transition(rx, 0, 50); // 2400 frames = 10 chunks
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(10, &mut sink);
    assert_eq!(fx.frames(), 2400);
    assert_eq!(fx.ended_events(), 0);
    for frame in [0usize, 1, 100, 1200, 2399] {
        let expected = 0.5 * frame as f32 / 2400.0;
        assert!((sink[frame * CHANNELS] - expected).abs() < 1e-6);
    }
    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 0.5).abs() < 1e-6, "fade-in reaches unity");
    assert_eq!(fx.frames(), 2640);
}

#[test]
fn transition_with_zero_fade_out_replaces_old_immediately() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(2000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(600, 1.0, 1.0)).unwrap();
    assert!(fx.core.transition(rx_new, 0, 10), "old dropped immediately");
    assert_eq!(fx.frames(), 0, "frames_played resets at once");
    assert_eq!(fx.ended_events(), 0, "no TrackEnded for the replaced voice");
    assert!(tx_old.send(chunk_of(10, 0.5, 0.5)).is_err(), "old dropped");

    let out = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    assert_eq!(out[0], 0.0, "fade-in starts from zero");
    assert!((out[2] - 1.0 / 480.0).abs() < 1e-6);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn new_voice_after_transition_ends_naturally_with_one_track_ended() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(600, 1.0, 1.0)).unwrap();
    tx_new.send(StreamMsg::End).unwrap();
    fx.core.transition(rx_new, 10, 0); // 480-frame old fade = 2 chunks
    fx.render(2, &mut sink); // old fades out; swap at the chunk boundary
    assert_eq!(fx.ended_events(), 0);
    assert_eq!(fx.frames(), 0);
    // 600 new frames = 2 full chunks + 120 frames.
    fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 480);
    assert_eq!(fx.ended_events(), 0);
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 600);
    assert_eq!(fx.ended_events(), 1, "new voice ends naturally once");
    assert!(!fx.core.has_voice());
}

#[test]
fn transition_old_stream_ending_early_starts_new_immediately() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    tx_old.send(StreamMsg::End).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink); // 240 consumed, 760 left, ended known

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(600, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_new, 100, 0); // 4800-frame fade, no new fade-in
                                        // 3 chunks consume 720 more old frames (total 960); the 4th consumes the
                                        // last 40 and swaps to the new voice mid-chunk.
    fx.render(3, &mut sink);
    assert_eq!(fx.frames(), 960);
    assert_eq!(fx.ended_events(), 0);
    let fourth = fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 0, "old ended early: no TrackEnded");
    assert_eq!(
        fx.frames(),
        200,
        "new voice counted its 200 frames in the swap chunk"
    );
    assert!(
        fourth[0] > 0.0 && fourth[39 * 2] > 0.0,
        "old voice still fading"
    );
    for frame in 40..MIX_CHUNK_FRAMES {
        assert!(
            (fourth[frame * 2] - 1.0).abs() < 1e-6,
            "new voice at full level from frame {frame}: {}",
            fourth[frame * 2]
        );
    }
    assert_eq!(fx.ended_events(), 0);
}

// -----------------------------------------------------------------------
// Transition interactions
// -----------------------------------------------------------------------

#[test]
fn play_during_transition_drops_old_and_pending_silently() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(3000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);

    let (tx_pend, rx_pend) = bounded(8);
    tx_pend.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_pend, 100, 20);
    fx.render(1, &mut sink); // old is now fading
    assert_eq!(fx.ended_events(), 0);

    let (tx_new, rx_new) = bounded(8);
    assert!(fx.core.play(rx_new));
    assert_eq!(fx.ended_events(), 0, "no TrackEnded for old or pending");
    assert_eq!(fx.frames(), 0);
    assert!(tx_old.send(chunk_of(10, 0.5, 0.5)).is_err(), "old dropped");
    assert!(
        tx_pend.send(chunk_of(10, 1.0, 1.0)).is_err(),
        "pending dropped"
    );

    // Normal Play fade-in (6 ms = 288 frames), not the transition's 20 ms.
    tx_new.send(chunk_of(600, 0.5, 0.5)).unwrap();
    let out = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    assert_eq!(out[0], 0.0);
    assert!((out[2] - 0.5 / 288.0).abs() < 1e-6);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn second_transition_replaces_the_pending_stream_while_old_keeps_fading() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(6000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames, past fade-in

    let (tx2, rx2) = bounded(8);
    tx2.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx2, 50, 10); // 2400-frame old fade
    fx.render(2, &mut sink); // 480 frames of the old fade

    let (tx3, rx3) = bounded(8);
    tx3.send(chunk_of(600, 0.25, 0.25)).unwrap();
    assert!(!fx.core.transition(rx3, 50, 10), "old keeps fading");
    assert!(
        tx2.send(chunk_of(10, 1.0, 1.0)).is_err(),
        "previous pending replaced"
    );
    assert_eq!(fx.ended_events(), 0);

    // Old keeps fading (restarted with 50 ms from the current level) for
    // 10 more chunks, then the third stream starts.
    for _ in 0..9 {
        fx.render(1, &mut sink);
        assert_eq!(fx.ended_events(), 0, "old never emits TrackEnded");
    }
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 0);
    assert_eq!(fx.frames(), 0, "frames reset when the third voice starts");

    let out = fx.render(1, &mut sink);
    assert_eq!(out[0], 0.0, "third voice fade-in starts at zero");
    assert!((out[2] - 0.25 / 480.0).abs() < 1e-6);
    assert_eq!(fx.frames(), 240);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn stop_during_transition_stops_old_drops_pending_and_emits_once() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames

    let (tx_pend, rx_pend) = bounded(8);
    tx_pend.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_pend, 100, 10);
    fx.render(1, &mut sink); // old fade in progress (240 of 4800 frames)

    fx.core.stop();
    assert!(
        tx_pend.send(chunk_of(10, 1.0, 1.0)).is_err(),
        "pending dropped"
    );
    assert_eq!(fx.ended_events(), 0, "stop fade hasn't finished yet");
    // Stop fade is 10 ms = 480 frames = 2 chunks, from the current level.
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 0, "first stop-fade chunk not done");
    let last = fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 1, "exactly one TrackEnded");
    assert!(!fx.core.has_voice());
    let tail = last[(MIX_CHUNK_FRAMES - 1) * 2];
    let expected = 0.5 * (4560.0 / 4800.0) * (1.0 / 480.0);
    assert!(
        (tail.abs() - expected).abs() < 1e-6,
        "tail {tail} vs {expected}"
    );

    let after = fx.render(1, &mut sink);
    assert!(after.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn fade_out_during_transition_cancels_pending_and_ends_old_once() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink);

    let (tx_pend, rx_pend) = bounded(8);
    tx_pend.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_pend, 500, 10);
    fx.render(1, &mut sink);

    assert!(!fx.core.fade_out(20)); // 960 frames = 4 chunks
    assert!(
        tx_pend.send(chunk_of(10, 1.0, 1.0)).is_err(),
        "pending dropped"
    );
    fx.render(3, &mut sink);
    assert_eq!(fx.ended_events(), 0);
    assert!(fx.core.has_voice());
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 1, "old emits TrackEnded once");
    assert!(!fx.core.has_voice());
}

#[test]
fn stop_after_transition_completed_stops_the_new_voice() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(3000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_new, 10, 0); // 480-frame old fade = 2 chunks
    fx.render(2, &mut sink);
    assert_eq!(fx.ended_events(), 0, "old dropped silently");
    assert_eq!(fx.frames(), 0, "new voice active at frame zero");

    let out = fx.render(1, &mut sink);
    assert!((out[0] - 1.0).abs() < 1e-6);
    assert_eq!(fx.frames(), 240);
    fx.core.stop();
    fx.render(2, &mut sink);
    assert_eq!(fx.ended_events(), 1, "new voice emits TrackEnded on Stop");
    assert!(!fx.core.has_voice());
}

#[test]
fn paused_transition_stays_silent_without_consuming() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames: past the 288-frame Play fade-in
    fx.core.set_paused(true);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_new, 20, 10); // 960-frame fade-out, 480-frame fade-in
    let paused = fx.render(3, &mut sink);
    assert!(paused.iter().all(|s| *s == 0.0), "paused output is silence");
    assert_eq!(fx.frames(), 480, "no consumption while paused");
    assert_eq!(fx.ended_events(), 0);
    assert!(fx.core.has_voice());

    fx.core.set_paused(false);
    // Old fade resumes from its start: 960 frames = 4 chunks.
    let first = fx.render(1, &mut sink);
    assert!(
        (first[0] - 0.5).abs() < 1e-6,
        "old fade starts at full level"
    );
    assert_eq!(fx.frames(), 720);
    assert_eq!(fx.ended_events(), 0);
    fx.render(3, &mut sink);
    assert_eq!(fx.ended_events(), 0);
    assert_eq!(
        fx.frames(),
        0,
        "new voice becomes active after the old fade"
    );

    let out = fx.render(1, &mut sink);
    assert_eq!(out[0], 0.0, "new voice fades in from zero");
    assert!((out[2] - 1.0 / 480.0).abs() < 1e-6);
    assert_eq!(fx.frames(), 240);
}

#[test]
fn drop_voice_during_transition_drops_old_and_pending_silently() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(2000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);

    let (tx_pend, rx_pend) = bounded(8);
    tx_pend.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_pend, 50, 10);
    fx.render(1, &mut sink); // old fading
    fx.core.drop_voice();
    assert!(!fx.core.has_voice());
    assert_eq!(fx.ended_events(), 0, "SetDevice-style drop emits nothing");
    assert!(tx_old.send(chunk_of(10, 0.5, 0.5)).is_err());
    assert!(tx_pend.send(chunk_of(10, 1.0, 1.0)).is_err());
    let out = fx.render(1, &mut sink);
    assert!(out.iter().all(|s| *s == 0.0));
}

#[test]
fn end_voice_now_during_transition_emits_one_track_ended_and_drops_pending() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(2000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);

    let (tx_pend, rx_pend) = bounded(8);
    tx_pend.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    fx.core.transition(rx_pend, 50, 10);
    fx.render(1, &mut sink);
    fx.core.end_voice_now();
    assert_eq!(fx.ended_events(), 1, "device failure emits TrackEnded once");
    assert!(!fx.core.has_voice());
    assert!(tx_pend.send(chunk_of(10, 1.0, 1.0)).is_err());
    let out = fx.render(1, &mut sink);
    assert!(out.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);
}

// -----------------------------------------------------------------------
// FadePause / FadeResume (output pause gate)
// -----------------------------------------------------------------------

#[test]
fn fade_pause_ramps_to_silence_holds_voice_then_fade_resume_continues() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(10_000, 0.5, 0.5)).unwrap();

    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames: past the 288-frame Play fade-in
    assert_eq!(fx.frames(), 480);
    assert_eq!(fx.ended_events(), 0);

    // FadePause 50 ms = 2400 frames = 10 chunks.
    fx.core.fade_pause(50);
    let fade_start = sink.len();
    for _ in 0..9 {
        fx.render(1, &mut sink);
        assert_eq!(fx.ended_events(), 0, "pause fade never emits TrackEnded");
    }
    assert_eq!(fx.frames(), 480 + 9 * MIX_CHUNK_FRAMES as u64);
    assert!(fx.core.has_voice());

    fx.render(1, &mut sink); // tenth chunk completes the gate ramp
    assert_eq!(fx.ended_events(), 0, "held pause emits no TrackEnded");
    assert_eq!(fx.frames(), 480 + 2400, "fade frames count as consumed");
    assert!(fx.core.has_voice(), "held pause keeps the voice");

    let fade = &sink[fade_start..fade_start + 2400 * CHANNELS];
    let mut prev = f32::INFINITY;
    for frame in 0..2400 {
        let value = fade[frame * CHANNELS];
        assert!(
            value > 0.0 && value < prev,
            "monotonic pause ramp at {frame}: {value}"
        );
        let expected = 0.5 * (2400 - frame) as f32 / 2400.0;
        assert!(
            (value - expected).abs() < 1e-6,
            "{value} vs {expected} at {frame}"
        );
        prev = value;
    }

    // Held paused: silence, no consumption, progress frozen, no events.
    let held_start = sink.len();
    fx.render(2, &mut sink);
    assert!(sink[held_start..].iter().all(|s| *s == 0.0));
    assert_eq!(
        fx.frames(),
        480 + 2400,
        "frames_played frozen while held paused"
    );
    assert!(fx.core.has_voice());
    assert_eq!(fx.ended_events(), 0);

    // FadeResume 40 ms = 1920 frames = 8 chunks.
    fx.core.fade_resume(40);
    let resume_start = sink.len();
    for _ in 0..7 {
        fx.render(1, &mut sink);
        assert_eq!(fx.ended_events(), 0);
    }
    assert_eq!(fx.frames(), 480 + 2400 + 7 * MIX_CHUNK_FRAMES as u64);
    fx.render(1, &mut sink);
    assert_eq!(
        fx.frames(),
        480 + 2400 + 1920,
        "resume advances consumed frames"
    );
    assert_eq!(fx.ended_events(), 0);

    let resume = &sink[resume_start..resume_start + 1920 * CHANNELS];
    assert_eq!(resume[0], 0.0, "resume starts from gate zero");
    let mut prev = -1.0f32;
    for frame in 0..1920 {
        let value = resume[frame * CHANNELS];
        assert!(value >= prev, "monotonic resume ramp at {frame}: {value}");
        let expected = 0.5 * frame as f32 / 1920.0;
        assert!(
            (value - expected).abs() < 1e-6,
            "{value} vs {expected} at {frame}"
        );
        prev = value;
    }

    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 0.5).abs() < 1e-6, "full gate after resume");
    assert_eq!(fx.frames(), 480 + 2400 + 1920 + 240);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn fade_resume_from_held_pause_starts_near_zero_and_zero_duration_is_instant() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(10_000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames, past fade-in
    fx.core.set_paused(true);
    fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 480);
    assert_eq!(fx.ended_events(), 0);

    // FadeResume from held pause: 20 ms = 960 frames = 4 chunks.
    fx.core.fade_resume(20);
    let start = sink.len();
    fx.render(4, &mut sink);
    assert_eq!(fx.frames(), 480 + 960);
    let resume = &sink[start..start + 960 * CHANNELS];
    assert_eq!(resume[0], 0.0, "starts at gate zero (no click)");
    assert!((resume[2] - 0.5 / 960.0).abs() < 1e-6);
    let last = resume[959 * CHANNELS];
    assert!(
        (last - 0.5 * 959.0 / 960.0).abs() < 1e-6,
        "last resumed sample {last}"
    );
    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 0.5).abs() < 1e-6);
    assert_eq!(fx.frames(), 480 + 960 + 240);
    assert_eq!(fx.ended_events(), 0);

    // Held pause again, then zero-duration FadeResume is immediate.
    fx.core.set_paused(true);
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 480 + 960 + 240, "held pause froze progress");
    fx.core.fade_resume(0);
    let out = fx.render(1, &mut sink);
    assert!(
        (out[0] - 0.5).abs() < 1e-6,
        "0 ms resumes at full gain with no ramp"
    );
    assert_eq!(fx.frames(), 480 + 960 + 240 + 240);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn fade_resume_mid_pause_fade_reverses_from_current_gate() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(10_000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames, past fade-in
    assert_eq!(fx.frames(), 480);

    // Pause fade 50 ms = 2400 frames; render 2 chunks (480 frames).
    fx.core.fade_pause(50);
    fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 960);
    let last_forward = sink[sink.len() - CHANNELS];
    let expected_last_forward = 0.5 * (1.0 - 479.0 / 2400.0);
    assert!((last_forward - expected_last_forward).abs() < 1e-5);

    // Reverse partway: 30 ms = 1440 frames = 6 chunks, from gate 0.8.
    fx.core.fade_resume(30);
    let start = sink.len();
    fx.render(6, &mut sink);
    assert_eq!(fx.frames(), 960 + 1440);
    assert_eq!(fx.ended_events(), 0);
    let rev = &sink[start..start + 1440 * CHANNELS];
    let first = rev[0];
    assert!((first - 0.5 * 0.8).abs() < 1e-5, "first reversed {first}");
    assert!(
        (last_forward - first).abs() <= 0.5 / 2400.0 + 1e-5,
        "no jump on reversal: {last_forward} -> {first}"
    );
    let max_step = 0.5 * 0.2 / 1440.0 + 1e-5;
    let mut prev = first;
    for frame in 1..1440 {
        let value = rev[frame * CHANNELS];
        let step = value - prev;
        assert!(step >= -1e-7, "monotonic upward after reversal at {frame}");
        assert!(step <= max_step, "no jump at {frame}: {prev} -> {value}");
        let expected = 0.5 * (0.8 + 0.2 * frame as f32 / 1440.0);
        assert!(
            (value - expected).abs() < 1e-5,
            "{value} vs {expected} at {frame}"
        );
        prev = value;
    }
    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 0.5).abs() < 1e-6, "reaches full gain");
    assert_eq!(fx.frames(), 960 + 1440 + 240);
}

#[test]
fn fade_pause_mid_resume_fade_reverses_from_current_gate() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(10_000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames, past fade-in

    // Pause fade 50 ms, render 1 chunk (240 of 2400): gate 0.9.
    fx.core.fade_pause(50);
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 720);
    // Resume fade 30 ms, render 1 chunk (240 of 1440): gate ~0.91667.
    fx.core.fade_resume(30);
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 960);
    let prev_last = sink[sink.len() - CHANNELS];
    let gate_after_resume = 0.9 + 0.1 * 240.0 / 1440.0;

    // Reverse back to pause: 20 ms = 960 frames = 4 chunks.
    fx.core.fade_pause(20);
    let start = sink.len();
    fx.render(4, &mut sink);
    assert_eq!(fx.frames(), 960 + 960);
    assert_eq!(fx.ended_events(), 0);
    assert!(fx.core.has_voice(), "held pause keeps the voice");
    let rev = &sink[start..start + 960 * CHANNELS];
    let first = rev[0];
    assert!(
        (first - 0.5 * gate_after_resume).abs() < 1e-5,
        "first reversed-to-pause sample {first}"
    );
    let max_step = 0.5 * gate_after_resume / 960.0 + 1e-5;
    assert!(
        (first - prev_last).abs() <= max_step,
        "no jump on reverse to pause: {prev_last} -> {first}"
    );
    let mut prev = first;
    for frame in 1..960 {
        let value = rev[frame * CHANNELS];
        assert!(
            value < prev,
            "monotonic downward after reverse-to-pause at {frame}"
        );
        assert!(prev - value <= max_step, "no jump at {frame}");
        let expected = 0.5 * gate_after_resume * (960 - frame) as f32 / 960.0;
        assert!(
            (value - expected).abs() < 1e-5,
            "{value} vs {expected} at {frame}"
        );
        prev = value;
    }
    // The fourth chunk froze the voice at gate zero.
    let held = fx.render(1, &mut sink);
    assert!(held.iter().all(|s| *s == 0.0));
    assert_eq!(fx.frames(), 960 + 960, "held pause froze progress");
    assert_eq!(fx.ended_events(), 0);
    // Instant full resume clears the held pause.
    fx.core.fade_resume(0);
    let out = fx.render(1, &mut sink);
    assert!((out[0] - 0.5).abs() < 1e-6);
    assert_eq!(fx.frames(), 960 + 960 + 240);
}

#[test]
fn repeated_fade_pause_restarts_from_current_gate() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(10_000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames, past fade-in
    fx.core.fade_pause(50); // 2400 frames
    fx.render(2, &mut sink); // 480 frames -> gate 0.8
    assert_eq!(fx.frames(), 960);
    let last_forward = sink[sink.len() - CHANNELS];
    let expected_last_forward = 0.5 * (1.0 - 479.0 / 2400.0);
    assert!((last_forward - expected_last_forward).abs() < 1e-5);

    // Same-direction FadePause restarts linearly from the current gate
    // (0.8 -> 0 over 1200 frames = 5 chunks).
    fx.core.fade_pause(25);
    let start = sink.len();
    fx.render(5, &mut sink);
    assert_eq!(fx.frames(), 960 + 1200);
    assert_eq!(fx.ended_events(), 0);
    let fade = &sink[start..start + 1200 * CHANNELS];
    let first = fade[0];
    assert!((first - 0.5 * 0.8).abs() < 1e-5, "first restart {first}");
    assert!(
        (last_forward - first).abs() <= 0.5 / 2400.0 + 1e-5,
        "continuous restart: {last_forward} -> {first}"
    );
    let mut prev = first;
    for frame in 1..1200 {
        let value = fade[frame * CHANNELS];
        assert!(value < prev, "monotonic restart ramp at {frame}");
        let expected = 0.5 * 0.8 * (1200 - frame) as f32 / 1200.0;
        assert!(
            (value - expected).abs() < 1e-5,
            "{value} vs {expected} at {frame}"
        );
        prev = value;
    }
    let held = fx.render(1, &mut sink);
    assert!(held.iter().all(|s| *s == 0.0));
    assert_eq!(fx.frames(), 960 + 1200);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn fade_pause_then_stop_cancels_gate_fade_and_ends_once() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames, past fade-in
    fx.core.fade_pause(100); // 4800 frames
    fx.render(1, &mut sink); // partial pause fade, 240 frames consumed
    assert_eq!(fx.frames(), 720);
    assert_eq!(fx.ended_events(), 0);

    fx.core.stop(); // cancels pause fade; 10 ms stop fade = 480 frames
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 0, "stop fade still running");
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 1, "TrackEnded once after stop fade");
    assert!(!fx.core.has_voice());
    assert_eq!(fx.frames(), 480 + 240 + 480, "stop fade frames consumed");
    let after = fx.render(1, &mut sink);
    assert!(after.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);

    // Gate/pause state reset: next Play sounds at full gain.
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "no stale pause gate dims the next voice"
    );
}

#[test]
fn fade_out_during_pause_fade_cancels_gate_and_ends_once() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames
    fx.core.fade_pause(100);
    fx.render(1, &mut sink); // 240 partial pause-fade frames
    assert_eq!(fx.frames(), 720);
    assert_eq!(fx.ended_events(), 0);

    assert!(!fx.core.fade_out(20), "20 ms fade-out = 960 frames");
    fx.render(3, &mut sink);
    assert_eq!(
        fx.ended_events(),
        0,
        "fade-out not finished before duration"
    );
    assert!(fx.core.has_voice());
    fx.render(1, &mut sink);
    assert_eq!(fx.ended_events(), 1, "TrackEnded once at fade-out end");
    assert!(!fx.core.has_voice());
    assert_eq!(fx.frames(), 480 + 240 + 960);
    let after = fx.render(1, &mut sink);
    assert!(after.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);

    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 0.5).abs() < 1e-6, "gate reset after FadeOut");
}

#[test]
fn play_during_pause_fade_cancels_gate_for_unpaused_voice() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames
    fx.core.fade_pause(100);
    fx.render(1, &mut sink); // partial gate
    assert_eq!(fx.ended_events(), 0);

    let (tx_new, rx_new) = bounded(8);
    assert!(fx.core.play(rx_new), "old voice replaced");
    assert_eq!(fx.frames(), 0);
    assert_eq!(fx.ended_events(), 0);
    assert!(tx_old.send(chunk_of(10, 0.5, 0.5)).is_err());
    tx_new.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink); // 480 frames, past the 288-frame Play fade-in
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "gate reset to full on unpaused Play"
    );
    assert_eq!(fx.frames(), 480 + 240);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn play_while_held_paused_stays_silent_until_fade_resume() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink); // 240 frames
    fx.core.fade_pause(20); // 960 frames = 4 chunks
    fx.render(4, &mut sink);
    assert_eq!(fx.ended_events(), 0);
    assert!(fx.core.has_voice());

    // Held paused now: Play keeps gate 0 for the new voice.
    let (tx_new, rx_new) = bounded(8);
    assert!(fx.core.play(rx_new));
    assert_eq!(fx.frames(), 0, "Play resets progress");
    tx_new.send(chunk_of(2000, 0.75, 0.75)).unwrap();
    let held_start = sink.len();
    fx.render(2, &mut sink);
    assert!(sink[held_start..].iter().all(|s| *s == 0.0));
    assert_eq!(
        fx.frames(),
        0,
        "held pause consumes nothing of the new voice"
    );
    assert_eq!(fx.ended_events(), 0);

    // Resume unfreezes the new voice from its first frame.
    fx.core.fade_resume(0);
    let out = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    assert_eq!(out[0], 0.0, "new voice's 6 ms fade-in starts at zero");
    assert!(out[(MIX_CHUNK_FRAMES - 1) * 2] > 0.0);
}

#[test]
fn set_paused_true_then_play_keeps_gate_zero_and_set_paused_false_resumes() {
    let mut fx = fixture();
    fx.core.set_paused(true);
    let (tx, rx) = bounded(8);
    assert!(!fx.core.play(rx));
    tx.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    assert!(sink.iter().all(|s| *s == 0.0), "paused start stays silent");
    assert_eq!(fx.frames(), 0, "paused start consumes nothing");
    assert!(fx.core.has_voice());
    assert_eq!(fx.ended_events(), 0);

    fx.core.set_paused(false);
    let out = fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    assert_eq!(out[0], 0.0, "voice fade-in starts at zero after resume");
    assert!((out[(MIX_CHUNK_FRAMES - 1) * 2] - 0.5 * 239.0 / 288.0).abs() < 1e-5);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn natural_eof_during_pause_fade_emits_track_ended_and_clears_gate() {
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(700, 0.5, 0.5)).unwrap();
    tx.send(StreamMsg::End).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames, past fade-in; 220 left
    assert_eq!(fx.frames(), 480);
    assert_eq!(fx.ended_events(), 0);

    fx.core.fade_pause(100); // 4800-frame fade; the voice ends first
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 700, "remaining frames consumed");
    assert_eq!(fx.ended_events(), 1, "natural EOF still emits TrackEnded");
    assert!(!fx.core.has_voice());
    let idle = fx.render(1, &mut sink);
    assert!(idle.iter().all(|s| *s == 0.0));
    assert_eq!(fx.ended_events(), 0);

    // No stale gate or pause: next Play sounds normally.
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 0.5).abs() < 1e-6);
}

#[test]
fn fade_pause_and_fade_resume_are_safe_when_idle_or_already_unpaused() {
    // Idle FadePause holds the next Play paused silently.
    let mut fx = fixture();
    fx.core.fade_pause(50);
    assert_eq!(fx.ended_events(), 0);
    assert!(!fx.core.has_voice());
    let (tx, rx) = bounded(8);
    assert!(!fx.core.play(rx));
    tx.send(chunk_of(2000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    let held = fx.render(1, &mut sink);
    assert!(
        held.iter().all(|s| *s == 0.0),
        "idle FadePause holds next Play"
    );
    assert_eq!(fx.frames(), 0);
    assert_eq!(fx.ended_events(), 0);

    // FadeResume 10 ms = 480 frames = 2 chunks ramps the gate from zero.
    fx.core.fade_resume(10);
    let start = sink.len();
    fx.render(2, &mut sink);
    assert_eq!(fx.frames(), 480);
    assert_eq!(fx.ended_events(), 0);
    let resumed = &sink[start..start + 480 * CHANNELS];
    assert_eq!(resumed[0], 0.0);
    let last = resumed[479 * CHANNELS];
    assert!(
        (last - 0.5 * 479.0 / 480.0).abs() < 1e-5,
        "gate ramp reaches full: {last}"
    );
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "full gate after idle resume"
    );

    // Idle FadeResume clears a held pause for the next Play.
    let mut fx = fixture();
    fx.core.fade_pause(50);
    fx.core.fade_resume(0);
    assert_eq!(fx.ended_events(), 0);
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "idle FadeResume cleared pause"
    );

    // SetPaused sets the gate instantly and cancels an active gate fade.
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 past fade-in
    fx.core.fade_pause(100);
    fx.render(1, &mut sink); // 240 fade frames, gate 0.95
    assert_eq!(fx.frames(), 720);
    fx.core.set_paused(true);
    let held_start = sink.len();
    fx.render(1, &mut sink);
    assert!(sink[held_start..].iter().all(|s| *s == 0.0));
    assert_eq!(fx.frames(), 720, "instant pause froze progress");
    fx.core.set_paused(false);
    let out = fx.render(1, &mut sink);
    assert!(
        (out[0] - 0.5).abs() < 1e-6,
        "SetPaused(false) restores the gate instantly"
    );
    assert_eq!(fx.frames(), 960);

    // FadeResume at full gate is a no-op (no dip/click).
    fx.core.fade_resume(50);
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "FadeResume at full gate does nothing"
    );
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn stop_and_fade_out_while_held_after_fade_pause_end_immediately() {
    // Stop while held paused ends the voice at once (existing semantics).
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink); // 240 frames
    fx.core.fade_pause(20); // 960 frames = 4 chunks -> held paused
    fx.render(4, &mut sink);
    assert_eq!(fx.frames(), 240 + 960);
    assert_eq!(fx.ended_events(), 0);
    fx.core.stop();
    assert_eq!(fx.ended_events(), 1, "Stop while held paused ends now");
    assert!(!fx.core.has_voice());
    assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err());
    let idle = fx.render(1, &mut sink);
    assert!(idle.iter().all(|s| *s == 0.0));
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "gate reset after paused Stop"
    );

    // FadeOut while held paused ends immediately with one TrackEnded.
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    fx.core.fade_pause(20);
    fx.render(4, &mut sink);
    assert_eq!(fx.frames(), 240 + 960);
    assert_eq!(fx.ended_events(), 0);
    assert!(fx.core.fade_out(50), "paused FadeOut ends immediately");
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
    assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err());
    let idle = fx.render(1, &mut sink);
    assert!(idle.iter().all(|s| *s == 0.0));
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "gate reset after paused FadeOut"
    );
}

#[test]
fn drop_voice_and_end_voice_now_during_pause_fade_reset_gate() {
    // drop_voice (SetDevice): silent, no TrackEnded, gate reset for next Play.
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 frames
    fx.core.fade_pause(100);
    fx.render(1, &mut sink); // partial gate
    fx.core.drop_voice();
    assert_eq!(fx.ended_events(), 0);
    assert!(!fx.core.has_voice());
    assert!(tx.send(chunk_of(10, 0.5, 0.5)).is_err());
    let idle = fx.render(1, &mut sink);
    assert!(idle.iter().all(|s| *s == 0.0));
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!((steady[0] - 0.5).abs() < 1e-6, "drop_voice reset the gate");

    // end_voice_now (device failure): one TrackEnded, gate reset.
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    tx.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    fx.core.fade_pause(100);
    fx.render(1, &mut sink);
    fx.core.end_voice_now();
    assert_eq!(fx.ended_events(), 1);
    assert!(!fx.core.has_voice());
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    tx2.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    let steady = fx.render(1, &mut sink);
    assert!(
        (steady[0] - 0.5).abs() < 1e-6,
        "end_voice_now reset the gate"
    );
}

#[test]
fn transition_during_pause_fade_resets_gate_for_unpaused_new_voice() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink); // 480 past fade-in
    fx.core.fade_pause(100);
    fx.render(1, &mut sink); // partial gate ~0.95
    assert_eq!(fx.frames(), 720);
    assert_eq!(fx.ended_events(), 0);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(5000, 1.0, 1.0)).unwrap();
    assert!(
        !fx.core.transition(rx_new, 20, 0),
        "old fades, not immediate"
    );
    assert_eq!(fx.ended_events(), 0);
    let old_start = sink.len();
    fx.render(4, &mut sink); // old fade 960 frames = 4 chunks
    let old_fade = &sink[old_start..old_start + 960 * CHANNELS];
    assert!(
        (old_fade[0] - 0.5).abs() < 1e-6,
        "gate reset to full for transition: {}",
        old_fade[0]
    );
    assert!((old_fade[(960 - 1) * CHANNELS] - 0.5 / 960.0).abs() < 1e-6);
    assert_eq!(fx.frames(), 0, "new voice active after old fade");
    assert_eq!(fx.ended_events(), 0, "old voice never emits TrackEnded");

    let new_start = sink.len();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    assert_eq!(fx.ended_events(), 0);
    let onset = &sink[new_start..];
    assert!(
        (onset[0] - 1.0).abs() < 1e-6,
        "new voice at full gate with no fade-in: {}",
        onset[0]
    );
}

#[test]
fn transition_while_held_paused_waits_for_resume_and_resets_gate() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink); // 240
    fx.core.fade_pause(20); // 960 frames = 4 chunks -> held paused
    fx.render(4, &mut sink);
    assert_eq!(fx.frames(), 240 + 960);
    assert_eq!(fx.ended_events(), 0);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(5000, 1.0, 1.0)).unwrap();
    assert!(
        !fx.core.transition(rx_new, 20, 0),
        "old fades while held paused"
    );
    let held_start = sink.len();
    fx.render(2, &mut sink);
    assert!(sink[held_start..].iter().all(|s| *s == 0.0));
    assert_eq!(fx.frames(), 240 + 960, "pending waits while held paused");
    assert_eq!(fx.ended_events(), 0);

    // Instant resume: old voice resumes its 20 ms (960-frame) fade-out at gate 1.
    fx.core.fade_resume(0);
    let fade_start = sink.len();
    fx.render(4, &mut sink);
    assert_eq!(fx.frames(), 0, "new voice starts after old fade");
    assert_eq!(
        fx.ended_events(),
        0,
        "no TrackEnded for transitioned old voice"
    );
    let fade = &sink[fade_start..fade_start + 960 * CHANNELS];
    assert!(
        (fade[0] - 0.5).abs() < 1e-6,
        "old fade resumes at full gate: {}",
        fade[0]
    );
    assert!((fade[(960 - 1) * CHANNELS] - 0.5 / 960.0).abs() < 1e-6);
    let out = fx.render(1, &mut sink);
    assert!((out[0] - 1.0).abs() < 1e-6, "new voice at full gate");
    assert_eq!(fx.frames(), 240);
    assert_eq!(fx.ended_events(), 0);
}

// -----------------------------------------------------------------------
// Voice tokens (DeviceError / TrackEnded identity)
// -----------------------------------------------------------------------

#[test]
fn queued_device_failure_before_play_tags_old_events_and_play_assigns_a_new_token() {
    // `MixerThread::handle_command(Play)` drains render messages BEFORE calling
    // `core.play(rx)`. A `Failed` queued before that Play therefore emits
    // `DeviceError` + `TrackEnded` for the OLD voice, and the new voice's token
    // is only assigned when `play` runs afterwards.
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);
    assert!(fx.core.has_voice());

    // The stale render failure is processed before the new Play:
    // DeviceError + TrackEnded carry the old voice's token (1).
    fx.core.device_error("device removed".into());
    let (tx_new, rx_new) = bounded(8);
    assert!(!fx.core.play(rx_new), "old voice already ended");

    let mut events = Vec::new();
    while let Ok(event) = fx.ev_rx.try_recv() {
        events.push(event);
    }
    assert_eq!(
        events.len(),
        2,
        "DeviceError then one TrackEnded: {events:?}"
    );
    match &events[0] {
        AudioEvent::DeviceError {
            message,
            voice_token,
        } => {
            assert_eq!(message, "device removed");
            assert_eq!(*voice_token, Some(1), "old requested token before Play");
        }
        other => panic!("expected DeviceError, got {other:?}"),
    }
    match &events[1] {
        AudioEvent::TrackEnded { voice_token } => {
            assert_eq!(*voice_token, 1, "TrackEnded names the audible old voice");
        }
        other => panic!("expected TrackEnded, got {other:?}"),
    }

    // The new Play starts on the (retried) device with a different token (2).
    assert!(fx.core.has_voice());
    assert_eq!(fx.frames(), 0, "new voice counts from zero");
    tx_new.send(chunk_of(300, 0.5, 0.5)).unwrap();
    tx_new.send(StreamMsg::End).unwrap();
    fx.render(3, &mut sink); // 300 frames: 2 full chunks + 60 frames
    assert!(!fx.core.has_voice());
    match fx.ev_rx.try_recv() {
        Ok(AudioEvent::TrackEnded { voice_token }) => {
            assert_eq!(voice_token, 2, "new voice got a fresh token");
        }
        other => panic!("expected TrackEnded for the new voice, got {other:?}"),
    }
    assert!(fx.ev_rx.try_recv().is_err(), "no extra events");
}

#[test]
fn device_failure_tokens_name_pending_transition_in_error_and_audible_voice_in_end() {
    let mut fx = fixture();
    // Before any voice request: DeviceError has no token and no TrackEnded.
    fx.core.device_error("no endpoint".into());
    match fx.ev_rx.try_recv() {
        Ok(AudioEvent::DeviceError {
            message,
            voice_token,
        }) => {
            assert_eq!(message, "no endpoint");
            assert_eq!(voice_token, None, "no voice was ever requested");
        }
        other => panic!("expected DeviceError, got {other:?}"),
    }
    assert!(
        fx.ev_rx.try_recv().is_err(),
        "no TrackEnded without a voice"
    );

    // Play old (token 1), then transition to pending new (token 2). A device
    // failure carries the newest requested token (2) in DeviceError and ends
    // the audible old voice with TrackEnded { voice_token: 1 }.
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(2000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.frames(), 240);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(1000, 1.0, 1.0)).unwrap();
    assert!(
        !fx.core.transition(rx_new, 100, 10),
        "old fades, new pending"
    );
    fx.core.device_error("device lost".into());

    match fx.ev_rx.try_recv() {
        Ok(AudioEvent::DeviceError {
            message,
            voice_token,
        }) => {
            assert_eq!(message, "device lost");
            assert_eq!(
                voice_token,
                Some(2),
                "most recently requested (pending) token"
            );
        }
        other => panic!("expected DeviceError, got {other:?}"),
    }
    match fx.ev_rx.try_recv() {
        Ok(AudioEvent::TrackEnded { voice_token }) => {
            assert_eq!(voice_token, 1, "audible old voice is the one that ended");
        }
        other => panic!("expected TrackEnded, got {other:?}"),
    }
    assert!(
        fx.ev_rx.try_recv().is_err(),
        "pending transition dropped without a second TrackEnded"
    );
    assert!(!fx.core.has_voice());
}

// -----------------------------------------------------------------------
// Current voice token (engine position helper)
// -----------------------------------------------------------------------

#[test]
fn current_voice_token_tracks_play_replaces_and_silent_drops() {
    let mut fx = fixture();
    assert_eq!(fx.token(), 0, "idle starts with no current voice");

    let (_tx1, rx1) = bounded(8);
    assert!(!fx.core.play(rx1));
    assert_eq!(fx.token(), 1, "Play publishes the new voice token");

    // Replacing an active voice publishes the replacement token immediately.
    let (_tx2, rx2) = bounded(8);
    assert!(fx.core.play(rx2));
    assert_eq!(fx.token(), 2);
    assert_eq!(
        fx.frames(),
        0,
        "replacement resets frames for the new voice"
    );

    // Play while held paused still loads the new voice and publishes its token.
    fx.core.set_paused(true);
    let (_tx3, rx3) = bounded(8);
    fx.core.play(rx3);
    assert_eq!(fx.token(), 3, "paused loaded voice keeps its token");

    // Stop while paused ends the loaded voice immediately and clears the token.
    fx.core.stop();
    assert_eq!(fx.token(), 0);
    assert_eq!(fx.ended_events(), 1);

    // Silent drop (`drop_voice`: SetDevice/route switch) clears without events.
    let (_tx4, rx4) = bounded(8);
    fx.core.play(rx4);
    assert_eq!(fx.token(), 4);
    fx.core.drop_voice();
    assert_eq!(fx.token(), 0);
    assert_eq!(fx.ended_events(), 0, "silent drop emits no TrackEnded");

    // Immediate FadeOut (0 ms) ends the voice and clears the token.
    let (_tx5, rx5) = bounded(8);
    fx.core.play(rx5);
    assert_eq!(fx.token(), 5);
    assert!(fx.core.fade_out(0));
    assert_eq!(fx.token(), 0);
    match fx.ev_rx.try_recv() {
        Ok(AudioEvent::TrackEnded { voice_token }) => assert_eq!(voice_token, 5),
        other => panic!("expected TrackEnded for token 5, got {other:?}"),
    }

    // Device failure ends the loaded voice and clears the token.
    let (_tx6, rx6) = bounded(8);
    fx.core.play(rx6);
    assert_eq!(fx.token(), 6);
    fx.core.device_error("device lost".into());
    assert_eq!(fx.token(), 0);
    assert!(!fx.core.has_voice());
    let events: Vec<AudioEvent> = fx.ev_rx.try_iter().collect();
    assert_eq!(events.len(), 2, "DeviceError then TrackEnded: {events:?}");
    assert!(matches!(events[0], AudioEvent::DeviceError { .. }));
    assert!(matches!(
        events[1],
        AudioEvent::TrackEnded { voice_token: 6 }
    ));
}

#[test]
fn current_voice_token_stays_on_fading_old_voice_until_transition_swap() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    assert_eq!(fx.token(), 1);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(2, &mut sink);
    assert_eq!(fx.token(), 1);
    assert_eq!(fx.frames(), 480);

    // 50 ms fade = 2400 frames = 10 chunks; old voice keeps counting.
    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(5000, 1.0, 1.0)).unwrap();
    assert!(!fx.core.transition(rx_new, 50, 20));
    assert_eq!(fx.token(), 1, "pending transition keeps the audible token");
    for step in 1..=9u64 {
        fx.render(1, &mut sink);
        assert_eq!(fx.token(), 1, "old voice token throughout its fade");
        assert_eq!(fx.frames(), 480 + step * MIX_CHUNK_FRAMES as u64);
    }
    assert_eq!(fx.ended_events(), 0);

    // The tenth chunk completes the fade and swaps to the new voice.
    fx.render(1, &mut sink);
    assert_eq!(fx.token(), 2, "swap publishes the new voice token");
    assert_eq!(fx.frames(), 0, "frames reset for the new voice");
    assert_eq!(fx.ended_events(), 0, "no TrackEnded on a transition");

    fx.render(1, &mut sink);
    assert_eq!(fx.token(), 2);
    assert_eq!(fx.frames(), 240);

    // A second transition replaces the pending stream but keeps the old token
    // until the swap, then publishes the newest token.
    let (tx_third, rx_third) = bounded(8);
    tx_third.send(chunk_of(5000, 0.25, 0.25)).unwrap();
    assert!(!fx.core.transition(rx_third, 20, 0)); // pending token 3
    assert_eq!(fx.token(), 2);
    for _ in 0..3 {
        fx.render(1, &mut sink);
        assert_eq!(fx.token(), 2);
    }
    fx.render(1, &mut sink);
    assert_eq!(fx.token(), 3, "latest pending token wins at the swap");
    assert_eq!(fx.frames(), 0);
    assert!(tx_new.send(chunk_of(10, 1.0, 1.0)).is_err());
}

#[test]
fn current_voice_token_swaps_mid_chunk_on_early_end_and_immediate_transition() {
    // Old stream ends early mid-chunk: the token switches to the new voice as
    // soon as it starts producing frames, and frames count the new voice.
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(1000, 0.5, 0.5)).unwrap();
    tx_old.send(StreamMsg::End).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink); // 240 old frames consumed; 760 left
    assert_eq!(fx.token(), 1);

    let (tx_new, rx_new) = bounded(8);
    tx_new.send(chunk_of(5000, 1.0, 1.0)).unwrap();
    assert!(!fx.core.transition(rx_new, 100, 0)); // long fade, old ends first
    assert_eq!(fx.token(), 1);
    fx.render(3, &mut sink); // 960 old frames total consumed, token still old
    assert_eq!(fx.frames(), 960);
    assert_eq!(fx.token(), 1);
    fx.render(1, &mut sink); // old runs out 40 frames into this chunk, swaps
    assert_eq!(fx.ended_events(), 0, "early end is silent for old voice");
    assert_eq!(fx.token(), 2, "token switches at the mid-chunk swap");
    assert_eq!(
        fx.frames(),
        200,
        "frames belong to the new voice after swap"
    );

    // Transition from idle (or with zero fade-out) activates the new voice
    // immediately and publishes its token at once.
    let mut fx = fixture();
    let (_tx_idle, rx_idle) = bounded(8);
    assert!(!fx.core.transition(rx_idle, 50, 10)); // token 1
    assert_eq!(fx.token(), 1, "idle transition starts immediately");

    let (_tx2, rx2) = bounded(8);
    assert!(fx.core.transition(rx2, 0, 10)); // token 2 replaces immediately
    assert_eq!(fx.token(), 2, "zero fade-out replaces immediately");
    assert_eq!(fx.frames(), 0);
    assert_eq!(fx.ended_events(), 0);
}

#[test]
fn current_voice_token_survives_paused_holding_and_resets_on_natural_or_fade_end() {
    let mut fx = fixture();
    let (tx_old, rx_old) = bounded(8);
    fx.core.play(rx_old);
    tx_old.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.token(), 1);
    assert_eq!(fx.frames(), 240);

    // Held pause keeps the loaded voice's token (frames frozen belong to it).
    fx.core.set_paused(true);
    fx.render(2, &mut sink);
    assert_eq!(fx.token(), 1, "held paused voice retains its token");
    assert_eq!(fx.frames(), 240);

    // A pending transition while paused waits without changing the token.
    let (tx_pend, rx_pend) = bounded(8);
    tx_pend.send(chunk_of(5000, 1.0, 1.0)).unwrap();
    assert!(!fx.core.transition(rx_pend, 20, 0)); // pending token 2
    fx.render(2, &mut sink);
    assert_eq!(fx.token(), 1, "paused pending transition keeps old token");
    assert_eq!(fx.frames(), 240);

    // Resume: old voice fades 20 ms = 960 frames = 4 chunks, then swaps.
    fx.core.fade_resume(0);
    for _ in 0..3 {
        fx.render(1, &mut sink);
        assert_eq!(fx.token(), 1);
    }
    fx.render(1, &mut sink);
    assert_eq!(fx.token(), 2);
    assert_eq!(fx.frames(), 0);
    assert_eq!(fx.ended_events(), 0);

    // Natural end of a voice clears the token when TrackEnded is emitted.
    let mut fx = fixture();
    let (tx, rx) = bounded(8);
    fx.core.play(rx);
    assert_eq!(fx.token(), 1);
    tx.send(chunk_of(100, 0.5, 0.5)).unwrap();
    tx.send(StreamMsg::End).unwrap();
    let mut sink = Vec::new();
    fx.render(1, &mut sink);
    assert_eq!(fx.token(), 0, "natural end clears the current token");
    assert_eq!(fx.ended_events(), 1);

    // A timed FadeOut keeps the token while fading, then clears at TrackEnded.
    let (tx2, rx2) = bounded(8);
    fx.core.play(rx2);
    assert_eq!(fx.token(), 2);
    tx2.send(chunk_of(5000, 0.5, 0.5)).unwrap();
    fx.render(2, &mut sink);
    assert!(!fx.core.fade_out(20)); // 960 frames = 4 chunks
    for _ in 0..3 {
        fx.render(1, &mut sink);
        assert_eq!(fx.token(), 2, "token stays while the fade-out runs");
    }
    assert_eq!(fx.ended_events(), 0);
    fx.render(1, &mut sink);
    assert_eq!(fx.token(), 0, "fade-out completion clears the token");
    assert_eq!(fx.ended_events(), 1);
}
