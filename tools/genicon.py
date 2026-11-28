"""Draws the FileR application icon (assets/filer.ico, assets/filer.png).

A blue rounded square with a folder and a white "R". Drawn large and scaled
down for each size so the edges stay smooth.

    python tools/genicon.py
"""

import os

from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
S = 1024


def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))


def draw():
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    # Background: rounded square, vertical blue gradient.
    grad = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(grad)
    top, bottom = (58, 140, 246, 255), (24, 86, 196, 255)
    for y in range(S):
        gd.line([(0, y), (S, y)], fill=lerp(top, bottom, y / (S - 1)))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([40, 40, S - 40, S - 40], radius=210, fill=255)
    img.paste(grad, (0, 0), mask)

    d = ImageDraw.Draw(img)
    # Folder: back with a tab, then the front panel.
    back = (255, 196, 61, 255)
    front = (255, 214, 102, 255)
    shade = (230, 160, 30, 255)
    d.rounded_rectangle([190, 300, 470, 420], radius=40, fill=back)          # tab
    d.rounded_rectangle([190, 360, 834, 760], radius=56, fill=back)          # back
    d.rounded_rectangle([190, 430, 834, 790], radius=56, fill=shade)         # shadow edge
    d.rounded_rectangle([190, 420, 834, 780], radius=56, fill=front)         # front

    # A white "R" on the folder.
    font = None
    for name in ("segoeuib.ttf", "arialbd.ttf"):
        path = os.path.join(os.environ.get("WINDIR", r"C:\Windows"), "Fonts", name)
        if os.path.exists(path):
            font = ImageFont.truetype(path, 400)
            break
    if font is None:
        font = ImageFont.load_default()
    box = d.textbbox((0, 0), "R", font=font)
    w, h = box[2] - box[0], box[3] - box[1]
    cx, cy = 512, 600
    pos = (cx - w / 2 - box[0], cy - h / 2 - box[1])
    d.text((pos[0] + 8, pos[1] + 10), "R", font=font, fill=(150, 95, 10, 160))   # soft shadow
    d.text(pos, "R", font=font, fill=(255, 255, 255, 255))
    return img


def main():
    out = os.path.join(ROOT, "assets")
    os.makedirs(out, exist_ok=True)
    big = draw()
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    big.resize((256, 256), Image.LANCZOS).save(os.path.join(out, "filer.png"))
    big.resize((256, 256), Image.LANCZOS).save(os.path.join(out, "filer.ico"), sizes=[(s, s) for s in sizes])
    print("written", out)


if __name__ == "__main__":
    main()
