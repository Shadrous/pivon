#!/usr/bin/env python3
"""Generate Pivon's brand app icons (PNG, multi-size ICO) using analytical SDF rendering.

Brand mark ("The Pivoted P"):
  - Matte charcoal-obsidian macOS squircle with subtle machined rim highlight
  - Sculptural geometric "P" monogram: confident vertical stem paired with a
    detached, pivoted D-bowl separated by a precision negative-space hinge gap
  - Zero generic AI sparkles or neon glow; warm titanium-ivory on obsidian
"""

import math
import os
from PIL import Image


def clamp(v: float, lo: float, hi: float) -> float:
    return lo if v < lo else (hi if v > hi else v)


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = clamp((x - edge0) / (edge1 - edge0), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def mix(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def sd_rounded_box(px: float, py: float, bx: float, by: float, r: float) -> float:
    qx = abs(px) - bx + r
    qy = abs(py) - by + r
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r


def sd_pivon_p(nx: float, ny: float) -> tuple[float, float]:
    """Signed distance to the Pivon geometric 'P' mark in normalized [-1, 1] mark space.

    Returns (stem_d, bowl_d) so the app icon can subtly shade the two interlocking
    architectural pieces while the macOS tray template uses min(stem_d, bowl_d).
    """
    # 1. Vertical stem (left pillar): x in [-0.46, -0.22], y in [-0.56, 0.56]
    #    Crisp rounded corners (r = 0.075) for a machined Swiss-grotesk feel.
    stem_d = sd_rounded_box(nx - (-0.34), ny, 0.12, 0.56, 0.075)

    # 2. Pivoted D-bowl (upper right): detached by a clean vertical hinge gap
    #    from x = -0.13 out to x = +0.46, y in [-0.56, 0.12].
    #    Built as a hollow pill/stadium whose left flat edge sits at x = -0.13,
    #    creating an unmistakable architectural "P" that reads crisply at 18pt.
    bowl_cy = -0.22
    bowl_r_outer = 0.34  # y spans [-0.56, +0.12]
    bowl_r_inner = 0.145
    bowl_cx = 0.12  # semicircle center; outer right edge reaches 0.12 + 0.34 = +0.46
    bowl_left = -0.13  # leaves a crisp 0.09 gap from stem right edge (-0.22)

    dy = ny - bowl_cy
    # Outer D-shape: rounded on the right (x >= bowl_cx), flat with small corner radius on the left
    if nx >= bowl_cx:
        d_outer = math.hypot(nx - bowl_cx, dy) - bowl_r_outer
    else:
        # Box spanning [bowl_left, bowl_cx], y in [bowl_cy - bowl_r_outer, bowl_cy + bowl_r_outer]
        half_w = (bowl_cx - bowl_left) * 0.5
        mid_x = (bowl_cx + bowl_left) * 0.5
        d_outer = sd_rounded_box(nx - mid_x, dy, half_w + 0.08, bowl_r_outer, 0.065)
        # Clip cleanly at bowl_left with soft corner
        d_left_clip = bowl_left - nx
        d_outer = max(d_outer, d_left_clip)

    # Inner counter cutout (open toward the left hinge gap so the bowl reads as a C-hook pivoting off the stem!)
    if nx >= bowl_cx:
        d_inner = math.hypot(nx - bowl_cx, dy) - bowl_r_inner
    else:
        # Extend inner cutout cleanly past bowl_left so it opens into the hinge gap
        d_inner = abs(dy) - bowl_r_inner

    bowl_d = max(d_outer, -d_inner)

    # Round the two left tips of the C-hook slightly for optical polish
    tip_top_d = sd_rounded_box(nx - (bowl_left + 0.06), ny - (-0.4625), 0.06, 0.0975, 0.055)
    tip_bot_d = sd_rounded_box(nx - (bowl_left + 0.06), ny - (0.0225), 0.06, 0.0975, 0.055)
    if nx < bowl_left + 0.06:
        bowl_d = min(tip_top_d, tip_bot_d)

    return stem_d, bowl_d


def render_pivon_icon(size: int = 1024) -> Image.Image:
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = img.load()

    half = size / 2.0
    scale = size * 0.405  # Apple HIG squircle inset (~9.5%)
    aa = 1.35 / scale
    mark_scale = 0.68  # lettermark scale inside squircle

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

            # Matte warm charcoal-obsidian background (Braun / Leica / Linear restraint)
            vt = clamp((ny + 1.0) * 0.5, 0.0, 1.0)
            r = mix(29.0, 11.0, vt)
            g = mix(29.0, 11.0, vt)
            b = mix(33.0, 13.0, vt)

            # Subtle machined top-edge specular rim
            rim = smoothstep(0.955, 0.982, sq_norm) * (1.0 - smoothstep(0.985, 1.002, sq_norm))
            rim_top = clamp(0.8 - ny * 0.55, 0.12, 1.0)
            rim_k = rim * 0.15 * rim_top
            r = mix(r, 255.0, rim_k)
            g = mix(g, 255.0, rim_k)
            b = mix(b, 255.0, rim_k)

            # 2. Geometric Pivoted "P" mark
            mx = nx / mark_scale
            my = ny / mark_scale
            stem_d, bowl_d = sd_pivon_p(mx, my)
            aa_m = aa / mark_scale

            stem_a = 1.0 - smoothstep(-aa_m, aa_m, stem_d)
            bowl_a = 1.0 - smoothstep(-aa_m, aa_m, bowl_d)

            if stem_a > 0.0:
                # Warm brushed titanium-ivory on the stem
                st = clamp((my + 0.6) / 1.2, 0.0, 1.0)
                sr = mix(248.0, 212.0, st)
                sg = mix(247.0, 210.0, st)
                sb = mix(244.0, 205.0, st)
                r = mix(r, sr, stem_a)
                g = mix(g, sg, stem_a)
                b = mix(b, sb, stem_a)

            if bowl_a > 0.0:
                # Subtle warm-copper / amber-terracotta architectural accent on the pivoted bowl
                bt = clamp((mx + my + 0.6) / 1.4, 0.0, 1.0)
                br = mix(242.0, 214.0, bt)
                bg = mix(142.0, 102.0, bt)
                bb = mix(74.0, 48.0, bt)
                r = mix(r, br, bowl_a)
                g = mix(g, bg, bowl_a)
                b = mix(b, bb, bowl_a)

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
