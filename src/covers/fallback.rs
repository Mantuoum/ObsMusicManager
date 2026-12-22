//! Deterministic synthetic showcase covers used when a track has no real cover art.
//!
//! The palette, diagonal gradient and contrasting diagonal band match the original
//! demo generator in `src/ui/demo.rs`, so headless demo snapshots and runtime
//! fallbacks render the same look.

use crate::api::{normalized_path, CoverImage, Track, TrackSource};

use super::image_ops::clamp_size;

/// Number of synthetic showcase covers (one per palette entry).
pub const SHOWCASE_COUNT: usize = 8;

/// Palette pairs (start, end) for the showcase covers.
const HUES: [([u8; 3], [u8; 3]); SHOWCASE_COUNT] = [
    ([31, 90, 200], [160, 140, 255]),
    ([0, 140, 160], [120, 240, 170]),
    ([210, 70, 90], [250, 190, 90]),
    ([70, 100, 220], [130, 220, 245]),
    ([150, 80, 200], [240, 150, 200]),
    ([190, 130, 40], [245, 220, 120]),
    ([40, 120, 80], [170, 220, 110]),
    ([95, 100, 135], [220, 210, 240]),
];

/// Half-width of the diagonal band for the reference 96 px size.
const REFERENCE_SIZE: u32 = 96;
const REFERENCE_BAND: u32 = 6;

/// Renders showcase cover `index` (wrapping `% SHOWCASE_COUNT`) as a `size`x`size`
/// opaque RGBA image: a two-colour diagonal gradient with a contrasting diagonal
/// band. `size` is clamped to the supported cover bounds (16..=256).
pub fn showcase_cover(index: usize, size: u32) -> CoverImage {
    let size = clamp_size(size);
    let (a, b) = HUES[index % SHOWCASE_COUNT];
    // Band half-width and gradient denominator scale with the rendered size; at the
    // reference 96 px these are exactly the demo values (band 6, divisor 2 * 95).
    let band = ((REFERENCE_BAND * size) / REFERENCE_SIZE).max(1);
    let last = size - 1;
    let mut rgba = vec![0u8; size as usize * size as usize * 4];
    for y in 0..size {
        for x in 0..size {
            let t = (x + y) as f32 / (2.0 * last as f32);
            let stripe = if (x as i32 - y as i32).unsigned_abs() < band {
                0.7
            } else {
                0.0
            };
            let mix = (t * (1.0 - stripe) + stripe).clamp(0.0, 1.0);
            let ch = |i: usize| -> u8 {
                (a[i] as f32 + (b[i] as f32 - a[i] as f32) * mix).round() as u8
            };
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = ch(0);
            rgba[idx + 1] = ch(1);
            rgba[idx + 2] = ch(2);
            rgba[idx + 3] = 255;
        }
    }
    CoverImage {
        width: size,
        height: size,
        rgba: rgba.into(),
    }
}

/// FNV-1a 64-bit offset basis.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64-bit prime.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Stable pseudo-random showcase index in `0..SHOWCASE_COUNT` for `track`.
///
/// Derived from the track's stable source identity (normalised local path or
/// trimmed YouTube URL) plus its title via FNV-1a, so the same source always maps
/// to the same showcase cover across restarts and cache eviction.
pub fn showcase_index_for_track(track: &Track) -> usize {
    let mut hash = FNV_OFFSET;
    match &track.source {
        TrackSource::Local { path } => {
            hash = fnv1a_update(hash, b"local:");
            hash = fnv1a_update(hash, normalized_path(path).as_bytes());
        }
        TrackSource::Youtube { url } => {
            hash = fnv1a_update(hash, b"youtube:");
            hash = fnv1a_update(hash, url.trim().as_bytes());
        }
    }
    hash = fnv1a_update(hash, b"\0");
    hash = fnv1a_update(hash, track.title.as_bytes());
    (hash % SHOWCASE_COUNT as u64) as usize
}

/// Showcase cover for `track`: [`showcase_cover`] with [`showcase_index_for_track`].
pub fn showcase_cover_for_track(track: &Track, size: u32) -> CoverImage {
    showcase_cover(showcase_index_for_track(track), size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn pixel(cover: &CoverImage, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * cover.width + x) * 4) as usize;
        let slice = &cover.rgba[offset..offset + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    }

    /// The original `src/ui/demo.rs` algorithm at its fixed 96 px size.
    fn old_demo_cover(index: usize) -> Vec<u8> {
        let size = 96u32;
        let (a, b) = HUES[index % 8];
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        for y in 0..size {
            for x in 0..size {
                let t = (x + y) as f32 / (2.0 * (size - 1) as f32);
                let stripe = if (x as i32 - y as i32).abs() < 6 {
                    0.7
                } else {
                    0.0
                };
                let mix = (t * (1.0 - stripe) + stripe).clamp(0.0, 1.0);
                let ch = |i: usize| -> u8 {
                    (a[i] as f32 + (b[i] as f32 - a[i] as f32) * mix).round() as u8
                };
                let idx = ((y * size + x) * 4) as usize;
                rgba[idx] = ch(0);
                rgba[idx + 1] = ch(1);
                rgba[idx + 2] = ch(2);
                rgba[idx + 3] = 255;
            }
        }
        rgba
    }

    fn track(id: u64, source: TrackSource, title: &str) -> Track {
        Track {
            id,
            source,
            title: title.into(),
            channel: None,
            duration_ms: None,
            group_id: None,
        }
    }

    #[test]
    fn showcase_matches_old_demo_algorithm_at_96() {
        for index in 0..SHOWCASE_COUNT {
            let cover = showcase_cover(index, 96);
            assert_eq!((cover.width, cover.height), (96, 96));
            assert_eq!(cover.rgba.len(), 96 * 96 * 4);
            assert_eq!(
                cover.rgba.as_ref(),
                old_demo_cover(index).as_slice(),
                "index {index} must match the old demo_cover pixels at 96 px"
            );
        }
        // Spot-check pixels of index 0 (old demo track id 1): opaque everywhere.
        let cover = showcase_cover(0, 96);
        for pixel in cover.rgba.as_chunks::<4>().0 {
            assert_eq!(pixel[3], 255, "showcase pixels must be opaque");
        }
        // The diagonal stripe raises the mix over the plain gradient at (0,0).
        let corner = pixel(&cover, 0, 0);
        let gradient_only = [31u8, 90, 200];
        assert!(corner[0] > gradient_only[0], "{corner:?}");
        // (95,95) is the far end of the gradient, also on the diagonal stripe.
        let far = pixel(&cover, 95, 95);
        assert!(far[2] > corner[2], "far corner is brighter: {far:?}");
    }

    #[test]
    fn showcase_sizes_scale_and_are_valid_and_opaque() {
        for size in [0, 1, 16, 48, 96, 128, 256, 1000] {
            let cover = showcase_cover(3, size);
            let expected = clamp_size(size);
            assert_eq!((cover.width, cover.height), (expected, expected), "{size}");
            assert_eq!(cover.rgba.len(), (expected * expected * 4) as usize);
            for (i, px) in cover.rgba.as_chunks::<4>().0.iter().enumerate() {
                assert_eq!(px[3], 255, "size {size} pixel {i}");
            }
        }
    }

    #[test]
    fn showcase_index_wraps_modulo_count() {
        for index in 0..SHOWCASE_COUNT {
            let a = showcase_cover(index, 64);
            let b = showcase_cover(index + SHOWCASE_COUNT, 64);
            let c = showcase_cover(index + SHOWCASE_COUNT * 3, 64);
            assert_eq!(a.rgba, b.rgba, "index {index} wrap");
            assert_eq!(a.rgba, c.rgba, "index {index} wrap x3");
        }
        // Consecutive indices have distinct palettes.
        for index in 0..SHOWCASE_COUNT {
            let a = showcase_cover(index, 32);
            let b = showcase_cover(index + 1, 32);
            assert_ne!(a.rgba, b.rgba, "index {index} vs next");
        }
    }

    #[test]
    fn showcase_index_is_stable_per_track_source() {
        let t = track(
            1,
            TrackSource::Local {
                path: PathBuf::from(r"D:\Music\Song.mp3"),
            },
            "Song",
        );
        let first = showcase_index_for_track(&t);
        assert!(first < SHOWCASE_COUNT);
        for _ in 0..5 {
            assert_eq!(showcase_index_for_track(&t), first);
        }
        // Track id and metadata do not affect the fallback.
        let same = Track {
            id: 999,
            channel: Some("Other".into()),
            duration_ms: Some(1),
            group_id: Some(2),
            ..t.clone()
        };
        assert_eq!(showcase_index_for_track(&same), first);

        // Local path normalisation: case and separators do not change the index.
        let variant = track(
            1,
            TrackSource::Local {
                path: PathBuf::from("d:/music/song.MP3"),
            },
            "Song",
        );
        assert_eq!(showcase_index_for_track(&variant), first);

        // YouTube URL is trimmed before hashing.
        let yt = track(
            2,
            TrackSource::Youtube {
                url: "https://youtu.be/abc123".into(),
            },
            "YT",
        );
        let yt_padded = track(
            2,
            TrackSource::Youtube {
                url: "  https://youtu.be/abc123  ".into(),
            },
            "YT",
        );
        assert_eq!(
            showcase_index_for_track(&yt),
            showcase_index_for_track(&yt_padded)
        );

        // showcase_cover_for_track agrees with showcase_cover(index, size).
        let cover = showcase_cover_for_track(&t, 96);
        let direct = showcase_cover(first, 96);
        assert_eq!(cover.width, direct.width);
        assert_eq!(cover.rgba, direct.rgba);
    }

    #[test]
    fn showcase_index_varies_across_sources_and_titles() {
        let mut seen = std::collections::HashSet::new();
        for i in 0..40u64 {
            let local = track(
                i + 1,
                TrackSource::Local {
                    path: PathBuf::from(format!("D:/Music/Track {i}.mp3")),
                },
                &format!("Track {i}"),
            );
            let yt = track(
                i + 100,
                TrackSource::Youtube {
                    url: format!("https://www.youtube.com/watch?v=video{i}"),
                },
                "Same title",
            );
            let idx = showcase_index_for_track(&local);
            assert!(idx < SHOWCASE_COUNT);
            assert!(showcase_index_for_track(&yt) < SHOWCASE_COUNT);
            seen.insert(idx);
        }
        assert!(
            seen.len() > 1,
            "different tracks should not all map to one showcase cover: {seen:?}"
        );

        // Same source with different titles varies the showcase index.
        let mut title_indices = std::collections::HashSet::new();
        for i in 0..20u64 {
            let t = track(
                1,
                TrackSource::Youtube {
                    url: "https://youtu.be/same".into(),
                },
                &format!("Track title number {i}"),
            );
            title_indices.insert(showcase_index_for_track(&t));
        }
        assert!(
            title_indices.len() > 1,
            "title participates in the showcase index: {title_indices:?}"
        );
    }
}
