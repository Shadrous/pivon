#!/usr/bin/env python3
"""Generate Pivon's brand app icons (PNG, multi-size ICO).

Brand mark ("V shadow"): a small silver-white pawn on the shadrous.com blue
whose shadow opens into a V and ends as a queen's crown.

Geometry is on a 1024 grid. Sizes of 48 px and below use a simpler drawing with
a larger pawn, larger crown balls, and no pawn shading or faint centre point.
"""

import os

from PIL import Image, ImageChops, ImageDraw

GRID = 1024
SUPERSAMPLE = 4
SMALL_MAX = 48
MARGIN = 0.095  # transparent margin around the PNG icon (Apple HIG squircle inset)

BLUE = "#2b55e6"  # --blue-3 on shadrous.com
FAINT = "#2145c4"
SHADOW = "#0b1a52"
SILVER = "#f3f4f6"
SHADE = "#b8c6ee"

Point = tuple[float, float]


def cubic(p0: Point, p1: Point, p2: Point, p3: Point, steps: int = 48) -> list[Point]:
    """Points along a cubic Bezier, both ends included."""
    out = []
    for i in range(steps + 1):
        t = i / steps
        k = ((1 - t) ** 3, 3 * t * (1 - t) ** 2, 3 * t * t * (1 - t), t**3)
        ends = (p0, p1, p2, p3)
        out.append(
            (sum(w * p[0] for w, p in zip(k, ends)), sum(w * p[1] for w, p in zip(k, ends)))
        )
    return out


def mirrored(points: list[Point], axis: float = 0.0) -> list[Point]:
    """Close a left half (top to bottom) with its mirror image."""
    return points + [(2 * axis - x, y) for x, y in reversed(points)]


class Mask:
    """Antialiased shape mask that takes 1024-grid coordinates."""

    def __init__(self, px: int) -> None:
        self.k = px / GRID
        self.image = Image.new("L", (px, px), 0)
        self.draw = ImageDraw.Draw(self.image)

    def polygon(self, points: list[Point], grow: float = 0.0) -> None:
        """Filled polygon, optionally grown outward with round joins."""
        scaled = [(x * self.k, y * self.k) for x, y in points]
        self.draw.polygon(scaled, fill=255)
        if grow:
            for a, b in zip(scaled, scaled[1:] + scaled[:1]):
                self.draw.line([a, b], fill=255, width=round(2 * grow * self.k))
            for x, y in points:
                self.circle(x, y, grow)

    def circle(self, x: float, y: float, r: float) -> None:
        k = self.k
        self.draw.ellipse(((x - r) * k, (y - r) * k, (x + r) * k, (y + r) * k), fill=255)

    def box(self, x0: float, y0: float, x1: float, y1: float, r: float) -> None:
        k = self.k
        self.draw.rounded_rectangle((x0 * k, y0 * k, x1 * k, y1 * k), r * k, fill=255)


def squircle(px: int) -> Mask:
    mask = Mask(px)
    corner = cubic((512, 0), (36, 0), (0, 36), (0, 512))
    left = corner + [(x, GRID - y) for x, y in reversed(corner)]
    mask.polygon(mirrored(left, 512))
    return mask


def centre_point(px: int) -> Mask:
    """Faint fifth crown point between the arms of the V."""
    mask = Mask(px)
    mask.polygon([(512, 628), (386, 318), (446, 344), (512, 176), (578, 344), (638, 318)], 5)
    mask.circle(512, 158, 28)
    return mask


def shadow(px: int, foot: float, reach: float, ball: float, grow: float) -> Mask:
    """The V: two arms from the pawn's foot, each ending in two crown points."""
    mask = Mask(px)
    left = [(512, 628), (328, 176), (630 - reach, 330), (512 - reach, 258), (512 - foot, 884)]
    mask.polygon(mirrored(left, 512), grow)
    for x, y in ((508 - reach, 244), (326, 162)):
        mask.circle(x, y, ball)
        mask.circle(GRID - x, y, ball)
    return mask


def pawn(px: int, floor: float, scale: float) -> Mask:
    """The pawn, standing on y = floor."""
    mask = Mask(px)
    side = cubic((-50, -265), (-54, -172), (-82, -112), (-134, -76))
    body = mirrored([(-50, -309), *side, (-134, -20)])
    mask.polygon([(512 + x * scale, floor + y * scale) for x, y in body])
    mask.circle(512, floor - 388 * scale, 98 * scale)
    for half, top, bottom, r in ((86, -309, -265, 10), (164, -48, 0, 12)):
        mask.box(
            512 - half * scale,
            floor + top * scale,
            512 + half * scale,
            floor + bottom * scale,
            r * scale,
        )
    return mask


def pawn_shade(px: int, floor: float) -> Mask:
    """Everything right of the light edge; intersect it with the pawn."""
    mask = Mask(px)
    edge = cubic((0, -486), (62, -430), (52, -336), (8, -309))
    edge += cubic((8, -265), (4, -164), (74, -62), (44, 0))
    region = [*edge, (300, 0), (300, -486)]
    mask.polygon([(512 + x, floor + y) for x, y in region])
    return mask


def render_pivon_icon(size: int) -> Image.Image:
    """Full-bleed icon at the given pixel size."""
    px = size * SUPERSAMPLE
    img = Image.new("RGB", (px, px), BLUE)
    if size <= SMALL_MAX:
        img.paste(SHADOW, mask=shadow(px, foot=80, reach=384, ball=48, grow=15).image)
        img.paste(SILVER, mask=pawn(px, floor=916, scale=1.16).image)
    else:
        img.paste(FAINT, mask=centre_point(px).image)
        img.paste(SHADOW, mask=shadow(px, foot=70, reach=360, ball=30, grow=7).image)
        body = pawn(px, floor=892, scale=1.0).image
        img.paste(SILVER, mask=body)
        img.paste(SHADE, mask=ImageChops.darker(body, pawn_shade(px, floor=892).image))
    img.putalpha(squircle(px).image)
    return img.resize((size, size), Image.Resampling.LANCZOS)


ASSET_DIR = os.path.join("rust", "crates", "app", "assets")


def main() -> None:
    os.makedirs(ASSET_DIR, exist_ok=True)

    inset = round(GRID * MARGIN)
    app_icon = Image.new("RGBA", (GRID, GRID), (0, 0, 0, 0))
    app_icon.paste(render_pivon_icon(GRID - 2 * inset), (inset, inset))
    png_path = os.path.join(ASSET_DIR, "app_icon.png")
    app_icon.save(png_path, format="PNG", optimize=True)
    print(f"Generated 1024x1024 app icon at: {png_path}")

    ico_sizes = [256, 128, 64, 48, 32, 24, 16]
    ico_images = [render_pivon_icon(s) for s in ico_sizes]
    ico_path = os.path.join(ASSET_DIR, "app_icon.ico")
    ico_images[0].save(
        ico_path,
        format="ICO",
        sizes=[(s, s) for s in ico_sizes],
        append_images=ico_images[1:],
    )
    print(f"Generated multi-resolution ICO at: {ico_path}")


if __name__ == "__main__":
    main()
