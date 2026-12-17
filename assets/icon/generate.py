"""Render the Neon app icon and website icon assets from assets/icon/master.png.

The master artwork is a full-bleed 1024x1024 square render of the upright
calligraphic three-layer vermilion glass "N" on an obsidian plate. This script
composites it into Apple's continuous-curvature macOS squircle (an 824 px plate
on a 1024 px transparent canvas) with a subtle top rim light and soft drop
shadow, then writes:

  - assets/icon/neon.png
  - assets/icon/Neon.icns (needs macOS iconutil)
  - site/assets/icon-512.png
  - site/assets/icon-512.webp
  - site/assets/apple-touch-icon.png
  - site/assets/favicon-64.png

Usage: python3 assets/icon/generate.py
"""

import math
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
SITE_ASSETS = ROOT / "site" / "assets"
MASTER = HERE / "master.png"

CANVAS = 1024
PLATE = 824
INSET = (CANVAS - PLATE) // 2
SUPERSAMPLE = 2
SQUIRCLE_EXPONENT = 4.7


def superellipse_points(cx, cy, half, n=SQUIRCLE_EXPONENT, steps=480):
    """Continuous-curvature macOS squircle outline."""
    pts = []
    for i in range(steps):
        t = 2.0 * math.pi * i / steps
        ct, st = math.cos(t), math.sin(t)
        x = cx + half * math.copysign(abs(ct) ** (2.0 / n), ct)
        y = cy + half * math.copysign(abs(st) ** (2.0 / n), st)
        pts.append((x, y))
    return pts


def render_master(master_rgb: Image.Image) -> Image.Image:
    """Composite the full-bleed square master into a 1024x1024 macOS app icon."""
    s = CANVAS * SUPERSAMPLE
    half = (PLATE / 2.0) * SUPERSAMPLE
    cx = cy = s / 2.0
    poly = superellipse_points(cx, cy, half)
    poly_inner = superellipse_points(cx, cy, half - 3.0 * SUPERSAMPLE)

    raw = master_rgb.convert("RGBA")
    rw, rh = raw.size
    side = min(rw, rh)
    raw = raw.crop(((rw - side) // 2, (rh - side) // 2, (rw + side) // 2, (rh + side) // 2))
    art = raw.resize((int(PLATE * SUPERSAMPLE), int(PLATE * SUPERSAMPLE)), Image.LANCZOS)

    canvas = Image.new("RGBA", (s, s), (0, 0, 0, 0))

    # Calibrated macOS drop shadow beneath the plate.
    shadow = Image.new("L", (s, s), 0)
    ImageDraw.Draw(shadow).polygon([(x, y + 14 * SUPERSAMPLE) for x, y in poly], fill=112)
    shadow = shadow.filter(ImageFilter.GaussianBlur(18 * SUPERSAMPLE))
    canvas.paste((0, 0, 0, 255), (0, 0), shadow)

    # Squircle mask.
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).polygon(poly, fill=255)

    art_layer = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    off = int(INSET * SUPERSAMPLE)
    art_layer.paste(art, (off, off))

    # Subtle top rim catchlight fading out down the sides.
    rim = Image.new("L", (s, s), 0)
    ImageDraw.Draw(rim).polygon(poly, fill=255)
    inner = Image.new("L", (s, s), 0)
    ImageDraw.Draw(inner).polygon([(x, y + 3.5 * SUPERSAMPLE) for x, y in poly_inner], fill=255)
    rim = ImageChops.subtract(rim, inner).filter(ImageFilter.GaussianBlur(1.2 * SUPERSAMPLE))

    fade = Image.new("L", (1, s), 0)
    y0 = int(INSET * SUPERSAMPLE)
    y1 = int((INSET + PLATE * 0.30) * SUPERSAMPLE)
    for y in range(y0, min(s, y1)):
        t = 1.0 - (y - y0) / max(1, y1 - y0)
        fade.putpixel((0, y), int(105 * (t ** 1.6)))
    fade = fade.resize((s, s))
    rim = ImageChops.multiply(rim, fade)
    rim_rgba = Image.new("RGBA", (s, s), (255, 255, 255, 255))
    rim_rgba.putalpha(rim)

    canvas.paste(art_layer, (0, 0), mask)
    canvas = Image.alpha_composite(canvas, rim_rgba)

    # Fine outer hairline so the dark plate holds its edge on dark backgrounds.
    border = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ImageDraw.Draw(border).line(poly + [poly[0]], fill=(255, 255, 255, 28), width=max(2, SUPERSAMPLE))
    canvas = Image.alpha_composite(canvas, border)

    return canvas.resize((CANVAS, CANVAS), Image.LANCZOS)


def main():
    master = Image.open(MASTER).convert("RGB")
    icon_1024 = render_master(master)
    icon_1024.save(HERE / "neon.png", optimize=True)

    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "Neon.iconset"
        iconset.mkdir()
        for points in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                pixels = points * scale
                name = f"icon_{points}x{points}{'@2x' if scale == 2 else ''}.png"
                icon_1024.resize((pixels, pixels), Image.LANCZOS).save(iconset / name)
        subprocess.run(
            ["iconutil", "-c", "icns", str(iconset), "-o", str(HERE / "Neon.icns")],
            check=True,
        )

    if SITE_ASSETS.is_dir():
        icon_512 = icon_1024.resize((512, 512), Image.LANCZOS)
        icon_512.save(SITE_ASSETS / "icon-512.png", optimize=True)
        icon_512.save(SITE_ASSETS / "icon-512.webp", quality=92, method=6)
        icon_1024.resize((64, 64), Image.LANCZOS).save(SITE_ASSETS / "favicon-64.png", optimize=True)
        # Apple touch icon crops tightly to the squircle plate.
        plate_crop = icon_1024.crop((INSET, INSET, CANVAS - INSET, CANVAS - INSET))
        plate_crop.resize((180, 180), Image.LANCZOS).save(SITE_ASSETS / "apple-touch-icon.png", optimize=True)


if __name__ == "__main__":
    main()
