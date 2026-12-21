//! Decoding and normalising cover bytes into a square RGBA [`CoverImage`].

use std::io::Cursor;
use std::sync::Arc;

use image::imageops::FilterType;
use image::{DynamicImage, ImageReader};

use crate::api::CoverImage;

/// Smallest and largest accepted cover edge length, in pixels.
pub const MIN_COVER_SIZE: u32 = 16;
pub const MAX_COVER_SIZE: u32 = 256;

/// Refuse absurd dimensions before allocating pixel buffers.
const MAX_EDGE_PIXELS: u32 = 8_192;
const MAX_TOTAL_PIXELS: u64 = 40_000_000;

/// Clamps a requested cover edge length into the supported range.
pub fn clamp_size(size: u32) -> u32 {
    size.clamp(MIN_COVER_SIZE, MAX_COVER_SIZE)
}

/// Decodes `bytes` and returns a centre-cropped, `size`x`size` RGBA cover.
/// Returns `None` for empty, corrupt, oversized or unsupported images.
pub fn decode_square(bytes: &[u8], size: u32) -> Option<CoverImage> {
    let size = clamp_size(size);
    if bytes.is_empty() {
        return None;
    }
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (width, height) = reader.into_dimensions().ok()?;
    if width == 0 || height == 0 || width > MAX_EDGE_PIXELS || height > MAX_EDGE_PIXELS {
        return None;
    }
    if u64::from(width) * u64::from(height) > MAX_TOTAL_PIXELS {
        return None;
    }
    let decoded = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    Some(square_from_image(decoded, size))
}

/// Centre-crops `image` to its shorter side and resizes it to `size`x`size` RGBA.
fn square_from_image(image: DynamicImage, size: u32) -> CoverImage {
    let size = clamp_size(size);
    let (width, height) = (image.width(), image.height());
    let side = width.min(height).max(1);
    let x = (width - side) / 2;
    let y = (height - side) / 2;
    let cropped = image::imageops::crop_imm(&image, x, y, side, side).to_image();
    let resized = if side == size {
        cropped
    } else {
        image::imageops::resize(&cropped, size, size, FilterType::Lanczos3)
    };
    let rgba: Arc<[u8]> = Arc::from(resized.into_raw());
    debug_assert_eq!(rgba.len(), size as usize * size as usize * 4);
    CoverImage {
        width: size,
        height: size,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_rgb_png(width: u32, height: u32, color_at: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut img = image::RgbImage::new(width, height);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgb(color_at(x, y));
        }
        let mut cursor = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    fn encode_rgba_png(width: u32, height: u32, color_at: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut img = image::RgbaImage::new(width, height);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgba(color_at(x, y));
        }
        let mut cursor = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    fn pixel(cover: &CoverImage, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * cover.width + x) * 4) as usize;
        let slice = &cover.rgba[offset..offset + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    }

    #[test]
    fn centre_crops_and_resizes_to_square_rgba() {
        // 40x20: red columns at x<10 and x>=30, blue in the middle.
        let png = encode_rgb_png(40, 20, |x, _y| {
            if (10..30).contains(&x) {
                [0, 0, 255]
            } else {
                [255, 0, 0]
            }
        });
        let cover = decode_square(&png, 96).expect("decode");
        assert_eq!((cover.width, cover.height), (96, 96));
        assert_eq!(cover.rgba.len(), 96 * 96 * 4);
        for (index, chunk) in cover.rgba.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(&chunk[..3], &[0, 0, 255], "pixel {index}");
            assert_eq!(chunk[3], 255, "alpha must be opaque, pixel {index}");
        }
    }

    #[test]
    fn tall_images_crop_vertically_too() {
        // 20x40: green rows 10..30, red rows outside; the square output is all green.
        let png = encode_rgb_png(20, 40, |_x, y| {
            if (10..30).contains(&y) {
                [0, 200, 0]
            } else {
                [255, 0, 0]
            }
        });
        let cover = decode_square(&png, 32).expect("decode");
        assert_eq!((cover.width, cover.height), (32, 32));
        assert_eq!(pixel(&cover, 0, 0), [0, 200, 0, 255]);
        assert_eq!(pixel(&cover, 31, 31), [0, 200, 0, 255]);
        assert_eq!(pixel(&cover, 16, 16), [0, 200, 0, 255]);
    }

    #[test]
    fn decodes_jpeg_and_gif_inputs() {
        let mut jpeg = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            48,
            24,
            image::Rgb([40, 80, 200]),
        ))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .expect("encode jpeg");
        let cover = decode_square(jpeg.get_ref(), 48).expect("decode jpeg");
        assert_eq!((cover.width, cover.height), (48, 48));
        let center = pixel(&cover, 24, 24);
        assert!(
            center[2] > 170 && center[0] < 90,
            "unexpected centre {center:?}"
        );
        assert_eq!(center[3], 255);

        let mut gif = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(24, 24, image::Rgb([0, 255, 0])))
            .write_to(&mut gif, image::ImageFormat::Gif)
            .expect("encode gif");
        let cover = decode_square(gif.get_ref(), 24).expect("decode gif");
        assert_eq!(pixel(&cover, 12, 12), [0, 255, 0, 255]);
    }

    #[test]
    fn keeps_alpha_channel_from_rgba_sources() {
        let png = encode_rgba_png(16, 16, |_x, _y| [10, 20, 30, 128]);
        let cover = decode_square(&png, 16).expect("decode rgba");
        assert_eq!(pixel(&cover, 8, 8), [10, 20, 30, 128]);
    }

    #[test]
    fn clamps_size_to_supported_bounds() {
        assert_eq!(clamp_size(0), MIN_COVER_SIZE);
        assert_eq!(clamp_size(8), MIN_COVER_SIZE);
        assert_eq!(clamp_size(96), 96);
        assert_eq!(clamp_size(1_000), MAX_COVER_SIZE);

        let png = encode_rgb_png(20, 20, |_x, _y| [1, 2, 3]);
        let small = decode_square(&png, 1).expect("small");
        assert_eq!((small.width, small.height), (16, 16));
        let large = decode_square(&png, 999).expect("large");
        assert_eq!((large.width, large.height), (256, 256));
        assert_eq!(large.rgba.len(), 256 * 256 * 4);
    }

    #[test]
    fn garbage_and_truncated_inputs_return_none() {
        assert!(decode_square(&[], 96).is_none());
        assert!(decode_square(b"definitely not an image", 96).is_none());
        let png = encode_rgb_png(32, 32, |_x, _y| [9, 9, 9]);
        assert!(decode_square(&png[..png.len() / 2], 96).is_none());
        assert!(decode_square(&png[..8], 96).is_none());
    }

    #[test]
    fn rejects_oversized_dimensions_from_the_header() {
        // Hand-built PNG IHDR claiming 20000x20000: rejected before decoding pixels.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&20_000u32.to_be_bytes());
        ihdr.extend_from_slice(&20_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        bytes.extend_from_slice(&(ihdr.len() as u32 - 4).to_be_bytes());
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        assert!(decode_square(&bytes, 96).is_none());
    }

    /// Minimal CRC-32 used only to build a structurally valid PNG header.
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
}
