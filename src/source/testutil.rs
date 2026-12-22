//! Test support: ffmpeg-generated fixtures in a unique per-process OS temp folder,
//! stream collectors, deterministic tests and `#[ignore]`d live YouTube checks.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use crate::audio::{StreamMsg, CHANNELS, CHUNK_FRAMES, SAMPLE_RATE};
use crossbeam_channel::Receiver;

use super::decode::Decoder;
use super::{SourceEvent, StreamInput};

/// Root directory for generated source-test fixtures: a unique per-process folder
/// under the OS temp directory, removed when the tests finish.
pub fn test_root() -> PathBuf {
    std::env::temp_dir().join(format!("omm-src-tests-{}", std::process::id()))
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A per-test fixture directory under [`test_root`], removed on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let unique = format!(
            "{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let root = test_root();
        fs::create_dir_all(&root).expect("create test fixture root");
        let path = root.join(unique);
        fs::create_dir_all(&path).expect("create test fixture directory");
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
        // Succeeds only once the last test directory is gone.
        let _ = fs::remove_dir(test_root());
    }
}

fn ffmpeg(out: &Path, args: &[&str]) {
    let output = Command::new("ffmpeg")
        .arg("-v")
        .arg("error")
        .arg("-y")
        .args(args)
        .arg(out)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("ffmpeg is required to generate test fixtures: {err}"));
    assert!(
        output.status.success(),
        "ffmpeg failed for {}: {}",
        out.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn mono_44k_source(seconds: f32) -> String {
    format!("aevalsrc=0.4*sin(2*PI*440*t):s=44100:d={seconds}")
}

fn stereo_44k_source(seconds: f32) -> String {
    format!("aevalsrc=0.4*sin(2*PI*440*t)|0.4*sin(2*PI*440*t):s=44100:d={seconds}")
}

/// 16-bit PCM WAV, 44.1 kHz mono, 0.4-amplitude 440 Hz sine.
pub fn make_wav_44k_mono(out: &Path, seconds: f32) {
    let source = mono_44k_source(seconds);
    ffmpeg(
        out,
        &[
            "-f",
            "lavfi",
            "-i",
            &source,
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
        ],
    );
}

/// 16-bit PCM WAV, 48 kHz stereo, 0.3-amplitude 440 Hz sine.
pub fn make_wav_48k_stereo(out: &Path, seconds: f32) {
    let source = format!("aevalsrc=0.3*sin(2*PI*440*t)|0.3*sin(2*PI*440*t):s=48000:d={seconds}");
    ffmpeg(out, &["-f", "lavfi", "-i", &source, "-c:a", "pcm_s16le"]);
}

/// MP3 (LAME, 128 kbps), 44.1 kHz stereo.
pub fn make_mp3_44k_stereo(out: &Path, seconds: f32) {
    let source = stereo_44k_source(seconds);
    ffmpeg(
        out,
        &[
            "-f",
            "lavfi",
            "-i",
            &source,
            "-c:a",
            "libmp3lame",
            "-b:a",
            "128k",
        ],
    );
}

/// M4A (AAC-LC, 128 kbps), 44.1 kHz stereo.
pub fn make_m4a_44k_stereo(out: &Path, seconds: f32) {
    let source = stereo_44k_source(seconds);
    ffmpeg(
        out,
        &["-f", "lavfi", "-i", &source, "-c:a", "aac", "-b:a", "128k"],
    );
}

/// FLAC, 44.1 kHz stereo.
pub fn make_flac_44k_stereo(out: &Path, seconds: f32) {
    let source = stereo_44k_source(seconds);
    ffmpeg(out, &["-f", "lavfi", "-i", &source, "-c:a", "flac"]);
}

/// Decoded-stream statistics and invariant checks.
pub struct Collected {
    pub frames: usize,
    pub chunks: usize,
    pub peak: f32,
    pub all_finite: bool,
    pub chunk_sizes_ok: bool,
    pub full_except_last: bool,
    pub ended: bool,
    pub failures: Vec<String>,
}

impl Collected {
    fn new() -> Self {
        Collected {
            frames: 0,
            chunks: 0,
            peak: 0.0,
            all_finite: true,
            chunk_sizes_ok: true,
            full_except_last: true,
            ended: false,
            failures: Vec::new(),
        }
    }

    fn push_chunk(&mut self, samples: &[f32]) {
        self.chunks += 1;
        if samples.is_empty()
            || !samples.len().is_multiple_of(CHANNELS)
            || samples.len() > CHUNK_FRAMES * CHANNELS
        {
            self.chunk_sizes_ok = false;
        }
        self.frames += samples.len() / CHANNELS;
        for &sample in samples {
            if !sample.is_finite() {
                self.all_finite = false;
            }
            self.peak = self.peak.max(sample.abs());
        }
    }

    fn note_chunk_shape(&mut self, previous_was_full: &mut bool, samples_len: usize) {
        if !*previous_was_full {
            self.full_except_last = false;
        }
        *previous_was_full = samples_len == CHUNK_FRAMES * CHANNELS;
    }
}

fn collect_chunks(
    rx: &Receiver<StreamMsg>,
    events: &Receiver<SourceEvent>,
    max_frames: usize,
) -> Collected {
    let mut collected = Collected::new();
    let mut previous_was_full = true;
    while collected.frames < max_frames {
        match rx.recv() {
            Ok(StreamMsg::Chunk { samples }) => {
                collected.note_chunk_shape(&mut previous_was_full, samples.len());
                collected.push_chunk(&samples);
            }
            Ok(StreamMsg::End) => {
                collected.ended = true;
                break;
            }
            Err(_) => break,
        }
    }
    for event in events.try_iter() {
        let SourceEvent::Failed { message } = event;
        collected.failures.push(message);
    }
    collected
}

/// Consumes a `spawn_stream` stream to its `End`.
pub fn collect_spawned(rx: &Receiver<StreamMsg>, events: &Receiver<SourceEvent>) -> Collected {
    collect_chunks(rx, events, usize::MAX)
}

/// Runs `StreamInput::File` through `spawn_stream` to the end.
pub fn collect_file(path: &Path, start_ms: u64) -> Collected {
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let rx = super::spawn_stream(
        StreamInput::File {
            path: path.to_path_buf(),
        },
        start_ms,
        events_tx,
    );
    collect_spawned(&rx, &events_rx)
}

/// Runs an already opened decoder on a worker thread, stopping after `max_frames`
/// or at `End`, then drops the receiver so the decoder thread stops promptly.
pub fn drain_decoder(decoder: Decoder, start_ms: u64, max_frames: usize) -> Collected {
    let (tx, rx) = crossbeam_channel::bounded::<StreamMsg>(8);
    let events = crossbeam_channel::never::<SourceEvent>();
    let handle = std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        super::stream_decoder(decoder, start_ms, &tx, &cancel)
    });
    let collected = collect_chunks(&rx, &events, max_frames);
    drop(rx);
    drop(events);
    let _ = handle.join();
    collected
}

fn check_decoded(collected: &Collected, expected_seconds: f32, tolerance_seconds: f32) {
    assert!(collected.all_finite, "all decoded samples must be finite");
    assert!(
        collected.failures.is_empty(),
        "unexpected failures: {:?}",
        collected.failures
    );
    assert!(collected.ended, "stream must end with StreamMsg::End");
    assert!(
        collected.chunk_sizes_ok,
        "chunk size/parity invariant broken"
    );
    assert!(
        collected.full_except_last,
        "only the last chunk may be shorter than {CHUNK_FRAMES} frames"
    );
    let expected = expected_seconds * SAMPLE_RATE as f32;
    let tolerance = tolerance_seconds * SAMPLE_RATE as f32;
    assert!(
        (collected.frames as f32 - expected).abs() <= tolerance,
        "decoded {} frames ({} chunks), expected about {expected} (±{tolerance})",
        collected.frames,
        collected.chunks
    );
    assert!(
        collected.peak > 0.05,
        "decoded audio is silent (peak {})",
        collected.peak
    );
    assert!(
        collected.peak <= 1.2,
        "decoded peak {} is out of range",
        collected.peak
    );
}

#[test]
fn decodes_wav_44k_mono_to_48k_stereo() {
    let dir = TempDir::new("wav-mono");
    let path = dir.path().join("tone.wav");
    make_wav_44k_mono(&path, 2.0);
    let collected = collect_file(&path, 0);
    check_decoded(&collected, 2.0, 0.005);
    // 88,200 input frames at 44.1 kHz → exactly 96,000 frames at 48 kHz.
    assert_eq!(collected.frames, 96_000);
    assert_eq!(
        collected.chunks, 94,
        "93 full chunks of 1024 frames + one 768-frame chunk"
    );
    assert!(
        (0.2..=0.45).contains(&collected.peak),
        "unexpected peak {} for a 0.4-amplitude sine",
        collected.peak
    );
}

#[test]
fn decodes_wav_48k_stereo_without_resampling() {
    let dir = TempDir::new("wav-stereo");
    let path = dir.path().join("tone48.wav");
    make_wav_48k_stereo(&path, 0.5);
    let collected = collect_file(&path, 0);
    check_decoded(&collected, 0.5, 0.001);
    assert_eq!(collected.frames, 24_000);
    assert!(
        (0.15..=0.35).contains(&collected.peak),
        "peak {}",
        collected.peak
    );
}

#[test]
fn decodes_mp3() {
    let dir = TempDir::new("mp3");
    let path = dir.path().join("tone.mp3");
    make_mp3_44k_stereo(&path, 1.5);
    let collected = collect_file(&path, 0);
    check_decoded(&collected, 1.5, 0.12);
}

#[test]
fn decodes_m4a_aac() {
    let dir = TempDir::new("m4a");
    let path = dir.path().join("tone.m4a");
    make_m4a_44k_stereo(&path, 1.5);
    let collected = collect_file(&path, 0);
    check_decoded(&collected, 1.5, 0.12);
}

#[test]
fn decodes_flac() {
    let dir = TempDir::new("flac");
    let path = dir.path().join("tone.flac");
    make_flac_44k_stereo(&path, 1.5);
    let collected = collect_file(&path, 0);
    check_decoded(&collected, 1.5, 0.01);
}

#[test]
fn start_ms_skips_exact_frames_for_wav() {
    let dir = TempDir::new("skip-wav");
    let path = dir.path().join("tone.wav");
    make_wav_44k_mono(&path, 2.0);

    // 2.0 s decoded = 96,000 frames; skipping 500 ms leaves 72,000 frames.
    let collected = collect_file(&path, 500);
    check_decoded(&collected, 1.5, 0.001);
    assert_eq!(collected.frames, 72_000);
    assert_eq!(collected.chunks, 71, "70 full chunks + one 320-frame chunk");

    let collected = collect_file(&path, 0);
    assert_eq!(collected.frames, 96_000);
}

#[test]
fn start_ms_skips_approximately_for_mp3() {
    let dir = TempDir::new("skip-mp3");
    let path = dir.path().join("tone.mp3");
    make_mp3_44k_stereo(&path, 1.5);
    let collected = collect_file(&path, 500);
    check_decoded(&collected, 1.0, 0.12);
}

#[test]
fn start_ms_at_or_past_the_end_ends_quietly() {
    let dir = TempDir::new("skip-end");
    let path = dir.path().join("tone.wav");
    make_wav_44k_mono(&path, 2.0);

    for start_ms in [2_000, 2_500, 60_000] {
        let collected = collect_file(&path, start_ms);
        assert!(
            collected.failures.is_empty(),
            "{start_ms} ms: {:?}",
            collected.failures
        );
        assert!(collected.ended);
        assert_eq!(collected.frames, 0, "{start_ms} ms");
        assert_eq!(collected.chunks, 0, "{start_ms} ms");
    }
}

#[test]
fn missing_file_reports_failure_then_ends() {
    let dir = TempDir::new("missing");
    let path = dir.path().join("does-not-exist.wav");
    let collected = collect_file(&path, 0);
    assert!(collected.ended, "the stream must still end");
    assert_eq!(collected.chunks, 0);
    assert_eq!(collected.failures.len(), 1, "{:?}", collected.failures);
    assert!(
        collected.failures[0].contains("File not found"),
        "{:?}",
        collected.failures
    );
}

#[test]
fn corrupt_file_reports_failure_then_ends() {
    let dir = TempDir::new("corrupt");
    let path = dir.path().join("garbage.mp3");
    fs::write(
        &path,
        b"this is definitely not an audio stream, just plain text bytes",
    )
    .unwrap();
    let collected = collect_file(&path, 0);
    assert!(collected.ended, "the stream must still end");
    assert_eq!(collected.chunks, 0);
    assert_eq!(collected.failures.len(), 1, "{:?}", collected.failures);
    let message = &collected.failures[0];
    assert!(message.contains("garbage.mp3"), "{message}");
    assert!(
        message.split(": ").count() >= 2,
        "expected a reason in: {message}"
    );
}

#[test]
fn empty_file_reports_failure() {
    let dir = TempDir::new("empty");
    let path = dir.path().join("empty.wav");
    fs::write(&path, b"").unwrap();
    let collected = collect_file(&path, 0);
    assert!(collected.ended);
    assert_eq!(collected.failures.len(), 1, "{:?}", collected.failures);
}

#[test]
fn directory_path_reports_failure() {
    let dir = TempDir::new("directory");
    let collected = collect_file(dir.path(), 0);
    assert!(collected.ended);
    assert_eq!(collected.failures.len(), 1, "{:?}", collected.failures);
    assert!(
        collected.failures[0].contains("Not a file"),
        "{:?}",
        collected.failures
    );
}

#[test]
fn dropping_the_receiver_stops_the_decoder_promptly() {
    let dir = TempDir::new("drop");
    let path = dir.path().join("long.wav");
    make_wav_44k_mono(&path, 30.0);
    let decoder = Decoder::open_file(&path).expect("open long wav");
    let (tx, rx) = crossbeam_channel::bounded::<StreamMsg>(8);
    let handle = std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        super::stream_decoder(decoder, 0, &tx, &cancel)
    });
    for _ in 0..2 {
        match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(StreamMsg::Chunk { .. }) => {}
            other => panic!("expected a chunk, got {other:?}"),
        }
    }
    // Let the decoder fill the bounded channel and block on send.
    std::thread::sleep(std::time::Duration::from_millis(100));
    drop(rx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !handle.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        handle.is_finished(),
        "decoder thread kept running after the receiver was dropped"
    );
    handle
        .join()
        .expect("decoder thread must not panic")
        .expect("decoder must finish without error");
}

#[test]
fn a_reset_loop_is_bounded() {
    let dir = TempDir::new("reset-cap");
    let path = dir.path().join("tone.wav");
    make_wav_48k_stereo(&path, 0.2);
    let mut decoder = Decoder::open_file(&path).expect("open wav");
    // 64 consecutive resets without a decoded packet is the cap; the 65th bails.
    decoder.set_consecutive_resets(64);
    let err = match decoder.try_reset() {
        Ok(()) => panic!("reset loop must bail out"),
        Err(err) => err,
    };
    assert!(err.contains("resetting"), "{err}");
}

#[test]
fn spawn_stream_reports_events_on_the_shared_channel() {
    // A failed stream still delivers exactly one Failed event before End, so a
    // caller draining events after End sees the failure deterministically.
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let rx = super::spawn_stream(
        StreamInput::File {
            path: PathBuf::from(r"Z:\definitely\missing\file.wav"),
        },
        0,
        events_tx,
    );
    let collected = collect_spawned(&rx, &events_rx);
    assert!(collected.ended);
    assert_eq!(collected.failures.len(), 1);
    assert!(rx.recv().is_err(), "no messages may follow End");
}

#[test]
fn cancelled_stream_stops_promptly_without_failure_event() {
    let dir = TempDir::new("cancel-stream");
    let path = dir.path().join("tone.wav");
    make_wav_44k_mono(&path, 5.0);
    let cancel = Arc::new(AtomicBool::new(false));
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let rx = super::spawn_stream_with_cancel(
        StreamInput::File { path },
        0,
        events_tx,
        Arc::clone(&cancel),
    );
    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(StreamMsg::Chunk { .. }) => {}
        other => panic!("expected a first chunk, got {other:?}"),
    }
    cancel.store(true, Ordering::SeqCst);
    let stopped_at = std::time::Instant::now();
    let collected = collect_spawned(&rx, &events_rx);
    assert!(
        collected.ended,
        "a cancelled stream must still end with End"
    );
    assert!(
        collected.failures.is_empty(),
        "cancellation must not emit a failure: {:?}",
        collected.failures
    );
    assert!(
        stopped_at.elapsed() < std::time::Duration::from_secs(2),
        "cancellation took too long: {:?}",
        stopped_at.elapsed()
    );
    assert!(
        collected.frames < 5 * SAMPLE_RATE as usize,
        "decoder kept reading the whole 5 s file after cancellation: {} frames",
        collected.frames
    );
    assert!(rx.recv().is_err(), "no messages may follow End");
}

#[test]
fn pre_cancelled_stream_ends_quietly_even_for_missing_input() {
    let cancel = Arc::new(AtomicBool::new(true));
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let rx = super::spawn_stream_with_cancel(
        StreamInput::File {
            path: PathBuf::from(r"Z:\definitely\missing\cancelled.wav"),
        },
        0,
        events_tx,
        cancel,
    );
    let collected = collect_spawned(&rx, &events_rx);
    assert!(collected.ended);
    assert_eq!(collected.frames, 0);
    assert!(
        collected.failures.is_empty(),
        "pre-cancelled stream must not report a failure: {:?}",
        collected.failures
    );
}

// ---------------------------------------------------------------------------
// Live YouTube checks — manual, run with `cargo test source:: -- --ignored`.
// They use the real network (yt-dlp + YouTube) and are not part of `cargo test`.
// ---------------------------------------------------------------------------

const LIVE_VIDEO: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
const LIVE_MIX_PLAYLIST: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RDdQw4w9WgXcQ";

#[test]
#[ignore = "live network: runs yt-dlp against YouTube (manual verification)"]
fn live_resolve_youtube_video_and_playlist() {
    match super::resolve_youtube(LIVE_VIDEO, "").expect("resolve live video") {
        super::YoutubeInfo::Video {
            title,
            channel,
            duration_ms,
            url,
        } => {
            println!("live video: title={title:?} channel={channel:?} duration_ms={duration_ms:?} url={url}");
            assert!(!title.is_empty());
            assert!(title.to_lowercase().contains("rick astley"), "{title}");
            assert!(channel.is_some());
            let duration_ms = duration_ms.expect("video duration");
            assert!(
                (duration_ms as i64 - 213_000).abs() < 15_000,
                "{duration_ms}"
            );
            assert_eq!(url, LIVE_VIDEO);
        }
        other => panic!("expected YoutubeInfo::Video, got {other:?}"),
    }

    match super::resolve_youtube(LIVE_MIX_PLAYLIST, "").expect("resolve live playlist") {
        super::YoutubeInfo::Playlist { title, entries } => {
            println!("live playlist: title={title:?} entries={}", entries.len());
            for entry in entries.iter().take(3) {
                println!(
                    "  entry: url={} title={:?} channel={:?} duration_ms={:?}",
                    entry.url, entry.title, entry.channel, entry.duration_ms
                );
            }
            assert!(!title.is_empty());
            assert!(!entries.is_empty());
            assert!(entries.len() <= super::ytdlp::MAX_PLAYLIST_ENTRIES);
            assert!(entries
                .iter()
                .all(|e| e.url.starts_with("https://www.youtube.com/watch?v=")));
            assert!(entries.iter().all(|e| !e.title.is_empty()));
        }
        other => panic!("expected YoutubeInfo::Playlist, got {other:?}"),
    }
}

#[test]
#[ignore = "live network: streams a real YouTube video (manual verification)"]
fn live_stream_youtube_video() {
    let (events_tx, events_rx) = crossbeam_channel::unbounded::<SourceEvent>();
    let rx = super::spawn_stream(
        StreamInput::Youtube {
            url: LIVE_VIDEO.to_string(),
            ytdlp: String::new(),
        },
        0,
        events_tx,
    );
    let target = 5 * SAMPLE_RATE as usize + 1;
    let collected = collect_chunks(&rx, &events_rx, target);
    println!(
        "live stream: frames={} chunks={} peak={:.4} ended={} failures={:?}",
        collected.frames, collected.chunks, collected.peak, collected.ended, collected.failures
    );
    assert!(collected.failures.is_empty(), "{:?}", collected.failures);
    assert!(collected.all_finite);
    assert!(collected.chunk_sizes_ok);
    assert!(collected.full_except_last);
    assert!(
        collected.frames > 5 * SAMPLE_RATE as usize,
        "only {} frames",
        collected.frames
    );
    assert!(
        collected.peak > 0.01 && collected.peak <= 1.2,
        "peak {}",
        collected.peak
    );
}

#[test]
#[ignore = "live network: resolves and streams the direct googlevideo URL (manual verification)"]
fn live_youtube_direct_http_decodes() {
    let exe = super::find_ytdlp("").expect("yt-dlp on PATH");
    let stream = super::ytdlp::resolve_stream(LIVE_VIDEO, &exe)
        .expect("resolve direct stream")
        .expect("a direct HTTP(S) stream URL");
    let host = stream.url.split('/').nth(2).unwrap_or("?").to_string();
    let header_names: Vec<&str> = stream
        .headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    println!("direct stream: host={host} headers={header_names:?}");
    let decoder =
        Decoder::open_http(&stream.url, &stream.headers).expect("open direct HTTP stream");
    let collected = drain_decoder(decoder, 0, 5 * SAMPLE_RATE as usize + 1);
    println!(
        "direct http: frames={} chunks={} peak={:.4} ended={} failures={:?}",
        collected.frames, collected.chunks, collected.peak, collected.ended, collected.failures
    );
    assert!(collected.all_finite);
    assert!(collected.chunk_sizes_ok);
    assert!(collected.full_except_last);
    assert!(
        collected.frames > 5 * SAMPLE_RATE as usize,
        "only {} frames",
        collected.frames
    );
    assert!(
        collected.peak > 0.01 && collected.peak <= 1.2,
        "peak {}",
        collected.peak
    );
}

#[test]
#[ignore = "live network: pipes a real YouTube video through yt-dlp (manual verification)"]
fn live_youtube_pipe_fallback_decodes() {
    let exe = super::find_ytdlp("").expect("yt-dlp on PATH");
    let cancel = Arc::new(AtomicBool::new(false));
    let decoder = super::open_youtube_pipe(LIVE_VIDEO, &exe, &cancel).expect("open yt-dlp pipe");
    let target = 5 * SAMPLE_RATE as usize + 1;
    let collected = drain_decoder(decoder, 0, target);
    println!(
        "live pipe: frames={} chunks={} peak={:.4} ended={} failures={:?}",
        collected.frames, collected.chunks, collected.peak, collected.ended, collected.failures
    );
    assert!(collected.all_finite);
    assert!(collected.chunk_sizes_ok);
    assert!(collected.full_except_last);
    assert!(
        collected.frames > 5 * SAMPLE_RATE as usize,
        "only {} frames",
        collected.frames
    );
    assert!(
        collected.peak > 0.01 && collected.peak <= 1.2,
        "peak {}",
        collected.peak
    );
}

#[allow(dead_code)]
fn _assert_send_sync<T: Send + Sync>() {}

#[test]
fn http_source_is_send_and_sync() {
    _assert_send_sync::<super::http::HttpMediaSource>();
}
