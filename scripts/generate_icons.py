#!/usr/bin/env python3
"""Generate Pivon's brand app icons (PNG, multi-size ICO) using supersampled SDF rendering.

Brand mark ("The Orbital Pivot"):
  - Continuous obsidian-slate squircle with subtle top rim highlight and cobalt ambient glow
  - Open precision orbital ring (upper-right aperture with rounded caps)
  - Faceted 4-point pivot star at center
  - Electric cobalt-cyan orbiting satellite dot completing the aperture
"""

import math
import os
from PIL import Image, ImageDraw, ImageFilter


def clamp(v: float, lo: float, hi: float) -> float:
    return lo if v < lo else (hi if v > hi else v)


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = clamp((x - edge0) / (edge1 - edge0), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def mix(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def render_pivon_icon(size: int = 1024) -> Image.Image:
    # Render at 1024 with analytical SDF anti-aliasing for mathematically crisp curves.
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = img.load()

    # Apple HIG icon canvas inset (~9.5% margin around the squircle)
    half = size / 2.0
    scale = size * 0.405  # squircle half-extent in pixels
    aa = 1.35 / scale  # ~1.35px anti-aliasing band in normalized [-1, 1] units

    # Open orbital ring geometry (normalized to mark space inside squircle)
    mark_scale = 0.68
    ring_r = 0.78 * mark_scale
    ring_half_w = 0.078 * mark_scale
    # Upper-right aperture gap: centered at -32 deg (screen y-down, so upper-right is negative angle)
    gap_center = math.radians(-32.0)
    gap_half = math.radians(31.0)
    # Endpoints of the open arc for rounded pill caps
    cap1_a = gap_center - gap_half
    cap2_a = gap_center + gap_half
    cap1 = (ring_r * math.cos(cap1_a), ring_r * math.sin(cap1_a))
    cap2 = (ring_r * math.cos(cap2_a), ring_r * math.sin(cap2_a))

    # Satellite dot centered inside the upper-right aperture
    sat_x = ring_r * math.cos(gap_center)
    sat_y = ring_r * math.sin(gap_center)
    sat_r = 0.115 * mark_scale

    # 4-point pivot star (superellipse |x|^p + |y|^p <= r^p)
    star_r = 0.42 * mark_scale
    star_p = 0.64

    for y in range(size):
        ny = (y + 0.5 - half) / scale
        for x in range(size):
            nx = (x + 0.5 - half) / scale

            # 1. Continuous macOS squircle (superellipse n = 4.5)
            ax, ay = abs(nx), abs(ny)
            sq_norm = (ax ** 4.5 + ay ** 4.5) ** (1.0 / 4.5)
            sq_alpha = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, sq_norm)
            if sq_alpha <= 0.0:
                continue

            # Obsidian-slate vertical gradient + subtle radial cobalt-indigo bloom
            vt = clamp((ny + 1.0) * 0.5, 0.0, 1.0)
            br = mix(24.0, 9.0, vt)
            bg = mix(28.0, 11.0, vt)
            bb = mix(38.0, 16.0, vt)

            dist_c = math.hypot(nx, ny)
            bloom = math.exp(-dist_c * dist_c * 3.0) * 0.24
            # Slight upper-right cyan tint near the satellite dot
            sat_dist = math.hypot(nx - sat_x, ny - sat_y)
            sat_glow = math.exp(-sat_dist * sat_dist * 10.0) * 0.26

            r = br + 46.0 * bloom + 60.0 * sat_glow
            g = bg + 108.0 * bloom + 150.0 * sat_glow
            b = bb + 235.0 * bloom + 255.0 * sat_glow

            # Whisper-thin specular inner border along the squircle rim
            rim = smoothstep(0.955, 0.982, sq_norm) * (1.0 - smoothstep(0.985, 1.002, sq_norm))
            rim_top = clamp(0.75 - ny * 0.55, 0.15, 1.0)
            rim_k = rim * 0.16 * rim_top
            r = mix(r, 255.0, rim_k)
            g = mix(g, 255.0, rim_k)
            b = mix(b, 255.0, rim_k)

            # 2. Open orbital ring SDF with rounded caps
            ang = math.atan2(ny, nx)
            # Shortest angular distance from gap center
            da = math.atan2(math.sin(ang - gap_center), math.cos(ang - gap_center))
            if abs(da) >= gap_half:
                ring_d = abs(dist_c - ring_r) - ring_half_w
            else:
                d1 = math.hypot(nx - cap1[0], ny - cap1[1])
                d2 = math.hypot(nx - cap2[0], ny - cap2[1])
                ring_d = min(d1, d2) - ring_half_w
            ring_a = 1.0 - smoothstep(-aa, aa, ring_d)
            if ring_a > 0.0:
                # Brushed silver-platinum diagonal gradient
                gt = clamp((nx + ny + 1.2) / 2.4, 0.0, 1.0)
                rr = mix(252.0, 178.0, gt)
                rg = mix(254.0, 194.0, gt)
                rb = mix(255.0, 218.0, gt)
                r = mix(r, rr, ring_a)
                g = mix(g, rg, ring_a)
                b = mix(b, rb, ring_a)

            # 3. Central 4-point pivot star SDF
            if ax < star_r + 0.05 and ay < star_r + 0.05:
                star_val = (ax ** star_p + ay ** star_p) ** (1.0 / star_p)
                # Approximate Euclidean distance for clean AA
                star_d = (star_val - star_r) * 0.58
                star_a = 1.0 - smoothstep(-aa, aa, star_d)
                if star_a > 0.0:
                    st = clamp((ny / star_r + 1.0) * 0.5, 0.0, 1.0)
                    sr = mix(255.0, 214.0, st)
                    sg = mix(255.0, 234.0, st)
                    sb = 255.0
                    r = mix(r, sr, star_a)
                    g = mix(g, sg, star_a)
                    b = mix(b, sb, star_a)

            # 4. Electric cobalt-cyan satellite dot
            dot_d = sat_dist - sat_r
            dot_a = 1.0 - smoothstep(-aa, aa, dot_d)
            if dot_a > 0.0:
                # Subtle top-left highlight on the orb
                hl = clamp(1.0 - math.hypot(nx - (sat_x - sat_r * 0.3), ny - (sat_y - sat_r * 0.3)) / (sat_r * 1.4), 0.0, 1.0)
                dr = mix(72.0, 185.0, hl)
                dg = mix(164.0, 232.0, hl)
                db = 255.0
                r = mix(r, dr, dot_a)
                g = mix(g, dg, dot_a)
                b = mix(b, db, dot_a)

            px[x, y] = (
                int(clamp(r, 0.0, 255.0)),
                int(clamp(g, 0.0, 255.0)),
                int(clamp(b, 0.0, 255.0)),
                int(clamp(sq_alpha * 255.0, 0.0, 255.0)),
            )

    return img


ASSET_DIR = os.path.join("rust", "crates", "app", "assets")


def main() -> None:
    os.makedirs(ASSET_DIR, exist_ok=True)
    icon_1024 = render_pivon_icon(1024)

    png_path = os.path.join(ASSET_DIR, "app_icon.png")
    icon_1024.save(png_path, format="PNG", optimize=True)
    print(f"Generated 1024x1024 app icon at: {png_path}")

    ico_sizes = [(256, 256), (128, 128), (64, 64), (48, 48), (32, 32), (24, 24), (16, 16)]
    ico_images = [icon_1024.resize(s, Image.Resampling.LANCZOS) for s in ico_sizes]
    ico_path = os.path.join(ASSET_DIR, "app_icon.ico")
    ico_images[0].save(
        ico_path,
        format="ICO",
        sizes=ico_sizes,
        append_images=ico_images[1:],
    )
    print(f"Generated multi-resolution ICO at: {ico_path}")


if __name__ == "__main__":
    main()
