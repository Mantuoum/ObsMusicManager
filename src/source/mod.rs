//! Audio sources: streamed decoding from local files and YouTube URLs.
//!
//! CONTRACT (owned by the source worker):
//! - `spawn_stream` starts a decoder thread that streams 48 kHz stereo f32 chunks
//!   through a bounded channel (`StreamMsg::Chunk`), ending with `StreamMsg::End`.
//!   Memory stays constant regardless of track length. It never buffers a whole track.
//! - `start_ms` skips that much decoded audio (resume support).
//! - Failures are reported through `SourceEvent::Failed` (the stream still ends).
//! - `resolve_youtube` / `find_ytdlp` are blocking helpers for worker threads.
//!
//! YouTube playback: yt-dlp resolves a direct AAC/MP4 URL (with the request
//! headers it recommends), which is streamed through the Range-capable HTTP
//! `MediaSource`. If no direct URL works (or the only format is HLS), yt-dlp's
//! stdout is piped through a non-seekable `MediaSource` instead. Either way the
//! audio is decoded as it arrives; nothing is buffered beyond the bounded chunk
//! channel.

mod decode;
mod http;
mod resampler;
mod ytdlp;

#[cfg(test)]
mod testutil;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crossbeam_channel::{Receiver, Sender};

use crate::audio::{StreamMsg, CHANNELS, CHUNK_FRAMES, SAMPLE_RATE};

pub use self::decode::probe_file_duration_ms;
use self::decode::Decoder;

/// Chunks buffered between the decoder thread and the mixer (~170 ms at 48 kHz).
const STREAM_CHANNELS: usize = 8;

#[derive(Clone, Debug)]
pub enum StreamInput {
    File {
        path: PathBuf,
    },
    /// YouTube watch URL. The source resolves a direct audio stream with yt-dlp
    /// (`ytdlp` = configured path, empty = auto-detect) and streams it.
    Youtube {
        url: String,
        ytdlp: String,
    },
}

#[derive(Debug)]
pub enum SourceEvent {
    Failed { message: String },
}

/// Spawns a decoder thread streaming 48 kHz stereo f32 chunks of `input`, skipping
/// `start_ms` milliseconds. Dropping the returned receiver stops the thread.
pub fn spawn_stream(
    input: StreamInput,
    start_ms: u64,
    events: Sender<SourceEvent>,
) -> Receiver<StreamMsg> {
    let (tx, rx) = crossbeam_channel::bounded(STREAM_CHANNELS);
    let worker_tx = tx.clone();
    let worker_events = events.clone();
    let spawned = std::thread::Builder::new()
        .name("obsmm-source".into())
        .spawn(move || {
            let outcome = open_decoder(&input)
                .and_then(|decoder| stream_decoder(decoder, start_ms, &worker_tx));
            if let Err(message) = outcome {
                let _ = worker_events.send(SourceEvent::Failed { message });
            }
            // `End` follows success and failure alike; a dropped receiver makes this a no-op.
            let _ = worker_tx.send(StreamMsg::End);
        });
    if let Err(err) = spawned {
        let _ = events.send(SourceEvent::Failed {
            message: format!("Could not start the decoder thread: {err}"),
        });
        let _ = tx.send(StreamMsg::End);
    }
    rx
}

/// Opens the decoder for a stream input (blocking; runs on the decoder thread).
fn open_decoder(input: &StreamInput) -> Result<Decoder, String> {
    match input {
        StreamInput::File { path } => Decoder::open_file(path),
        StreamInput::Youtube { url, ytdlp } => {
            let url = url.trim();
            if url.is_empty() {
                return Err("No YouTube URL given".into());
            }
            let exe = ytdlp::find_ytdlp(ytdlp).ok_or_else(|| {
                "yt-dlp was not found; install it or set its path in Settings".to_string()
            })?;
            match ytdlp::resolve_stream(url, &exe) {
                Ok(Some(stream)) => match Decoder::open_http(&stream.url, &stream.headers) {
                    Ok(decoder) => Ok(decoder),
                    // A direct URL can expire or be refused (403); fall back to piping yt-dlp's output.
                    Err(direct_err) => open_youtube_pipe(url, &exe)
                        .map_err(|pipe_err| format!("{pipe_err} (direct stream: {direct_err})")),
                },
                // yt-dlp resolved the track but exposed no plain HTTP(S) audio stream.
                Ok(None) => open_youtube_pipe(url, &exe),
                Err(message) => Err(message),
            }
        }
    }
}

/// Fallback: let yt-dlp download the selected audio to stdout and decode that.
fn open_youtube_pipe(url: &str, exe: &Path) -> Result<Decoder, String> {
    let pipe = ytdlp::YtdlpPipe::spawn(url, exe)?;
    let tail = pipe.tail_handle();
    // `ReadOnlySource` is `Send + Sync`; the decoder thread is the pipe's only reader.
    let source: Box<dyn std::io::Read + Send + Sync> = Box::new(SyncPipe(Mutex::new(pipe)));
    match Decoder::open_readonly(source, Some("mp4")) {
        Ok(decoder) => Ok(decoder),
        Err(err) => {
            let detail = ytdlp::pipe_tail(&tail);
            if detail.is_empty() {
                Err(format!("YouTube audio stream failed: {err}"))
            } else {
                Err(format!("YouTube audio stream failed: {detail}"))
            }
        }
    }
}

/// Wraps the yt-dlp pipe so it is `Sync`, as `MediaSource` requires.
struct SyncPipe(Mutex<ytdlp::YtdlpPipe>);

impl std::io::Read for SyncPipe {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.0.lock() {
            Ok(mut pipe) => std::io::Read::read(&mut *pipe, buf),
            Err(_) => Err(std::io::Error::other("yt-dlp pipe lock poisoned")),
        }
    }
}

/// Decodes `decoder` into the bounded chunk channel, skipping the first
/// `start_ms` of output (decode-and-discard; no seek or full buffer needed).
///
/// Returns `Ok(())` at end of stream or once the receiver is gone.
fn stream_decoder(
    mut decoder: Decoder,
    start_ms: u64,
    tx: &Sender<StreamMsg>,
) -> Result<(), String> {
    let mut to_skip: u64 = start_ms.saturating_mul(SAMPLE_RATE as u64) / 1000;
    let chunk_samples = CHUNK_FRAMES * CHANNELS;
    let mut staging: Vec<f32> = Vec::with_capacity(chunk_samples * 2);
    let mut block: Vec<f32> = Vec::new();

    loop {
        block.clear();
        if decoder.next_block(&mut block)? {
            if !feed(&block, &mut to_skip, &mut staging, tx) {
                return Ok(());
            }
            continue;
        }
        // End of stream: drain the resampler's interpolation tail.
        block.clear();
        decoder.flush(&mut block);
        let _ = feed(&block, &mut to_skip, &mut staging, tx);
        break;
    }

    // Flush the trailing partial chunk (whole stereo frames only).
    let whole = staging.len() - staging.len() % CHANNELS;
    if whole > 0 {
        let _ = tx.send(StreamMsg::Chunk {
            samples: staging[..whole].to_vec(),
        });
    }
    Ok(())
}

/// Skips, stages and sends `samples` as whole 1024-frame chunks (the final
/// partial chunk is flushed by the caller). Returns `false` once the receiver
/// is gone so the decoder thread can stop promptly.
fn feed(
    samples: &[f32],
    to_skip: &mut u64,
    staging: &mut Vec<f32>,
    tx: &Sender<StreamMsg>,
) -> bool {
    let mut rest = samples;
    if *to_skip > 0 {
        let frames = (rest.len() / CHANNELS) as u64;
        let skip_frames = (*to_skip).min(frames);
        rest = &rest[(skip_frames as usize) * CHANNELS..];
        *to_skip -= skip_frames;
    }
    if rest.is_empty() {
        return true;
    }
    staging.extend_from_slice(rest);
    let chunk_samples = CHUNK_FRAMES * CHANNELS;
    let mut offset = 0usize;
    while staging.len() - offset >= chunk_samples {
        let chunk = staging[offset..offset + chunk_samples].to_vec();
        if tx.send(StreamMsg::Chunk { samples: chunk }).is_err() {
            return false;
        }
        offset += chunk_samples;
    }
    if offset > 0 {
        staging.drain(..offset);
    }
    true
}

#[derive(Clone, Debug, PartialEq)]
pub struct YoutubeEntry {
    pub url: String,
    pub title: String,
    pub channel: Option<String>,
    pub duration_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub enum YoutubeInfo {
    Video {
        title: String,
        channel: Option<String>,
        duration_ms: Option<u64>,
        url: String,
    },
    Playlist {
        title: String,
        entries: Vec<YoutubeEntry>,
    },
}

/// Locate yt-dlp: configured path (if non-empty), then `yt-dlp.exe` beside the
/// current exe, then `yt-dlp` on PATH.
pub fn find_ytdlp(configured: &str) -> Option<PathBuf> {
    ytdlp::find_ytdlp(configured)
}

pub use ytdlp::install_ytdlp;

/// Blocking: resolve a YouTube video or playlist URL with yt-dlp.
pub fn resolve_youtube(url: &str, ytdlp: &str) -> Result<YoutubeInfo, String> {
    ytdlp::resolve_youtube(url, ytdlp)
}

/// Directory containing the running executable.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}
