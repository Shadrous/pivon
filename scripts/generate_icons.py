import math
from PIL import Image, ImageDraw, ImageFilter
import os

def render_piertanova_icon(size=1024):
    # Render at high resolution with super-sampling (2x)
    render_size = size * 2
    img = Image.new("RGBA", (render_size, render_size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)

    center_x = render_size / 2
    center_y = render_size / 2
    radius = render_size * 0.44

    # 1. Background rounded rectangle with dark obsidian fill and subtle border
    corner_radius = render_size * 0.22
    bg_box = [
        center_x - radius,
        center_y - radius,
        center_x + radius,
        center_y + radius
    ]
    
    # Outer subtle dark glow & border
    draw.rounded_rectangle(bg_box, radius=corner_radius, fill=(12, 12, 14, 255), outline=(50, 60, 75, 255), width=int(render_size * 0.015))

    # 2. Ambient Cyan Glow behind Nova core
    glow_layer = Image.new("RGBA", (render_size, render_size), (0, 0, 0, 0))
    glow_draw = ImageDraw.Draw(glow_layer)
    glow_radius = radius * 0.55
    glow_box = [
        center_x - glow_radius,
        center_y - glow_radius,
        center_x + glow_radius,
        center_y + glow_radius
    ]
    glow_draw.ellipse(glow_box, fill=(74, 158, 255, 120))
    glow_layer = glow_layer.filter(ImageFilter.GaussianBlur(radius=int(render_size * 0.08)))
    img = Image.alpha_composite(img, glow_layer)
    draw = ImageDraw.Draw(img)

    # 3. Orbital Particle Ellipse Track
    orbit_w = radius * 1.55
    orbit_h = radius * 0.82
    orbit_layer = Image.new("RGBA", (render_size, render_size), (0, 0, 0, 0))
    orbit_draw = ImageDraw.Draw(orbit_layer)

    orbit_box = [
        center_x - orbit_w / 2,
        center_y - orbit_h / 2,
        center_x + orbit_w / 2,
        center_y + orbit_h / 2
    ]
    orbit_draw.ellipse(orbit_box, outline=(100, 160, 240, 160), width=int(render_size * 0.018))
    
    # Orbiting particle on the right side
    particle_x = center_x + orbit_w * 0.46
    particle_y = center_y
    p_r = render_size * 0.038
    orbit_draw.ellipse([particle_x - p_r, particle_y - p_r, particle_x + p_r, particle_y + p_r], fill=(120, 200, 255, 255))
    
    # Rotate orbit layer
    orbit_layer = orbit_layer.rotate(-22, resample=Image.BICUBIC, center=(center_x, center_y))
    img = Image.alpha_composite(img, orbit_layer)
    draw = ImageDraw.Draw(img)

    # 4. Central Radiant Nova Diamond (Rhombus)
    diamond_h = radius * 0.85
    diamond_w = radius * 0.52

    top = (center_x, center_y - diamond_h / 2)
    right = (center_x + diamond_w / 2, center_y)
    bottom = (center_x, center_y + diamond_h / 2)
    left = (center_x - diamond_w / 2, center_y)

    diamond_poly = [top, right, bottom, left]
    draw.polygon(diamond_poly, fill=(74, 158, 255, 255), outline=(140, 215, 255, 255))

    # Inner highlights
    inner_top = (center_x, center_y - diamond_h * 0.38)
    inner_right = (center_x + diamond_w * 0.38, center_y)
    inner_bottom = (center_x, center_y + diamond_h * 0.38)
    inner_left = (center_x - diamond_w * 0.38, center_y)
    draw.polygon([inner_top, inner_right, inner_bottom, inner_left], fill=(110, 185, 255, 255))

    # 5. Center Jewel Dot
    jewel_r = render_size * 0.026
    draw.ellipse([center_x - jewel_r, center_y - jewel_r, center_x + jewel_r, center_y + jewel_r], fill=(255, 255, 255, 255))

    # Downsample to target size with high-quality Lanczos antialiasing
    final_img = img.resize((size, size), Image.Resampling.LANCZOS)
    return final_img

def main():
    base_img = render_piertanova_icon(512)
    
    # Save standard PNGs
    os.makedirs("flutter/assets/icon", exist_ok=True)
    base_img.save("flutter/assets/icon/app_icon.png")
    
    # Generate multi-size ICO
    sizes = [(256, 256), (128, 128), (64, 64), (48, 48), (32, 32), (24, 24), (16, 16)]
    icon_images = [base_img.resize(s, Image.Resampling.LANCZOS) for s in sizes]
    
    ico_dest = "flutter/windows/runner/resources/app_icon.ico"
    icon_images[0].save(
        ico_dest,
        format="ICO",
        sizes=sizes,
        append_images=icon_images[1:]
    )
    print(f"Generated multi-resolution ICO at: {ico_dest}")
    
    # Also copy to assets
    icon_images[0].save(
        "flutter/assets/icon/app_icon.ico",
        format="ICO",
        sizes=sizes,
        append_images=icon_images[1:]
    )
    print("Generated assets/icon/app_icon.ico")

if __name__ == "__main__":
    main()
