"""Builds ui/assets/tray-silent-*.ico: the tray icon with a crescent moon where the recording icon has its red dot."""
from pathlib import Path
from PIL import Image, ImageChops, ImageDraw

out = Path(__file__).resolve().parent.parent / "ui" / "assets"
SIZES, BIG = (48, 32, 24, 20, 16), 480

def disc(cx, cy, r):
    # coordinates of the 48 px icon
    k, m = BIG / 48, Image.new("L", (BIG, BIG), 0)
    ImageDraw.Draw(m).ellipse([(cx - r) * k, (cy - r) * k, (cx + r) * k, (cy + r) * k], fill=255)
    return m

moon = ImageChops.subtract(disc(37, 10.5, 10), disc(42, 6.5, 8.5))
# clear gap around the moon, or it merges with the frame at 16 px
gap = disc(37, 10.5, 13)
for name, ink in (("dark", (255, 255, 255)), ("light", (28, 31, 35))):
    frames = []
    for s in SIZES:
        ico = Image.open(out / f"tray-{name}.ico")
        ico.size = (s, s)
        base = ico.convert("RGBA")
        base.putalpha(ImageChops.subtract(base.getchannel("A"), gap.resize((s, s), Image.LANCZOS)))
        top = Image.new("RGBA", (s, s), ink + (255,))
        top.putalpha(moon.resize((s, s), Image.LANCZOS))
        frames.append(Image.alpha_composite(base, top))
    frames[0].save(out / f"tray-silent-{name}.ico", format="ICO", sizes=[f.size for f in frames], append_images=frames[1:])
print("ok")
