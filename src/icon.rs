//! Bundled application icon: PNG decoding, downscaling and Rune wiring helpers.
//!
//! `assets/icon.png` is the 512×512 RGBA8 master (transparent outside the tile),
//! generated together with the Windows `assets/app.ico` by `assets/make_icon.py`.
//! `build.rs` embeds the `.ico` in the executable as a resource; this module feeds
//! the colored artwork to Rune for the window/taskbar icon (`rune::set_app_icon`)
//! and to the tray (`TrayIcon::rgba` at 32×32).

use std::sync::OnceLock;

/// Embedded 512×512 RGBA8 PNG: dark rounded tile, bright blue border, beamed eighth
/// note (blue beam/stems, pale lilac heads). Transparent outside the rounded tile.
pub const PNG: &[u8] = include_bytes!("../assets/icon.png");

/// Side length in pixels of the tray icon.
pub const TRAY_SIZE: u32 = 32;

/// Decodes PNG bytes into straight-alpha RGBA8 pixels: `(rgba, width, height)`.
pub fn decode_png(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|e| format!("icon: could not decode PNG: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    Ok((img.into_raw(), w, h))
}

/// Box-filter downscale of straight-alpha RGBA8 pixels to `dst`×`dst` (square icons).
///
/// Averaging happens in premultiplied space so the transparent corners do not bleed
/// dark fringes into the blue tile border at small sizes. Returns zeros for empty or
/// too-short input instead of panicking.
pub fn resize_rgba(src: &[u8], sw: u32, sh: u32, dst: u32) -> Vec<u8> {
    let out_len = (dst as usize) * (dst as usize) * 4;
    if dst == 0 || sw == 0 || sh == 0 || src.len() < (sw as usize) * (sh as usize) * 4 {
        return vec![0u8; out_len];
    }
    if sw == dst && sh == dst {
        return src[..out_len].to_vec();
    }
    let mut out = vec![0u8; out_len];
    for y in 0..dst {
        for x in 0..dst {
            let x0 = x * sw / dst;
            let x1 = (((x + 1) * sw / dst).max(x0 + 1)).min(sw);
            let y0 = y * sh / dst;
            let y1 = (((y + 1) * sh / dst).max(y0 + 1)).min(sh);
            let mut sum = [0u64; 4]; // premultiplied r, g, b + alpha
            let mut count = 0u64;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = ((sy * sw + sx) * 4) as usize;
                    let a = src[i + 3] as u64;
                    sum[0] += src[i] as u64 * a;
                    sum[1] += src[i + 1] as u64 * a;
                    sum[2] += src[i + 2] as u64 * a;
                    sum[3] += a;
                    count += 1;
                }
            }
            let o = ((y * dst + x) * 4) as usize;
            if sum[3] > 0 {
                let a = sum[3];
                out[o] = ((sum[0] + a / 2) / a) as u8;
                out[o + 1] = ((sum[1] + a / 2) / a) as u8;
                out[o + 2] = ((sum[2] + a / 2) / a) as u8;
                out[o + 3] = ((a + count / 2) / count) as u8;
            }
        }
    }
    out
}

/// 32×32 RGBA pixels of the bundled colored app icon for the tray (computed once).
pub fn tray_pixels() -> Vec<u8> {
    static TRAY: OnceLock<Vec<u8>> = OnceLock::new();
    TRAY.get_or_init(|| match decode_png(PNG) {
        Ok((rgba, w, h)) => resize_rgba(&rgba, w, h, TRAY_SIZE),
        Err(err) => {
            eprintln!("[omm] tray icon unavailable: {err}");
            vec![0u8; (TRAY_SIZE * TRAY_SIZE * 4) as usize]
        }
    })
    .clone()
}

/// Registers the bundled colored PNG as the app's window + taskbar icon (Rune decodes
/// it once and keeps only the small 32 px and big 256 px versions). Call before the
/// window is created; failures are logged and never stop the app from running.
pub fn apply_window_icon() {
    if let Err(err) = rune::set_app_icon(PNG.to_vec()) {
        eprintln!("[omm] window icon unavailable: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: [u8; 4] = [24, 25, 38, 255];
    const BLUE: [u8; 4] = [0, 151, 255, 255];
    const LILAC: [u8; 4] = [202, 211, 245, 255];

    #[test]
    fn bundled_png_decodes_to_512_rgba8_with_family_palette() {
        let (rgba, w, h) = decode_png(PNG).expect("bundled icon.png must decode");
        assert_eq!((w, h), (512, 512));
        assert_eq!(rgba.len(), 512 * 512 * 4);
        let px = |x: usize, y: usize| {
            let i = (y * 512 + x) * 4;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        assert_eq!(px(0, 0)[3], 0, "tile corners must be transparent");
        for color in [DARK, BLUE, LILAC] {
            assert!(
                rgba.as_chunks::<4>().0.iter().any(|p| p == &color),
                "missing palette color {color:?}"
            );
        }
        assert_eq!(px(256, 20), BLUE, "top border is the bright blue accent");
        assert_eq!(px(256, 256), DARK, "tile interior is the dark fill");
    }

    #[test]
    fn tray_pixels_are_32_square_and_colored() {
        let pixels = tray_pixels();
        let n = (TRAY_SIZE * TRAY_SIZE * 4) as usize;
        assert_eq!(pixels.len(), n);
        let mut opaque = 0usize;
        let mut blue = 0usize;
        let mut transparent = 0usize;
        for px in pixels.as_chunks::<4>().0 {
            if px[3] > 200 {
                opaque += 1;
            } else if px[3] < 32 {
                transparent += 1;
            }
            if px[3] > 128 && px[2] > 180 && px[0] < 80 {
                blue += 1;
            }
        }
        assert!(
            opaque > (TRAY_SIZE * TRAY_SIZE) as usize * 3 / 4,
            "tray icon should be mostly opaque"
        );
        assert!(transparent > 0, "rounded corners stay transparent");
        assert!(blue > 0, "blue border/note must survive downscaling");
        // Cached across calls (same pixels).
        assert_eq!(tray_pixels(), pixels);
    }

    #[test]
    fn resize_handles_empty_and_identity() {
        assert_eq!(resize_rgba(&[], 0, 0, 4), vec![0u8; 4 * 4 * 4]);
        // A buffer too short for the declared size is rejected with zeros, not a panic.
        assert!(resize_rgba(&[255u8; 4], 2, 2, 4).iter().all(|v| *v == 0));
        let same = resize_rgba(&[1u8; 16], 2, 2, 2);
        assert_eq!(same, vec![1u8; 16]);
    }

    #[test]
    fn bundled_ico_has_expected_multires_frames() {
        let ico = include_bytes!("../assets/app.ico");
        assert_eq!(&ico[..4], &[0, 0, 1, 0], "ICONDIR: reserved=0, type=1");
        let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        let mut widths: Vec<usize> = (0..count)
            .map(|i| ico[6 + i * 16] as usize)
            .map(|w| if w == 0 { 256 } else { w })
            .collect();
        widths.sort_unstable();
        assert_eq!(
            widths,
            vec![16, 24, 32, 48, 64, 128, 256],
            "256 is stored as 0"
        );
        // Every directory entry points inside the file.
        for i in 0..count {
            let e = &ico[6 + i * 16..6 + (i + 1) * 16];
            let size = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
            let offset = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
            assert!(size > 0 && offset + size <= ico.len());
        }
    }
}
