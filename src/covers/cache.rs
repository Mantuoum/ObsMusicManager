//! On-disk cover cache. One file per (track source, size):
//! `{hash16}-{size}.rgba` where the file is `OMMC` + version byte +
//! width u32 LE + height u32 LE + raw RGBA bytes.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::api::{CoverImage, Track, TrackSource};

const MAGIC: &[u8; 4] = b"OMMC";
const CACHE_VERSION: u8 = 1;
/// `OMMC` + version byte + width u32 LE + height u32 LE.
const HEADER_BYTES: usize = 4 + 1 + 4 + 4;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Stable hash prefix shared by every cached cover of `track` (16 lowercase hex).
/// Files are named `{cache_prefix}-{size}.rgba`.
pub fn cache_prefix(track: &Track) -> String {
    let source = match &track.source {
        TrackSource::Local { path } => format!("local:{}", normalized_local_path(path)),
        TrackSource::Youtube { url } => match super::youtube::parse_video_id(url) {
            Some(id) => format!("youtube:{id}"),
            None => format!("youtube-url:{}", url.trim()),
        },
    };
    let mut hasher = Sha256::new();
    hasher.update(source.as_bytes());
    let digest = hasher.finalize();
    let mut hash = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        hash.push_str(&format!("{byte:02x}"));
    }
    hash
}

/// Cache file name for `track` at `size`.
pub fn cache_key(track: &Track, size: u32) -> String {
    format!("{}-{size}.rgba", cache_prefix(track))
}

/// Remove every cached cover file of `track` (all sizes) from `cache_dir`.
/// Missing directories are ignored; other sources' files and non-cache files are
/// left untouched. Returns how many files were removed.
pub fn remove_cached(cache_dir: &Path, track: &Track) -> usize {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return 0;
    };
    let prefix = format!("{}-", cache_prefix(track));
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&prefix) || !name.ends_with(".rgba") {
            continue;
        }
        if fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Stable text form of a local path for hashing: resolved when possible,
/// lower-cased and with `/` normalised to `\` on Windows (paths are case-insensitive).
fn normalized_local_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy();
    #[cfg(windows)]
    {
        text.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        text.into_owned()
    }
}

/// Reads a cached cover for `size`, verifying magic, version, dimensions and length.
pub fn read(cache_dir: &Path, key: &str, size: u32) -> Option<CoverImage> {
    let bytes = fs::read(cache_dir.join(key)).ok()?;
    parse(&bytes, size)
}

fn parse(bytes: &[u8], size: u32) -> Option<CoverImage> {
    if bytes.len() < HEADER_BYTES || &bytes[..4] != MAGIC || bytes[4] != CACHE_VERSION {
        return None;
    }
    let width = u32::from_le_bytes(bytes[5..9].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[9..13].try_into().ok()?);
    if width != size || height != size {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let rgba = &bytes[HEADER_BYTES..];
    if rgba.len() != expected {
        return None;
    }
    Some(CoverImage {
        width,
        height,
        rgba: Arc::from(rgba),
    })
}

/// Encodes `cover` in the cache format.
fn encode(cover: &CoverImage) -> Option<Vec<u8>> {
    let expected = (cover.width as usize)
        .checked_mul(cover.height as usize)?
        .checked_mul(4)?;
    if expected == 0 || cover.rgba.len() != expected {
        return None;
    }
    let mut bytes = Vec::with_capacity(HEADER_BYTES + cover.rgba.len());
    bytes.extend_from_slice(MAGIC);
    bytes.push(CACHE_VERSION);
    bytes.extend_from_slice(&cover.width.to_le_bytes());
    bytes.extend_from_slice(&cover.height.to_le_bytes());
    bytes.extend_from_slice(&cover.rgba);
    Some(bytes)
}

/// Writes `cover` atomically (temp file + rename). Best effort: failures are ignored.
pub fn write(cache_dir: &Path, key: &str, cover: &CoverImage) {
    let Some(bytes) = encode(cover) else {
        return;
    };
    if fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let dest = cache_dir.join(key);
    let unique = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = cache_dir.join(format!("{key}.{}.{unique}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&bytes)?;
        let _ = file.sync_all();
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if fs::rename(&tmp, &dest).is_err() {
        // Windows can refuse to rename over a file another worker has open; retry once
        // after removing the destination, then give up and drop the temp file.
        let _ = fs::remove_file(&dest);
        if fs::rename(&tmp, &dest).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(width: u32, height: u32, fill: u8) -> CoverImage {
        CoverImage {
            width,
            height,
            rgba: Arc::from(vec![fill; (width * height * 4) as usize]),
        }
    }

    #[test]
    fn encodes_and_parses_a_cover_round_trip() {
        let original = cover(4, 4, 0xab);
        let bytes = encode(&original).expect("encode");
        assert_eq!(&bytes[..4], b"OMMC");
        assert_eq!(bytes[4], 1);
        assert_eq!(&bytes[5..9], &4u32.to_le_bytes());
        assert_eq!(&bytes[9..13], &4u32.to_le_bytes());
        assert_eq!(bytes.len(), 13 + 4 * 4 * 4);
        let parsed = parse(&bytes, 4).expect("parse");
        assert_eq!(parsed.width, 4);
        assert_eq!(parsed.height, 4);
        assert_eq!(parsed.rgba, original.rgba);
    }

    #[test]
    fn rejects_bad_magic_version_dimensions_and_lengths() {
        let good = encode(&cover(4, 4, 1)).unwrap();

        assert!(parse(&good, 8).is_none(), "size mismatch must be rejected");

        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        assert!(parse(&bad_magic, 4).is_none());

        let mut bad_version = good.clone();
        bad_version[4] = 2;
        assert!(parse(&bad_version, 4).is_none());

        let mut wrong_dims = good.clone();
        wrong_dims[5..9].copy_from_slice(&8u32.to_le_bytes());
        assert!(parse(&wrong_dims, 4).is_none());

        assert!(parse(&good[..good.len() - 1], 4).is_none(), "truncated");
        let mut too_long = good.clone();
        too_long.push(0);
        assert!(parse(&too_long, 4).is_none());
        assert!(parse(&good[..12], 4).is_none());
        assert!(parse(&[], 4).is_none());
    }

    #[test]
    fn encode_rejects_inconsistent_covers() {
        let bad = CoverImage {
            width: 4,
            height: 4,
            rgba: Arc::from(vec![0u8; 10]),
        };
        assert!(encode(&bad).is_none());
        assert!(encode(&cover(0, 0, 0)).is_none());
    }

    #[test]
    fn cache_key_is_deterministic_and_has_the_documented_shape() {
        let track = Track {
            id: 1,
            source: TrackSource::Local {
                path: Path::new(r"C:\does\not\exist\Song.mp3").to_path_buf(),
            },
            title: "t".into(),
            channel: None,
            duration_ms: None,
            group_id: None,
        };
        let key = cache_key(&track, 96);
        assert_eq!(key, cache_key(&track, 96));
        let (hash, rest) = key.split_once('-').expect("hash-size");
        assert_eq!(hash.len(), 16);
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(rest, "96.rgba");
        assert_ne!(key, cache_key(&track, 128));

        let yt = Track {
            id: 2,
            source: TrackSource::Youtube {
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            },
            title: "t".into(),
            channel: None,
            duration_ms: None,
            group_id: None,
        };
        let yt_key = cache_key(&yt, 64);
        assert!(yt_key.ends_with("-64.rgba"));
        assert_ne!(yt_key, cache_key(&track, 64));

        // cache_prefix is the size-independent first half of every cache_key.
        let prefix = cache_prefix(&track);
        assert_eq!(prefix.len(), 16);
        assert_eq!(cache_key(&track, 96), format!("{prefix}-96.rgba"));
        assert_eq!(cache_key(&track, 128), format!("{prefix}-128.rgba"));
        assert_ne!(prefix, cache_prefix(&yt));
    }

    fn test_track(id: u64, dir: &Path, name: &str) -> Track {
        let path = dir.join(name);
        let _ = fs::write(&path, b"x");
        Track {
            id,
            source: TrackSource::Local { path },
            title: name.into(),
            channel: None,
            duration_ms: None,
            group_id: None,
        }
    }

    fn temp_cache_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omm-cache-tests-{}-{tag}-{}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remove_cached_removes_all_sizes_of_one_source_only() {
        let root = temp_cache_dir("remove");
        let cache_dir = root.join("covers");
        fs::create_dir_all(&cache_dir).unwrap();
        let track = test_track(1, &root, "song.mp3");
        let other = test_track(2, &root, "other.mp3");
        let cover96 = cover(16, 16, 1);
        let cover128 = cover(32, 32, 2);

        // Two sizes for `track`, one size for `other`, plus a stray non-cache file.
        write(&cache_dir, &cache_key(&track, 96), &cover96);
        write(&cache_dir, &cache_key(&track, 128), &cover128);
        write(&cache_dir, &cache_key(&other, 96), &cover96);
        fs::write(cache_dir.join("notes.txt"), b"keep me").unwrap();
        let prefix = cache_prefix(&track);
        // A file sharing the prefix but not the .rgba suffix is left alone.
        fs::write(cache_dir.join(format!("{prefix}-keep.txt")), b"x").unwrap();

        assert_eq!(remove_cached(&cache_dir, &track), 2);
        assert!(!cache_dir.join(cache_key(&track, 96)).exists());
        assert!(!cache_dir.join(cache_key(&track, 128)).exists());
        assert!(
            cache_dir.join(cache_key(&other, 96)).exists(),
            "other source untouched"
        );
        assert!(cache_dir.join("notes.txt").exists());
        assert!(cache_dir.join(format!("{prefix}-keep.txt")).exists());

        // Removing again is a harmless zero.
        assert_eq!(remove_cached(&cache_dir, &track), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_cached_is_safe_for_missing_dir_and_empty_cache() {
        let root = temp_cache_dir("remove-missing");
        let track = test_track(1, &root, "song.mp3");
        assert_eq!(remove_cached(&root.join("does-not-exist"), &track), 0);

        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert_eq!(remove_cached(&empty, &track), 0);
        let _ = fs::remove_dir_all(&root);
    }
}
