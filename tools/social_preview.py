#!/usr/bin/env python3
"""Draws the GitHub social preview (1280x640).

    pip install pillow
    python tools/social_preview.py ART_FOLDER [OUTPUT.png]

ART_FOLDER holds the pictures named in COLUMNS. Any size works: each is cropped to fill its slot.
The art is deliberately not kept in the repository.
"""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont, ImageOps

# ---- Edit these ----
TITLE = "Donmai Library"
TAGLINE = ["Your Danbooru collection,", "on your own computer"]
BACKGROUND = (22, 18, 28)
TAGLINE_COLOUR = (205, 198, 218)
ACCENT = (98, 82, 224)
TILT = 6                    # degrees
WALL_AT = (505, -85)        # top left of the tilted wall
FADE = (500, 760)           # the art fades in between these x positions
TILE_WIDTH, GAP = 330, 16
# Columns from the left: (top offset, [(file, height, focus), ...]).
# Focus is the point of the picture kept when cropping: (0.5, 0) keeps the top middle.
COLUMNS = [
    (70, [("1.png", 250, (0.5, 0.5)), ("2.png", 416, (0.5, 0.5))]),
    (0,  [("3.png", 440, (0.5, 0.5)), ("4.png", 223, (0.5, 0.5))]),
    (50, [("5.png", 351, (0.5, 0.0)), ("6.png", 251, (0.5, 0.5))]),
]
# Site icons under the accent line: Danbooru, then the add-ons. A deleted add-on is skipped.
SITES = ["assets/donmai.png", *(f"src/addons/{name}/{name}.png" for name in ("pixiv", "nhentai", "pawchive"))]
SITE_SIZE, SITE_GAP = 44, 18
SITES_AT = (74, 531)
# The first font found is used: Inter, else Segoe UI (Windows), else DejaVu.
BOLD = ["InterDisplay-Bold.otf", "Inter-Bold.ttf", "segoeuib.ttf", "DejaVuSans-Bold.ttf"]
REGULAR = ["Inter-Regular.otf", "Inter-Regular.ttf", "segoeui.ttf", "DejaVuSans.ttf"]
# --------------------

ROOT = Path(__file__).resolve().parent.parent
SIZE = (1280, 640)


def font(names, size):
    folders = [Path("/usr/share/fonts/opentype/inter"), Path("/usr/share/fonts/truetype/dejavu")]
    for name in names:
        for path in [name, *(f / name for f in folders)]:
            try:
                return ImageFont.truetype(str(path), size)
            except OSError:
                pass
    sys.exit(f"None of these fonts was found: {', '.join(names)}")


def tile(path, height, focus):
    picture = ImageOps.fit(Image.open(path).convert("RGBA"), (TILE_WIDTH, height), Image.LANCZOS, centering=focus)
    mask = Image.new("L", picture.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, TILE_WIDTH - 1, height - 1), 16, fill=255)
    picture.putalpha(mask)
    return picture


def wall(art):
    tall = max(top + sum(h + GAP for _, h, _ in tiles) for top, tiles in COLUMNS)
    canvas = Image.new("RGBA", (len(COLUMNS) * (TILE_WIDTH + GAP), tall), (0, 0, 0, 0))
    for column, (top, tiles) in enumerate(COLUMNS):
        y = top
        for name, height, focus in tiles:
            canvas.alpha_composite(tile(art / name, height, focus), (column * (TILE_WIDTH + GAP), y))
            y += height + GAP
    return canvas.rotate(TILT, Image.BICUBIC, expand=True)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    art = Path(sys.argv[1])
    output = sys.argv[2] if len(sys.argv) > 2 else "social-preview.png"
    image = Image.new("RGBA", SIZE, BACKGROUND)
    image.alpha_composite(wall(art), (max(WALL_AT[0], 0), max(WALL_AT[1], 0)),
                          (max(-WALL_AT[0], 0), max(-WALL_AT[1], 0)))

    start, end = FADE
    ramp = Image.new("L", (SIZE[0], 1))
    ramp.putdata([round(255 * min(1, max(0, (end - x) / (end - start)))) for x in range(SIZE[0])])
    shade = Image.new("RGBA", SIZE, BACKGROUND)
    shade.putalpha(ramp.resize(SIZE))
    image.alpha_composite(shade)

    icon = Image.open(ROOT / "assets" / "icon.ico").convert("RGBA").resize((128, 128), Image.LANCZOS)
    image.alpha_composite(icon, (72, 120))
    draw = ImageDraw.Draw(image)
    draw.text((70, 280), TITLE, font=font(BOLD, 66), fill="white")
    small = font(REGULAR, 32)
    for line, text in enumerate(TAGLINE):
        draw.text((72, 378 + 44 * line), text, font=small, fill=TAGLINE_COLOUR)
    draw.rounded_rectangle((74, 494, 154, 501), 4, fill=ACCENT)
    x, y = SITES_AT
    for path in (ROOT / name for name in SITES):
        if path.exists():
            site = ImageOps.contain(Image.open(path).convert("RGBA"), (SITE_SIZE, SITE_SIZE), Image.LANCZOS)
            image.alpha_composite(site, (x + (SITE_SIZE - site.width) // 2, y + (SITE_SIZE - site.height) // 2))
            x += SITE_SIZE + SITE_GAP
    image.convert("RGB").save(output, optimize=True)
    print("Wrote", output)


if __name__ == "__main__":
    main()
