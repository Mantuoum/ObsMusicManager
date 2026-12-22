//! Streaming decode: any Symphonia-supported source → 48 kHz stereo f32 blocks.
//!
//! Adapted from SoundDeck `audio/reader.rs` (MIT, same author), reduced to the
//! streaming path. One `Decoder` owns the format reader, the audio decoder and
//! the resampler; nothing is buffered beyond the current packet.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, Track, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions, ReadOnlySource};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Duration, TimeBase};

use super::http::{HttpMediaSource, SOURCE_BUFFER_BYTES};
use super::resampler::StereoResampler;

/// TimeBase/Duration pair → whole milliseconds (0 or overflowing values yield `None`).
fn time_base_duration_ms(time_base: TimeBase, duration: Duration) -> Option<u64> {
    let time = time_base.calc_duration(duration)?;
    let ms = time.as_millis();
    if ms <= 0 {
        return None;
    }
    u64::try_from(ms).ok()
}

fn track_duration_ms(track: &Track) -> Option<u64> {
    time_base_duration_ms(track.time_base?, track.duration?)
}

fn probe_file_duration_inner(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());
    let mut hint = Hint::new();
    if let Some(ext) = extension.as_deref() {
        hint.with_extension(ext);
    }
    let stream = MediaSourceStream::new(Box::new(file), Decoder::stream_options());
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    if let Some(track) = format.default_track(TrackType::Audio) {
        if let Some(ms) = track_duration_ms(track) {
            return Some(ms);
        }
    }
    for track in format.tracks() {
        if matches!(track.codec_params, Some(CodecParameters::Audio(_))) {
            if let Some(ms) = track_duration_ms(track) {
                return Some(ms);
            }
        }
    }
    // Containers like Matroska expose the duration on the media (segment), not the track.
    let info = format.media_info();
    time_base_duration_ms(info.time_base?, info.duration?)
}

/// Probes a local audio file's duration in milliseconds from container/track metadata via
/// Symphonia (no packets are decoded; only demuxer headers are read). Covers containers
/// whose duration `lofty` does not expose, notably Matroska. Returns `None` for missing,
/// unsupported, unreadable or zero-length files; never panics.
pub fn probe_file_duration_ms(path: &Path) -> Option<u64> {
    if !path.is_file() {
        return None;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        probe_file_duration_inner(path)
    }))
    .ok()
    .flatten()
}

/// A corrupt stream can emit a few bad packets; this many in a row is fatal.
const MAX_DECODE_ERRORS: usize = 64;
/// A chained stream resets once per logical stream; this many without a decoded
/// packet in between means the demuxer is not making progress.
const MAX_CONSECUTIVE_RESETS: usize = 64;

/// Streaming decoder producing interleaved stereo f32 at 48 kHz.
pub struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    resampler: Option<StereoResampler>,
    /// Native (rate, channels) of the current resampler.
    spec: Option<(u32, usize)>,
    consecutive_errors: usize,
    consecutive_resets: usize,
}

impl Decoder {
    fn stream_options() -> MediaSourceStreamOptions {
        MediaSourceStreamOptions {
            buffer_len: SOURCE_BUFFER_BYTES,
        }
    }

    /// Opens a local file; the format hint comes from the file extension.
    pub fn open_file(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Err(format!("File not found: {}", path.display()));
        }
        if !path.is_file() {
            return Err(format!("Not a file: {}", path.display()));
        }
        let file =
            File::open(path).map_err(|err| format!("Cannot open {}: {err}", path.display()))?;
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase());
        let stream = MediaSourceStream::new(Box::new(file), Self::stream_options());
        Self::open_stream(stream, extension.as_deref())
            .map_err(|err| format!("{}: {err}", path.display()))
    }

    /// Opens an HTTP(S) stream; the hint is MP4/M4A (YouTube audio).
    pub fn open_http(url: &str, headers: &[(String, String)]) -> Result<Self, String> {
        let source = HttpMediaSource::open(url, headers)
            .map_err(|err| format!("HTTP stream failed: {err}"))?;
        let stream = MediaSourceStream::new(Box::new(source), Self::stream_options());
        Self::open_stream(stream, Some("mp4"))
    }

    /// Opens a non-seekable reader (the yt-dlp stdout pipe).
    pub fn open_readonly(
        source: Box<dyn Read + Send + Sync>,
        extension: Option<&str>,
    ) -> Result<Self, String> {
        let stream = MediaSourceStream::new(
            Box::new(ReadOnlySource::new(source)),
            Self::stream_options(),
        );
        Self::open_stream(stream, extension)
    }

    fn open_stream(
        stream: MediaSourceStream<'static>,
        extension: Option<&str>,
    ) -> Result<Self, String> {
        let mut hint = Hint::new();
        if let Some(ext) = extension {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|err| format!("unsupported or corrupt audio: {err}"))?;
        let (track_id, decoder) = Self::configure(&*format)?;
        Ok(Self {
            format,
            decoder,
            track_id,
            resampler: None,
            spec: None,
            consecutive_errors: 0,
            consecutive_resets: 0,
        })
    }

    /// Picks the default audio track and builds a decoder for its parameters.
    ///
    /// Shared by `open_stream` and `reset_decoder`: the contract after
    /// `ResetRequired` is "re-examine the track list and re-create all decoders".
    fn configure(format: &dyn FormatReader) -> Result<(u32, Box<dyn AudioDecoder>), String> {
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| "no decodable audio track".to_string())?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .cloned()
            .ok_or_else(|| "no decodable audio track".to_string())?;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|err| format!("no decoder for this audio format: {err}"))?;
        Ok((track.id, decoder))
    }

    /// Appends the next decoded block (48 kHz stereo f32) to `out`.
    /// Returns `false` at the end of the stream.
    pub fn next_block(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(false),
                Err(SymphoniaError::ResetRequired) => {
                    self.reset_decoder()?;
                    continue;
                }
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(err) => return Err(format!("failed while reading audio: {err}")),
            };
            if packet.track_id != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    self.consecutive_errors = 0;
                    self.consecutive_resets = 0;
                    decoded
                }
                Err(SymphoniaError::DecodeError(_)) => {
                    self.consecutive_errors += 1;
                    if self.consecutive_errors > MAX_DECODE_ERRORS {
                        return Err("too many decode errors; the audio data looks corrupt".into());
                    }
                    continue;
                }
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.reset_decoder()?;
                    continue;
                }
                Err(err) => return Err(format!("failed while decoding audio: {err}")),
            };

            let spec = decoded.spec();
            let channels = spec.channels().count();
            let rate = spec.rate();
            if channels == 0 || rate == 0 {
                continue;
            }

            // A mid-stream rate or channel change rebuilds the resampler; the
            // old one's interpolation tail is flushed first.
            if self.spec != Some((rate, channels)) {
                if let Some(mut old) = self.resampler.take() {
                    out.extend_from_slice(&old.finish());
                }
                self.resampler = Some(StereoResampler::new(rate, channels));
                self.spec = Some((rate, channels));
            }

            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            let mut interleaved = Vec::with_capacity(frames * channels);
            decoded.copy_to_vec_interleaved(&mut interleaved);

            let Some(resampler) = self.resampler.as_mut() else {
                return Err("internal error: resampler missing".into());
            };
            out.extend_from_slice(&resampler.push(&interleaved));
            return Ok(true);
        }
    }

    /// Appends the resampler's interpolation tail. Call once at end of stream.
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        if let Some(mut resampler) = self.resampler.take() {
            out.extend_from_slice(&resampler.finish());
        }
        self.spec = None;
    }

    /// Recovers from a `ResetRequired` signal: only the decoder is stale, the
    /// demuxer has moved on to the next logical stream and the position is kept.
    fn reset_decoder(&mut self) -> Result<(), String> {
        self.consecutive_resets += 1;
        if self.consecutive_resets > MAX_CONSECUTIVE_RESETS {
            return Err("audio stream keeps resetting; giving up".into());
        }
        let (track_id, decoder) = Self::configure(&*self.format)?;
        self.track_id = track_id;
        self.decoder = decoder;
        // The new logical stream may use a different rate or channel count.
        self.resampler = None;
        self.spec = None;
        Ok(())
    }
}

#[cfg(test)]
impl Decoder {
    /// Test only: forces the next `ResetRequired` handling path to bail out.
    pub fn set_consecutive_resets(&mut self, value: usize) {
        self.consecutive_resets = value;
    }

    /// Test only: exposes the reset path to the cap test.
    pub fn try_reset(&mut self) -> Result<(), String> {
        self.reset_decoder()
    }
}
