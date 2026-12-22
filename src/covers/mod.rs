//! Cover art loading (local embedded/folder art + YouTube thumbnails). Blocking: worker threads only.
//!
//! [`load_cover`] is the entry point: it checks the on-disk cache, then extracts
//! or downloads cover bytes and normalises them to a square RGBA image. Every
//! failure returns `None`; nothing here panics on bad files or network errors.
//!
//! When a track has no cover art, callers can draw a deterministic gradient
//! showcase placeholder with [`showcase_cover_for_track`] (see the re-exported
//! fallback helpers below).

mod cache;
mod fallback;
mod image_ops;
mod local;
mod youtube;

#[cfg(test)]
mod testutil;

use std::path::Path;

use crate::api::{CoverImage, Track, TrackSource};

pub use fallback::{
    showcase_cover, showcase_cover_for_track, showcase_index_for_track, SHOWCASE_COUNT,
};
pub use image_ops::{MAX_COVER_SIZE, MIN_COVER_SIZE};

/// Stable 16-hex hash prefix shared by every cached cover of `track`.
pub fn cache_prefix(track: &Track) -> String {
    cache::cache_prefix(track)
}

/// Remove every cached size of `track`'s cover from `cache_dir`; returns the count removed.
pub fn remove_cached_cover(track: &Track, cache_dir: &Path) -> usize {
    cache::remove_cached(cache_dir, track)
}

/// Loads a square `size`x`size` RGBA cover for `track`, caching under `cache_dir` if useful.
/// Returns None when no cover is available. Blocking; never call on the UI or engine thread.
pub fn load_cover(track: &Track, cache_dir: &Path, size: u32) -> Option<CoverImage> {
    let size = image_ops::clamp_size(size);
    let key = cache::cache_key(track, size);
    if let Some(cover) = cache::read(cache_dir, &key, size) {
        return Some(cover);
    }
    let bytes = match &track.source {
        TrackSource::Local { path } => local::cover_bytes(path),
        TrackSource::Youtube { url } => youtube::fetch_cover_bytes(url),
    }?;
    let cover = image_ops::decode_square(&bytes, size)?;
    cache::write(cache_dir, &key, &cover);
    Some(cover)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Track, TrackSource};
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::testutil::TempDir;

    fn track_for(path: &Path) -> Track {
        Track {
            id: 7,
            source: TrackSource::Local {
                path: path.to_path_buf(),
            },
            title: "Test track".into(),
            channel: None,
            duration_ms: None,
            group_id: None,
        }
    }

    fn youtube_track(url: &str) -> Track {
        Track {
            id: 8,
            source: TrackSource::Youtube {
                url: url.to_string(),
            },
            title: "YT track".into(),
            channel: None,
            duration_ms: None,
            group_id: None,
        }
    }

    fn sample_png(width: u32, height: u32) -> Vec<u8> {
        // Blue inner block, red outer columns: the centre crop must drop the red.
        let mut img = image::RgbImage::new(width, height);
        let left = width / 4;
        let right = width - width / 4;
        for (x, _y, pixel) in img.enumerate_pixels_mut() {
            *pixel = if x >= left && x < right {
                image::Rgb([0, 0, 255])
            } else {
                image::Rgb([255, 0, 0])
            };
        }
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    fn cache_entries(dir: &Path) -> Vec<PathBuf> {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)
            .map(|iter| iter.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        entries.sort();
        entries
    }

    #[test]
    fn local_folder_cover_is_loaded_and_cached() {
        let dir = TempDir::new("cover-folder");
        let music_dir = dir.path().join("music");
        fs::create_dir_all(&music_dir).unwrap();
        let track_path = music_dir.join("song.mp3");
        fs::write(&track_path, b"not really an mp3").unwrap();
        fs::write(music_dir.join("folder.png"), sample_png(40, 20)).unwrap();
        let cache_dir = dir.path().join("covers");

        let cover = load_cover(&track_for(&track_path), &cache_dir, 96).expect("cover from folder");
        assert_eq!((cover.width, cover.height), (96, 96));
        assert_eq!(cover.rgba.len(), 96 * 96 * 4);
        // Centre crop removed the red columns: everything is blue and opaque.
        for pixel in cover.rgba.as_chunks::<4>().0 {
            assert_eq!(&pixel[..3], &[0, 0, 255]);
            assert_eq!(pixel[3], 255);
        }

        // One cache file named {16 hex}-{size}.rgba was written.
        let entries = cache_entries(&cache_dir);
        assert_eq!(entries.len(), 1, "{entries:?}");
        let name = entries[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(name.ends_with("-96.rgba"), "{name}");
        let hash = name.trim_end_matches("-96.rgba");
        assert_eq!(hash.len(), 16, "{name}");
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");

        // Delete the source image: the next call must come from the cache.
        fs::remove_file(music_dir.join("folder.png")).unwrap();
        let cached = load_cover(&track_for(&track_path), &cache_dir, 96).expect("cover from cache");
        assert_eq!(cached.rgba, cover.rgba);
        assert_eq!((cached.width, cached.height), (96, 96));
    }

    #[test]
    fn corrupt_cache_falls_back_and_is_rewritten() {
        let dir = TempDir::new("cover-corrupt-cache");
        let music_dir = dir.path().join("music");
        fs::create_dir_all(&music_dir).unwrap();
        let track_path = music_dir.join("song.mp3");
        fs::write(&track_path, b"not really an mp3").unwrap();
        let image_path = music_dir.join("cover.png");
        fs::write(&image_path, sample_png(20, 40)).unwrap();
        let cache_dir = dir.path().join("covers");

        let first = load_cover(&track_for(&track_path), &cache_dir, 64).expect("first load");
        let cache_file = cache_entries(&cache_dir).pop().expect("cache file");
        let valid_cache = fs::read(&cache_file).unwrap();
        assert_eq!(&valid_cache[..4], b"OMMC");
        assert_eq!(valid_cache[4], 1);

        // Truncated / garbage cache: source is read again and the cache is rewritten.
        for garbage in [&b"garbage"[..], &valid_cache[..valid_cache.len() - 1]] {
            fs::write(&cache_file, garbage).unwrap();
            let again = load_cover(&track_for(&track_path), &cache_dir, 64).expect("recovered");
            assert_eq!(again.rgba, first.rgba);
            assert_eq!(fs::read(&cache_file).unwrap(), valid_cache);
        }

        // Corrupt cache and no source left: returns None without panicking.
        fs::remove_file(&image_path).unwrap();
        fs::write(&cache_file, b"OMMC\x01\xff\xff\xff\xff\xff\xff\xff\xff").unwrap();
        assert!(load_cover(&track_for(&track_path), &cache_dir, 64).is_none());
    }

    #[test]
    fn missing_cover_returns_none_without_panicking() {
        let dir = TempDir::new("cover-missing");
        let music_dir = dir.path().join("music");
        fs::create_dir_all(&music_dir).unwrap();
        let track_path = music_dir.join("empty.mp3");
        fs::write(&track_path, b"totally broken audio bytes").unwrap();
        let cache_dir = dir.path().join("covers");
        assert!(load_cover(&track_for(&track_path), &cache_dir, 96).is_none());
        assert!(!cache_dir.exists(), "nothing should be cached on failure");

        // Garbage image file in the folder is ignored safely.
        fs::write(music_dir.join("cover.jpg"), b"not an image").unwrap();
        assert!(load_cover(&track_for(&track_path), &cache_dir, 96).is_none());
    }

    #[test]
    fn cover_size_is_clamped_to_supported_bounds() {
        let dir = TempDir::new("cover-clamp");
        let music_dir = dir.path().join("music");
        fs::create_dir_all(&music_dir).unwrap();
        let track_path = music_dir.join("song.mp3");
        fs::write(&track_path, b"not really an mp3").unwrap();
        fs::write(music_dir.join("song.jpg"), sample_png(30, 30)).unwrap();
        let cache_dir = dir.path().join("covers");

        let small = load_cover(&track_for(&track_path), &cache_dir, 1).expect("clamped small");
        assert_eq!(
            (small.width, small.height),
            (MIN_COVER_SIZE, MIN_COVER_SIZE)
        );
        let large = load_cover(&track_for(&track_path), &cache_dir, 10_000).expect("clamped big");
        assert_eq!(
            (large.width, large.height),
            (MAX_COVER_SIZE, MAX_COVER_SIZE)
        );
        let names: Vec<String> = cache_entries(&cache_dir)
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(
            names.iter().any(|name| name.ends_with("-16.rgba")),
            "{names:?}"
        );
        assert!(
            names.iter().any(|name| name.ends_with("-256.rgba")),
            "{names:?}"
        );
    }

    #[test]
    fn non_youtube_urls_return_none() {
        let dir = TempDir::new("cover-bad-url");
        let cache_dir = dir.path().join("covers");
        for url in [
            "https://example.com/watch?v=aaaaaaaaaaa",
            "https://www.youtube.com/playlist?list=PL123",
            "not a url",
            "",
        ] {
            assert!(
                load_cover(&youtube_track(url), &cache_dir, 96).is_none(),
                "{url}"
            );
        }
        assert!(!cache_dir.exists());
    }

    #[test]
    fn cache_keys_are_stable_and_case_insensitive_for_local_paths() {
        let dir = TempDir::new("cover-keys");
        let music_dir = dir.path().join("music");
        fs::create_dir_all(&music_dir).unwrap();
        let track_path = music_dir.join("Song.mp3");
        fs::write(&track_path, b"x").unwrap();
        let track = track_for(&track_path);
        let key = cache::cache_key(&track, 96);
        assert_eq!(key, cache::cache_key(&track, 96));
        assert!(key.ends_with("-96.rgba"));
        assert_eq!(key.len(), 16 + 1 + 2 + 5);
        assert_ne!(key, cache::cache_key(&track, 128));

        #[cfg(windows)]
        {
            let other_case = music_dir.join("song.MP3");
            assert_eq!(key, cache::cache_key(&track_for(&other_case), 96));
        }

        let yt = youtube_track("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        let yt_short = youtube_track("https://youtu.be/dQw4w9WgXcQ");
        assert_eq!(
            cache::cache_key(&yt, 96),
            cache::cache_key(&yt_short, 96),
            "the same video id in different URL forms shares one cache entry"
        );
        assert_eq!(cache_prefix(&yt), cache_prefix(&yt_short));
        assert_eq!(
            cache::cache_key(&yt, 96),
            format!("{}-96.rgba", cache_prefix(&yt)),
            "cache_key is the prefix plus the size"
        );
    }

    #[test]
    fn remove_cached_cover_removes_all_sizes_and_load_regenerates() {
        let dir = TempDir::new("cover-remove");
        let music_dir = dir.path().join("music");
        fs::create_dir_all(&music_dir).unwrap();
        let track_path = music_dir.join("song.mp3");
        fs::write(&track_path, b"not really an mp3").unwrap();
        fs::write(music_dir.join("folder.png"), sample_png(40, 40)).unwrap();
        let other_path = music_dir.join("other.mp3");
        fs::write(&other_path, b"not really an mp3").unwrap();
        fs::write(music_dir.join("other.png"), sample_png(40, 40)).unwrap();
        let cache_dir = dir.path().join("covers");

        let track = track_for(&track_path);
        let other = Track {
            id: 9,
            ..track_for(&other_path)
        };
        assert!(load_cover(&track, &cache_dir, 96).is_some());
        assert!(load_cover(&track, &cache_dir, 128).is_some());
        assert!(load_cover(&other, &cache_dir, 96).is_some());
        assert_eq!(cache_entries(&cache_dir).len(), 3);

        // Both sizes of `track` go; the other source stays.
        assert_eq!(remove_cached_cover(&track, &cache_dir), 2);
        let left = cache_entries(&cache_dir);
        assert_eq!(left.len(), 1);
        assert!(
            left[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&cache_prefix(&other)),
            "{left:?}"
        );

        // Loading again regenerates the removed cache entries.
        assert!(load_cover(&track, &cache_dir, 96).is_some());
        assert_eq!(cache_entries(&cache_dir).len(), 2);
        // Missing cache dir is harmless.
        assert_eq!(
            remove_cached_cover(&track, &dir.path().join("no-such-dir")),
            0
        );
    }
}
