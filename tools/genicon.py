"""Draws the FileR application icon (assets/filer.ico, assets/filer.png).

Three folders overlapping diagonally on a clear background. Drawn large and
scaled down for each size so the edges stay smooth.

    python tools/genicon.py
"""

import os

from PIL import Image, ImageDraw

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
S = 1024


def folder(scale):
    """One folder (the same design as before) drawn on its own canvas."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    back = (255, 196, 61, 255)
    front = (255, 214, 102, 255)
    shade = (230, 160, 30, 255)
    d.rounded_rectangle([190, 300, 470, 420], radius=40, fill=back)          # tab
    d.rounded_rectangle([190, 360, 834, 760], radius=56, fill=back)          # back
    d.rounded_rectangle([190, 430, 834, 790], radius=56, fill=shade)         # shadow edge
    d.rounded_rectangle([190, 420, 834, 780], radius=56, fill=front)         # front
    # Crop to the folder and scale it.
    img = img.crop((190, 300, 834, 790))
    w, h = img.size
    return img.resize((int(w * scale), int(h * scale)), Image.LANCZOS)


def draw():
    """Three folders overlapping diagonally (back to front, up-right to down-left)."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    f = folder(0.98)
    w, h = f.size
    step = 120
    x0 = (S - (w + 2 * step)) // 2
    y0 = (S - (h + 2 * step)) // 2
    for i in range(3):
        layer = f
        if i < 2:
            # The folders behind are a little darker, so the stack reads.
            dark = Image.new("RGBA", f.size, (0, 0, 0, 0))
            dark.paste((120, 80, 0, 60), (0, 0), f.split()[3])
            layer = Image.alpha_composite(f, dark)
        # A soft edge between the folders.
        sh = Image.new("RGBA", f.size, (0, 0, 0, 0))
        sh.paste((0, 0, 0, 70), (0, 0), f.split()[3])
        # Back to front from the upper right to the lower left.
        x = x0 + (2 - i) * step
        y = y0 + i * step
        img.alpha_composite(sh, (x + 6, y - 6))
        img.alpha_composite(layer, (x, y))
    return img


def main():
    out = os.path.join(ROOT, "assets")
    os.makedirs(out, exist_ok=True)
    big = draw()
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    big.resize((256, 256), Image.LANCZOS).save(os.path.join(out, "filer.png"))
    big.resize((256, 256), Image.LANCZOS).save(os.path.join(out, "filer.ico"), sizes=[(s, s) for s in sizes])
    big.resize((512, 512), Image.LANCZOS).save(os.path.join(os.environ.get("ICON_PREVIEW_DIR", out), "filer-preview.png"))
    print("written", out)


if __name__ == "__main__":
    main()
