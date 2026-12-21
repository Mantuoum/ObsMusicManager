//! Device mix-format parsing and sample conversion.
//!
//! Adapted from SoundDeck's `audio/wasapi.rs` (MIT, same author): shared-mode
//! devices hand out a mix format that can be IEEE float or PCM at 16/24/32
//! bits, optionally wrapped in `WAVEFORMATEXTENSIBLE`. The mixer only produces
//! 48 kHz stereo `f32`; this module converts that canonical frame into the
//! device's channel count and sample encoding.

use windows::core::GUID;
use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE};

const WAVE_FORMAT_EXTENSIBLE: u32 = 0xFFFE;
const WAVE_FORMAT_IEEE_FLOAT: u32 = 3;
const WAVE_FORMAT_PCM: u32 = 1;

/// 24-bit PCM range, as stored in the low three bytes of an i32.
const I24_MAX: i32 = 8_388_607;
const I24_MIN: i32 = -8_388_608;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SampleKind {
    F32,
    F64,
    I16,
    I24,
    I32,
}

impl SampleKind {
    /// Width of one sample in the device buffer, in bytes.
    fn sample_bytes(self) -> usize {
        match self {
            Self::F32 | Self::I32 => 4,
            Self::F64 => 8,
            Self::I16 => 2,
            Self::I24 => 3,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DeviceFormat {
    pub(crate) channels: usize,
    pub(crate) rate: u32,
    pub(crate) block_align: usize,
    pub(crate) bytes_per_sample: usize,
    pub(crate) kind: SampleKind,
}

// SAFETY: `raw` must point to a live, fully initialised WAVEFORMATEX (or a
// WAVEFORMATEXTENSIBLE whose base is a WAVEFORMATEX), as returned by
// IAudioClient::GetMixFormat.
pub(crate) unsafe fn parse_format(raw: *const WAVEFORMATEX) -> Result<DeviceFormat, String> {
    if raw.is_null() {
        return Err("Audio device returned no format".into());
    }
    let base = &*raw;
    if base.nChannels == 0 || base.nSamplesPerSec == 0 || base.nBlockAlign == 0 {
        return Err("Audio device returned an invalid format".into());
    }

    let mut tag = base.wFormatTag as u32;
    if tag == WAVE_FORMAT_EXTENSIBLE {
        if base.cbSize < 22 {
            return Err("Invalid WAVEFORMATEXTENSIBLE header".into());
        }
        let ext = &*(raw as *const WAVEFORMATEXTENSIBLE);
        let subformat = std::ptr::read_unaligned(std::ptr::addr_of!(ext.SubFormat));
        let float_guid = GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);
        let pcm_guid = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);
        if subformat == float_guid {
            tag = WAVE_FORMAT_IEEE_FLOAT;
        } else if subformat == pcm_guid {
            tag = WAVE_FORMAT_PCM;
        } else {
            return Err(format!("Unsupported device subformat {subformat:?}"));
        }
    }

    let bits = base.wBitsPerSample as u32;
    let kind = match (tag, bits) {
        (t, 32) if t == WAVE_FORMAT_IEEE_FLOAT => SampleKind::F32,
        (t, 64) if t == WAVE_FORMAT_IEEE_FLOAT => SampleKind::F64,
        (t, 16) if t == WAVE_FORMAT_PCM => SampleKind::I16,
        (t, 24) if t == WAVE_FORMAT_PCM => SampleKind::I24,
        (t, 32) if t == WAVE_FORMAT_PCM => SampleKind::I32,
        _ => {
            return Err(format!(
                "Unsupported device format: tag {tag}, {bits} bits/channel"
            ))
        }
    };

    let channels = base.nChannels as usize;
    let block_align = base.nBlockAlign as usize;
    if !block_align.is_multiple_of(channels) {
        // Truncating division here would silently give the wrong sample stride
        // and scribble one channel's samples over another's.
        return Err(format!(
            "Invalid audio block alignment: {block_align} bytes for {channels} channels"
        ));
    }
    let bytes_per_sample = block_align / channels;
    if bytes_per_sample < kind.sample_bytes() {
        return Err(format!(
            "Invalid audio format: {bytes_per_sample}-byte stride for {}-byte samples",
            kind.sample_bytes()
        ));
    }

    Ok(DeviceFormat {
        channels,
        rate: base.nSamplesPerSec,
        block_align,
        bytes_per_sample,
        kind,
    })
}

/// Integer scaling for one float sample: `+1.0` and `-1.0` land the same distance
/// from zero, rounding half away from zero, and the result is clamped to the
/// integer range so no value can wrap.
fn scale_to_int(value: f32, max: f64, min: f64) -> f64 {
    (value as f64 * max).round().clamp(min, max)
}

/// Fill one device buffer with the canonical stereo frame data.
///
/// Channel policy (deliberate, same as SoundDeck):
/// * 1 channel  — mono down-mix `(L + R) / 2`, so nothing is lost.
/// * 2 channels — left and right unchanged.
/// * more       — left/right in the first two channels, the rest digital silence.
///
/// # Safety
/// `dst` must point to at least `frames * format.block_align` writable bytes,
/// as guaranteed by `IAudioRenderClient::GetBuffer`.
pub(crate) unsafe fn write_output(
    format: &DeviceFormat,
    stereo: &[f32],
    frames: usize,
    dst: *mut u8,
) {
    let channels = format.channels;
    let bytes = format.bytes_per_sample;
    for frame in 0..frames {
        let left = stereo[frame * 2].clamp(-1.0, 1.0);
        let right = stereo[frame * 2 + 1].clamp(-1.0, 1.0);
        let base = dst.add(frame * format.block_align);
        for channel in 0..channels {
            let value = if channels == 1 {
                (left + right) * 0.5
            } else if channel == 0 {
                left
            } else if channel == 1 {
                right
            } else {
                0.0
            };
            let target = base.add(channel * bytes);
            match format.kind {
                SampleKind::F32 => (target as *mut f32).write_unaligned(value),
                SampleKind::F64 => (target as *mut f64).write_unaligned(value as f64),
                SampleKind::I16 => (target as *mut i16).write_unaligned(scale_to_int(
                    value,
                    i16::MAX as f64,
                    i16::MIN as f64,
                ) as i16),
                SampleKind::I32 => (target as *mut i32).write_unaligned(scale_to_int(
                    value,
                    i32::MAX as f64,
                    i32::MIN as f64,
                ) as i32),
                SampleKind::I24 => {
                    let sample = scale_to_int(value, I24_MAX as f64, I24_MIN as f64) as i32;
                    let raw = sample.to_le_bytes();
                    target.write(raw[0]);
                    target.add(1).write(raw[1]);
                    target.add(2).write(raw[2]);
                }
            }
            // A container wider than the sample (16-in-32, 24-in-32) leaves pad
            // bytes: clear them instead of handing the driver whatever the buffer
            // held.
            for pad in format.kind.sample_bytes()..bytes {
                target.add(pad).write(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::SAMPLE_RATE;

    fn i16_format(channels: usize) -> DeviceFormat {
        DeviceFormat {
            channels,
            rate: SAMPLE_RATE,
            block_align: channels * 2,
            bytes_per_sample: 2,
            kind: SampleKind::I16,
        }
    }

    /// Runs `write_output` over one frame and returns the raw device bytes.
    fn render_frame(format: &DeviceFormat, left: f32, right: f32) -> Vec<u8> {
        let mut buffer = vec![0u8; format.block_align];
        // SAFETY: `buffer` is exactly one frame (`block_align` bytes) and
        // `write_output` only writes inside that frame.
        unsafe { write_output(format, &[left, right], 1, buffer.as_mut_ptr()) };
        buffer
    }

    fn i16_at(bytes: &[u8], index: usize) -> i16 {
        i16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]])
    }

    #[test]
    fn integer_scaling_is_symmetric_around_zero() {
        let max = i16::MAX as f64;
        let min = i16::MIN as f64;
        assert_eq!(scale_to_int(0.0, max, min), 0.0);
        assert_eq!(scale_to_int(1.0, max, min), i16::MAX as f64);
        assert_eq!(scale_to_int(-1.0, max, min), -(i16::MAX as f64));
        assert_eq!(scale_to_int(0.5, max, min), 16_384.0);
        assert_eq!(scale_to_int(-0.5, max, min), -16_384.0);
        // Clamped: cannot wrap the integer, however hot the signal is.
        assert_eq!(scale_to_int(4.0, max, min), i16::MAX as f64);
        assert_eq!(scale_to_int(-4.0, max, min), i16::MIN as f64);
    }

    #[test]
    fn stereo_output_keeps_left_and_right() {
        let format = i16_format(2);
        let bytes = render_frame(&format, 1.0, -1.0);
        assert_eq!(i16_at(&bytes, 0), i16::MAX);
        assert_eq!(i16_at(&bytes, 1), -i16::MAX);
        assert_eq!(bytes.len(), 4);
    }

    #[test]
    fn mono_output_is_the_downmix() {
        let format = i16_format(1);
        let bytes = render_frame(&format, 1.0, -1.0);
        assert_eq!(i16_at(&bytes, 0), 0, "(1.0 + -1.0) / 2 == 0");

        let bytes = render_frame(&format, 0.5, 0.5);
        assert_eq!(i16_at(&bytes, 0), 16_384);
    }

    #[test]
    fn surround_output_leaves_the_extra_channels_silent() {
        let format = i16_format(6);
        let bytes = render_frame(&format, 0.5, -0.5);
        assert_eq!(i16_at(&bytes, 0), 16_384);
        assert_eq!(i16_at(&bytes, 1), -16_384);
        for channel in 2..6 {
            assert_eq!(i16_at(&bytes, channel), 0, "channel {channel} not silent");
        }
    }

    #[test]
    fn float_output_writes_the_sample_unchanged() {
        let format = DeviceFormat {
            channels: 2,
            rate: SAMPLE_RATE,
            block_align: 8,
            bytes_per_sample: 4,
            kind: SampleKind::F32,
        };
        let bytes = render_frame(&format, 0.25, -0.75);
        let left = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let right = f32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        assert_eq!((left, right), (0.25, -0.75));
    }

    #[test]
    fn pcm32_output_scales_and_clamps() {
        let format = DeviceFormat {
            channels: 2,
            rate: SAMPLE_RATE,
            block_align: 8,
            bytes_per_sample: 4,
            kind: SampleKind::I32,
        };
        let bytes = render_frame(&format, 0.5, 2.0);
        let left = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let right = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        assert_eq!(left, (i32::MAX as f64 * 0.5).round() as i32);
        assert_eq!(right, i32::MAX);
    }

    #[test]
    fn pcm32_inside_a_wider_container_writes_the_low_three_bytes() {
        let format = DeviceFormat {
            channels: 1,
            rate: SAMPLE_RATE,
            block_align: 4,
            bytes_per_sample: 4,
            kind: SampleKind::I24,
        };
        let bytes = render_frame(&format, 0.5, 0.5);
        let sample = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]);
        assert_eq!(sample, (I24_MAX as f64 * 0.5).round() as i32);
        assert_eq!(bytes[3], 0, "the pad byte must be cleared");
    }

    /// Runs `write_output` over one frame into a buffer pre-filled with garbage,
    /// so any byte it failed to write is obvious.
    fn render_frame_over_garbage(format: &DeviceFormat, left: f32, right: f32) -> Vec<u8> {
        let mut buffer = vec![0xABu8; format.block_align];
        // SAFETY: `buffer` is exactly one frame (`block_align` bytes) and
        // `write_output` only writes inside that frame.
        unsafe { write_output(format, &[left, right], 1, buffer.as_mut_ptr()) };
        buffer
    }

    #[test]
    fn a_16_bit_sample_in_a_wider_container_clears_its_pad_bytes() {
        // 16-in-32: a stride of 4 bytes leaves two pad bytes per sample.
        let format = DeviceFormat {
            channels: 2,
            rate: SAMPLE_RATE,
            block_align: 8,
            bytes_per_sample: 4,
            kind: SampleKind::I16,
        };
        let bytes = render_frame_over_garbage(&format, 0.5, -0.5);
        assert_eq!(i16_at(&bytes, 0), 16_384);
        assert_eq!((bytes[2], bytes[3]), (0, 0), "left pad bytes not cleared");
        assert_eq!(i16_at(&bytes, 2), -16_384);
        assert_eq!((bytes[6], bytes[7]), (0, 0), "right pad bytes not cleared");
    }

    fn wave_format(channels: u16, bits: u16, block_align: u16) -> WAVEFORMATEX {
        WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: channels,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 0,
        }
    }

    #[test]
    fn an_indivisible_block_align_is_rejected() {
        let raw = wave_format(4, 32, 14); // 14 / 4 would truncate to a 3-byte stride
                                          // SAFETY: the pointer is a live, fully initialised `WAVEFORMATEX`.
        let parsed = unsafe { parse_format(&raw) };
        assert!(parsed.is_err(), "indivisible block align must fail loudly");
    }

    #[test]
    fn a_valid_format_parses_the_sample_stride() {
        let raw = wave_format(2, 32, 8);
        // SAFETY: the pointer is a live, fully initialised `WAVEFORMATEX`.
        let format = unsafe { parse_format(&raw) }.expect("stereo f32 is supported");
        assert_eq!(format.channels, 2);
        assert_eq!(format.rate, SAMPLE_RATE);
        assert_eq!(format.bytes_per_sample, 4);
        assert_eq!(format.block_align, 8);
        assert_eq!(format.kind, SampleKind::F32);
    }

    #[test]
    fn a_stride_narrower_than_the_sample_is_rejected() {
        let raw = wave_format(2, 32, 4); // 2-byte stride for a 4-byte f32 sample
                                         // SAFETY: the pointer is a live, fully initialised `WAVEFORMATEX`.
        let parsed = unsafe { parse_format(&raw) };
        assert!(parsed.is_err());
    }

    #[test]
    fn a_null_or_degenerate_format_is_rejected() {
        // SAFETY: a null pointer is explicitly handled before any dereference.
        assert!(unsafe { parse_format(std::ptr::null()) }.is_err());
        let mut raw = wave_format(2, 32, 8);
        raw.nChannels = 0;
        assert!(unsafe { parse_format(&raw) }.is_err());
    }
}
