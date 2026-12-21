//! Cover art for local files: embedded tags first, then a folder image.

use std::fs;
use std::path::{Path, PathBuf};

use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;
use lofty::probe::Probe;

/// Cover image extensions, in preference order.
const IMAGE_EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];
/// Folder cover basenames, in preference order (`<track stem>` is tried last).
const COVER_NAMES: [&str; 3] = ["cover", "folder", "front"];
/// Do not read absurdly large image files into memory.
const MAX_IMAGE_FILE_BYTES: u64 = 24 * 1024 * 1024;

/// Returns raw cover image bytes for a local track (embedded art, else a folder image).
pub fn cover_bytes(track_path: &Path) -> Option<Vec<u8>> {
    if let Some(bytes) = embedded_cover(track_path) {
        return Some(bytes);
    }
    let path = folder_cover_path(track_path)?;
    read_limited(&path)
}

/// Reads the first embedded picture from `track_path`
/// (MP3 APIC, FLAC PICTURE, MP4 covr, Vorbis picture, ...).
fn embedded_cover(track_path: &Path) -> Option<Vec<u8>> {
    if !track_path.is_file() {
        return None;
    }
    let probe = Probe::open(track_path).ok()?;
    // Cover extraction does not need audio properties, and skipping them avoids
    // decoding the audio stream for long files.
    let options = ParseOptions::new().read_properties(false);
    let tagged = probe.options(options).read().ok()?;
    for tag in tagged.tags() {
        let pictures = tag.pictures();
        let Some(picture) = pictures
            .iter()
            .find(|picture| picture.pic_type() == PictureType::CoverFront)
            .or_else(|| pictures.first())
        else {
            continue;
        };
        let data = picture.data();
        if !data.is_empty() && data.len() as u64 <= MAX_IMAGE_FILE_BYTES {
            return Some(data.to_vec());
        }
    }
    None
}

/// Finds a cover image in the track's own directory.
fn folder_cover_path(track_path: &Path) -> Option<PathBuf> {
    let dir = match track_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let stem = track_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string());
    find_folder_cover(dir, stem.as_deref())
}

/// Picks the first image in `dir` named `cover`/`folder`/`front`/`<track_stem>`
/// with extension jpg/jpeg/png/webp (case-insensitive).
fn find_folder_cover(dir: &Path, track_stem: Option<&str>) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    // (lower-case stem, lower-case extension, path)
    let mut images: Vec<(String, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
            continue;
        };
        let ext = ext.to_ascii_lowercase();
        if !IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        images.push((stem.to_lowercase(), ext, path));
    }
    if images.is_empty() {
        return None;
    }

    let mut wanted: Vec<String> = COVER_NAMES.iter().map(|name| name.to_string()).collect();
    if let Some(stem) = track_stem {
        let stem = stem.to_lowercase();
        if !stem.is_empty() && !wanted.contains(&stem) {
            wanted.push(stem);
        }
    }

    for name in &wanted {
        for ext in IMAGE_EXTENSIONS {
            if let Some((_, _, path)) = images
                .iter()
                .find(|(stem, file_ext, _)| stem == name && file_ext == ext)
            {
                return Some(path.clone());
            }
        }
    }
    None
}

/// Reads an image file up to [`MAX_IMAGE_FILE_BYTES`].
fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_IMAGE_FILE_BYTES {
        return None;
    }
    fs::read(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::covers::testutil::TempDir;

    fn png_bytes() -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb([10, 20, 30])))
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    #[test]
    fn folder_cover_prefers_cover_then_folder_then_front_then_stem() {
        let dir = TempDir::new("cover-find-order");
        fs::write(dir.path().join("folder.png"), b"folder").unwrap();
        fs::write(dir.path().join("cover.png"), b"cover").unwrap();
        fs::write(dir.path().join("song.jpg"), b"stem").unwrap();
        assert_eq!(
            find_folder_cover(dir.path(), Some("song")),
            Some(dir.path().join("cover.png"))
        );

        fs::remove_file(dir.path().join("cover.png")).unwrap();
        assert_eq!(
            find_folder_cover(dir.path(), Some("song")),
            Some(dir.path().join("folder.png"))
        );

        fs::remove_file(dir.path().join("folder.png")).unwrap();
        fs::write(dir.path().join("front.jpg"), b"front").unwrap();
        assert_eq!(
            find_folder_cover(dir.path(), Some("song")),
            Some(dir.path().join("front.jpg"))
        );

        fs::remove_file(dir.path().join("front.jpg")).unwrap();
        assert_eq!(
            find_folder_cover(dir.path(), Some("song")),
            Some(dir.path().join("song.jpg"))
        );

        fs::remove_file(dir.path().join("song.jpg")).unwrap();
        assert_eq!(find_folder_cover(dir.path(), Some("song")), None);
    }

    #[test]
    fn folder_cover_extension_matching_is_case_insensitive() {
        let dir = TempDir::new("cover-find-case");
        fs::write(dir.path().join("FOLDER.PNG"), b"upper").unwrap();
        assert_eq!(
            find_folder_cover(dir.path(), None),
            Some(dir.path().join("FOLDER.PNG"))
        );

        let dir2 = TempDir::new("cover-find-case-stem");
        fs::write(dir2.path().join("My Song.JpEg"), b"mixed").unwrap();
        assert_eq!(
            find_folder_cover(dir2.path(), Some("My Song")),
            Some(dir2.path().join("My Song.JpEg"))
        );
    }

    #[test]
    fn non_image_files_and_directories_are_ignored() {
        let dir = TempDir::new("cover-find-ignore");
        fs::write(dir.path().join("cover.txt"), b"text").unwrap();
        fs::write(dir.path().join("cover.gif"), b"gif not accepted").unwrap();
        fs::create_dir_all(dir.path().join("folder.jpg")).unwrap();
        assert_eq!(find_folder_cover(dir.path(), Some("cover")), None);
    }

    #[test]
    fn folder_cover_path_uses_track_directory_and_stem() {
        let dir = TempDir::new("cover-find-track");
        let track = dir.path().join("music").join("track 1.mp3");
        fs::create_dir_all(track.parent().unwrap()).unwrap();
        fs::write(dir.path().join("music").join("track 1.jpg"), b"jpg").unwrap();
        assert_eq!(
            folder_cover_path(&track),
            Some(dir.path().join("music").join("track 1.jpg"))
        );
        assert_eq!(cover_bytes(&track), Some(b"jpg".to_vec()));
    }

    #[test]
    fn missing_or_garbage_sources_return_none() {
        let dir = TempDir::new("cover-local-missing");
        let missing = dir.path().join("nope.mp3");
        assert_eq!(cover_bytes(&missing), None);

        let garbage = dir.path().join("garbage.mp3");
        fs::write(&garbage, b"this is not audio metadata at all").unwrap();
        assert_eq!(embedded_cover(&garbage), None);
        assert_eq!(cover_bytes(&garbage), None);

        let garbage_cover = dir.path().join("folder.jpg");
        fs::write(&garbage_cover, b"not an image").unwrap();
        // cover_bytes only returns raw bytes; decoding rejects it later.
        assert_eq!(cover_bytes(&garbage), Some(b"not an image".to_vec()));
        assert!(
            crate::covers::image_ops::decode_square(&cover_bytes(&garbage).unwrap(), 32).is_none()
        );
    }

    #[test]
    fn empty_and_oversized_image_files_are_skipped() {
        let dir = TempDir::new("cover-local-limits");
        let track = dir.path().join("song.mp3");
        let empty = dir.path().join("cover.png");
        fs::write(&empty, b"").unwrap();
        assert_eq!(read_limited(&empty), None);
        assert_eq!(folder_cover_path(&track), Some(empty.clone()));
        assert_eq!(cover_bytes(&track), None, "an empty file yields no bytes");

        // Sparse file larger than the size cap.
        fs::remove_file(&empty).unwrap();
        let big = dir.path().join("folder.png");
        let file = fs::File::create(&big).unwrap();
        file.set_len(MAX_IMAGE_FILE_BYTES + 1).unwrap();
        drop(file);
        assert_eq!(folder_cover_path(&track), Some(big));
        assert_eq!(read_limited(&dir.path().join("folder.png")), None);
        assert_eq!(cover_bytes(&track), None, "an oversized file is skipped");
    }

    #[test]
    fn reads_embedded_cover_art_from_an_id3v2_tag() {
        let dir = TempDir::new("cover-id3");
        let track = dir.path().join("tagged.mp3");
        let png = png_bytes();

        // Minimal ID3v2.3 tag with one APIC (front cover) frame.
        let mut frame_body = Vec::new();
        frame_body.push(0); // ISO-8859-1 text encoding
        frame_body.extend_from_slice(b"image/png\0");
        frame_body.push(3); // picture type: Cover (front)
        frame_body.push(0); // empty description
        frame_body.extend_from_slice(&png);
        let mut tag = Vec::new();
        tag.extend_from_slice(b"ID3");
        tag.extend_from_slice(&[3, 0, 0]); // version 2.3.0, flags 0
        let tag_size = 10 + frame_body.len();
        tag.extend_from_slice(&[
            ((tag_size >> 21) & 0x7f) as u8,
            ((tag_size >> 14) & 0x7f) as u8,
            ((tag_size >> 7) & 0x7f) as u8,
            (tag_size & 0x7f) as u8,
        ]);
        tag.extend_from_slice(b"APIC");
        tag.extend_from_slice(&(frame_body.len() as u32).to_be_bytes());
        tag.extend_from_slice(&[0, 0]); // frame flags
        tag.extend_from_slice(&frame_body);
        fs::write(&track, &tag).unwrap();

        assert_eq!(embedded_cover(&track), Some(png));
        // The embedded picture wins over a folder image.
        fs::write(dir.path().join("cover.png"), b"folder image").unwrap();
        assert_eq!(cover_bytes(&track), embedded_cover(&track));
    }
}
