#!/usr/bin/env python3
"""Generate Obs Music Manager's application icon set (PIL / Pillow only).

Outputs (paths relative to the repo root):
  assets/icon.png         512x512 RGBA8 master icon (transparent outside the tile)
  assets/app.ico          multi-resolution Windows icon (16, 24, 32, 48, 64, 128, 256)
  target/icon-preview.png contact sheet (large + real/magnified small sizes, dark/light)

The artwork is drawn at 2048x2048 and downsampled with Lanczos, so every output size
gets clean antialiased edges. Geometry is authored in a 256-unit space and mapped to
the supersampled canvas (`UNIT`); the palette and tile/border proportions match the
SoundDeck / BridgeCore icon family:

  tile fill   #181926  (24, 25, 38)
  accent      #0097FF  (0, 151, 255)   tile border + note beam/stems
  secondary   #CAD3F5  (202, 211, 245) note heads

Usage:  python assets/make_icon.py
"""

from __future__ import annotations

import math
import os
import sys

from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ASSETS = os.path.join(ROOT, "assets")

# Palette (exact colors sampled from the sibling SoundDeck icon).
DARK = (24, 25, 38, 255)  # #181926
BLUE = (0, 151, 255, 255)  # #0097FF
LILAC = (202, 211, 245, 255)  # #CAD3F5
CLEAR = (0, 0, 0, 0)

# Authoring canvas: 256 units, rendered at 8x (2048 px) then downsampled.
UNITS = 256.0
SUPER = 8
MASTER = int(UNITS * SUPER)  # 2048

ICON_PNG_SIZE = 512
ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]

# Tile metrics in 256-units, matching SoundDeck's icon.png (256 px reference):
# outer tile [4, 252] with radius 50, 10-unit border, inner tile radius 40.
TILE_INSET = 4.0
TILE_RADIUS = 50.0
BORDER = 10.0

# Glyph: bold beamed eighth note (two note heads, tilted stems, slanted beam).
HEAD_RX = 27.0
HEAD_RY = 21.0
HEAD_TILT_DEG = 20.0  # right side of each head rises
LEFT_HEAD = (88.0, 187.0)
RIGHT_HEAD = (168.0, 171.0)
STEM_W = 15.0
STEM_ATTACH_DX = 19.0  # stem center is this far right of the head center
STEM_L_TOP = 88.0  # buried inside the beam
STEM_R_TOP = 70.0
STEM_L_BOTTOM = 193.0
STEM_R_BOTTOM = 177.0
BEAM_TOP_L = (100.5, 76.0)  # top-left corner of the beam (outer edge of left stem)
BEAM_TOP_R = (195.5, 58.0)  # top-right corner of the beam (outer edge of right stem)
BEAM_THICKNESS = 24.0
BEAM_RADIUS = 8.0


def u(v: float) -> float:
    """256-unit coordinate -> supersampled canvas pixel."""
    return v * SUPER


def rounded_rect(draw: ImageDraw.ImageDraw, box, radius: float, fill) -> None:
    x0, y0, x1, y1 = box
    draw.rounded_rectangle(
        [u(x0), u(y0), u(x1), u(y1)], radius=u(radius), fill=fill
    )


def rotated_ellipse(canvas: Image.Image, cx: float, cy: float, rx: float, ry: float,
                    tilt_deg: float, fill) -> None:
    """Paste an antialiased ellipse rotated by `tilt_deg` (CCW, right side up) at (cx, cy)."""
    pad = 4
    w = int((rx + pad) * 2 * SUPER)
    h = int((ry + pad) * 2 * SUPER)
    layer = Image.new("RGBA", (w, h), CLEAR)
    d = ImageDraw.Draw(layer)
    m = pad * SUPER
    d.ellipse([m, m, w - m, h - m], fill=fill)
    layer = layer.rotate(tilt_deg, resample=Image.Resampling.BICUBIC, expand=True)
    px = int(round(u(cx) - layer.width / 2))
    py = int(round(u(cy) - layer.height / 2))
    canvas.alpha_composite(layer, (px, py))


def rotated_rounded_rect(canvas: Image.Image, cx: float, cy: float, w_units: float,
                         h_units: float, radius_units: float, tilt_deg: float, fill) -> None:
    """Paste a rounded rectangle rotated by `tilt_deg` (CCW) centered at (cx, cy)."""
    w = int(round(u(w_units)))
    h = int(round(u(h_units)))
    r = int(round(u(radius_units)))
    layer = Image.new("RGBA", (w, h), CLEAR)
    d = ImageDraw.Draw(layer)
    d.rounded_rectangle([0, 0, w - 1, h - 1], radius=r, fill=fill)
    layer = layer.rotate(tilt_deg, resample=Image.Resampling.BICUBIC, expand=True)
    px = int(round(u(cx) - layer.width / 2))
    py = int(round(u(cy) - layer.height / 2))
    canvas.alpha_composite(layer, (px, py))


def render_master() -> Image.Image:
    img = Image.new("RGBA", (MASTER, MASTER), CLEAR)
    draw = ImageDraw.Draw(img)

    # Rounded-square tile: blue outer rounded rect, dark inner rounded rect inset by the
    # border width. The transparent corners stay transparent.
    rounded_rect(draw, (TILE_INSET, TILE_INSET, UNITS - TILE_INSET, UNITS - TILE_INSET),
                 TILE_RADIUS, BLUE)
    inner = TILE_INSET + BORDER
    rounded_rect(draw, (inner, inner, UNITS - inner, UNITS - inner),
                 TILE_RADIUS - BORDER, DARK)

    # Beam: a rounded bar from the outer-left top of the left stem to the outer-right top
    # of the right stem, rotated to follow the slope between the two corners.
    dx = BEAM_TOP_R[0] - BEAM_TOP_L[0]
    dy = BEAM_TOP_R[1] - BEAM_TOP_L[1]
    angle_deg = -math.degrees(math.atan2(dy, dx))  # dy is negative -> CCW (right side up)
    # Rounded-beam extent = distance between the two outer corners so the beam's flat
    # top edge starts flush with the outer edge of each stem.
    length = math.hypot(dx, dy)
    # Center of the beam: midpoint of the top edge shifted half the thickness down (normal).
    nx, ny = -dy / math.hypot(dx, dy), dx / math.hypot(dx, dy)  # downward normal (dy<0)
    if ny < 0:
        nx, ny = -nx, -ny
    mx = (BEAM_TOP_L[0] + BEAM_TOP_R[0]) / 2 + nx * (BEAM_THICKNESS / 2 - 1.0)
    my = (BEAM_TOP_L[1] + BEAM_TOP_R[1]) / 2 + ny * (BEAM_THICKNESS / 2 - 1.0)
    rotated_rounded_rect(img, mx, my, length, BEAM_THICKNESS, BEAM_RADIUS, angle_deg, BLUE)

    # Stems: vertical rounded bars, top hidden inside the beam, blue like the beam.
    for cx, top, bottom in (
        (LEFT_HEAD[0] + STEM_ATTACH_DX, STEM_L_TOP, STEM_L_BOTTOM),
        (RIGHT_HEAD[0] + STEM_ATTACH_DX, STEM_R_TOP, STEM_R_BOTTOM),
    ):
        rounded_rect(
            draw,
            (cx - STEM_W / 2, top, cx + STEM_W / 2, bottom),
            STEM_W / 2,
            BLUE,
        )

    # Note heads on top (pale lilac), tilted so the right side rises.
    rotated_ellipse(img, LEFT_HEAD[0], LEFT_HEAD[1], HEAD_RX, HEAD_RY, HEAD_TILT_DEG, LILAC)
    rotated_ellipse(img, RIGHT_HEAD[0], RIGHT_HEAD[1], HEAD_RX, HEAD_RY, HEAD_TILT_DEG, LILAC)
    return img


def downscale(master: Image.Image, size: int) -> Image.Image:
    return master.resize((size, size), Image.Resampling.LANCZOS)


def save_ico(master: Image.Image, path: str) -> None:
    """Write a multi-resolution .ico with an explicitly Lanczos-resized frame per size."""
    frames = [downscale(master, s) for s in ICO_SIZES]
    # Pillow's ICO writer stores each frame in `append_images` as-is; the 256 px frame
    # is PNG-compressed, the smaller frames are 32-bit BMP (alpha included).
    frames[-1].save(
        path,
        format="ICO",
        sizes=[(s, s) for s in ICO_SIZES],
        append_images=frames[:-1],
    )


def make_preview(master: Image.Image, path: str) -> None:
    """Contact sheet: 512 master on light and dark, real-size 128..16 px on light and
    dark, and magnified (nearest) 16/24/32/48 px so pixels are visible."""
    light = (242, 244, 248, 255)
    dark_bg = (32, 34, 44, 255)
    frame_bg = (58, 60, 72, 255)
    sheet_w, sheet_h = 1364, 672
    sheet = Image.new("RGBA", (sheet_w, sheet_h), frame_bg)
    d = ImageDraw.Draw(sheet)

    def panel(x, y, w, h, bg):
        d.rectangle([x, y, x + w - 1, y + h - 1], fill=bg)

    # Left: 512 master icon on a light and on a dark panel.
    panel(12, 12, 516, 516, light)
    sheet.alpha_composite(downscale(master, 512), (14, 14))
    panel(536, 12, 516, 516, dark_bg)
    sheet.alpha_composite(downscale(master, 512), (538, 14))

    # Right: real-size tiles on a light panel (top) and a dark panel (bottom).
    for row, bg in ((0, light), (1, dark_bg)):
        px, py = 1064, 12 + row * 262
        panel(px, py, 288, 250, bg)
        sheet.alpha_composite(downscale(master, 128), (px + 10, py + 10))
        col = px + 10 + 128 + 14
        yy = py + 10
        for s in (64, 48, 32, 24, 16):
            sheet.alpha_composite(downscale(master, s), (col, yy))
            yy += s + 8

    # Bottom: nearest-neighbour magnified small sizes (dark) plus 32 px on light.
    cell, gap, zoom = 112, 12, {"16": 6, "24": 4, "32": 3, "48": 2}
    x = 12
    panel(12, 540, 5 * (cell + gap) + 4, 120, dark_bg)
    for s in (16, 24, 32, 48):
        im = downscale(master, s)
        z = zoom[str(s)]
        big = im.resize((s * z, s * z), Image.Resampling.NEAREST)
        sheet.alpha_composite(big, (x + 6 + (cell - s * z) // 2, 540 + 6 + (cell - s * z) // 2))
        x += cell + gap
    panel(x, 540, cell + 8, cell + 8, light)
    sheet.alpha_composite(
        downscale(master, 32).resize((96, 96), Image.Resampling.NEAREST), (x + 12, 548)
    )

    os.makedirs(os.path.dirname(path), exist_ok=True)
    sheet.convert("RGB").save(path, format="PNG")


def verify(master: Image.Image) -> None:
    icon_path = os.path.join(ASSETS, "icon.png")
    ico_path = os.path.join(ASSETS, "app.ico")
    with Image.open(icon_path) as im:
        assert im.size == (512, 512), im.size
        assert im.mode == "RGBA", im.mode
        rgba = im.convert("RGBA")
        assert rgba.getpixel((0, 0))[3] == 0, "corner must be transparent"
        assert rgba.getpixel((256, 256))[3] == 255, "center must be opaque"
        pixels = (
            rgba.get_flattened_data()
            if hasattr(rgba, "get_flattened_data")
            else rgba.getdata()
        )
        cols = set(pixels)
        for expected in (DARK, BLUE, LILAC):
            assert expected in cols, f"missing palette color {expected}"
    with Image.open(ico_path) as ico:
        sizes = set(ico.info.get("sizes", []))
        assert sizes == {(s, s) for s in ICO_SIZES}, sizes
        for s in ICO_SIZES:
            ico.size = (s, s)
            ico.load()
            frame = ico.convert("RGBA")
            assert frame.size == (s, s)
            # Every frame must have visible, non-empty pixels and some transparent corner.
            assert frame.getchannel("A").getextrema()[1] > 200, f"{s}px frame is empty"
            assert frame.getpixel((0, 0))[3] < 64, f"{s}px corner should be transparent"
    print(f"icon: wrote assets/icon.png (512x512) and assets/app.ico {ICO_SIZES}")


def main() -> int:
    os.makedirs(ASSETS, exist_ok=True)
    master = render_master()
    icon = downscale(master, ICON_PNG_SIZE)
    icon.save(os.path.join(ASSETS, "icon.png"), format="PNG", optimize=True)
    save_ico(master, os.path.join(ASSETS, "app.ico"))
    make_preview(master, os.path.join(ROOT, "target", "icon-preview.png"))
    verify(master)
    return 0


if __name__ == "__main__":
    sys.exit(main())
