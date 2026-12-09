#!/usr/bin/env python3
"""Make assets/icon.png and icon.icns or, with --linux, freedesktop icons from the exported icon.

`just icon` passes ictool's dist/icon/Default.png; keeping it as assets/icon.png lets --linux run
without Xcode. icon.icns (the Linux package's icon and the macOS fallback without Xcode) gets the
inset and shadow a plain .icns isn't given. Requires Pillow; the .icns uses macOS `iconutil`.
"""
import argparse
import io
import os
import subprocess
import sys
import tempfile

try:
    from PIL import Image, ImageCms, ImageFilter
except ImportError:
    sys.exit("error: Pillow is required — run `pip install pillow`")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def load_source(src):
    im = Image.open(src)
    # ictool writes Display P3; Linux ignores embedded profiles, so convert to sRGB.
    icc = im.info.get("icc_profile")
    im = im.convert("RGBA")
    if icc:
        im = ImageCms.profileToProfile(im, ImageCms.ImageCmsProfile(io.BytesIO(icc)),
                                       ImageCms.createProfile("sRGB"), outputMode="RGBA")
        # PNG means sRGB without one, and lcms stamps the time into it, churning git.
        im.info.pop("icc_profile", None)
    return im.resize((1024, 1024), Image.LANCZOS) if im.size != (1024, 1024) else im


def on_grid(tile, body=824):
    """The macOS icon grid: the tile at `body` px on a 1024 px canvas, with a soft shadow."""
    canvas = 1024
    margin = (canvas - body) // 2
    tile = tile.resize((body, body), Image.LANCZOS)
    sh_alpha = Image.new("L", (canvas, canvas), 0)
    sh_alpha.paste(tile.getchannel("A"), (margin, margin))
    sh = Image.new("RGBA", (canvas, canvas), (20, 18, 30, 255))
    sh.putalpha(sh_alpha.point(lambda p: int(p * 0.32)))
    out = Image.new("RGBA", (canvas, canvas), (0, 0, 0, 0))
    out.alpha_composite(sh.filter(ImageFilter.GaussianBlur(18)), (0, 12))
    out.alpha_composite(tile, (margin, margin))
    return out


def write_icns(master, out_dir):
    icns = os.path.join(out_dir, "icon.icns")
    with tempfile.TemporaryDirectory() as tmp:
        iconset = os.path.join(tmp, "icon.iconset")
        os.mkdir(iconset)
        for sz, name in [(16, "icon_16x16.png"), (32, "icon_16x16@2x.png"),
                         (32, "icon_32x32.png"), (64, "icon_32x32@2x.png"),
                         (128, "icon_128x128.png"), (256, "icon_128x128@2x.png"),
                         (256, "icon_256x256.png"), (512, "icon_256x256@2x.png"),
                         (512, "icon_512x512.png"), (1024, "icon_512x512@2x.png")]:
            master.resize((sz, sz), Image.LANCZOS).save(os.path.join(iconset, name))
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", icns], check=True)
    return icns


def write_linux(fullbleed, name):
    root = os.path.join(ROOT, "dist", "linux")
    for s in [16, 22, 24, 32, 48, 64, 128, 256, 512]:
        d = os.path.join(root, "hicolor", f"{s}x{s}", "apps")
        os.makedirs(d, exist_ok=True)
        p = os.path.join(d, f"{name}.png")
        fullbleed.resize((s, s), Image.LANCZOS).save(p)
    desktop = os.path.join(root, f"{name}.desktop")
    with open(desktop, "w") as f:
        f.write("[Desktop Entry]\nType=Application\nName={{app_name}}\n"
                f"Exec={name}\nIcon={name}\nTerminal=false\nCategories=Utility;\n")
    return root


def main():
    ap = argparse.ArgumentParser(description="Generate icon.png, icon.icns and Linux icons.")
    ap.add_argument("source", nargs="?", default=os.path.join(ROOT, "assets", "icon.png"),
                    help="full-bleed tile; becomes assets/icon.png (default: assets/icon.png)")
    ap.add_argument("--name", default="{{project-name}}", help="base name of the Linux files")
    ap.add_argument("--linux", action="store_true",
                    help="write a hicolor tree and .desktop file under dist/linux, not icon.icns")
    a = ap.parse_args()

    if not os.path.exists(a.source):
        sys.exit(f"error: source not found: {a.source}\nRun `just icon`, which exports it.")
    assets = os.path.join(ROOT, "assets")
    icon_png = os.path.join(assets, "icon.png")

    tile = load_source(a.source)
    # Saving assets/icon.png over itself would only churn its bytes in git.
    if not (os.path.exists(icon_png) and os.path.samefile(a.source, icon_png)):
        tile.save(icon_png)
        print(f"icon.png  -> {icon_png}")
    if a.linux:
        print(f"linux     -> {write_linux(tile, a.name)}")
    elif sys.platform == "darwin":
        print(f"icon.icns -> {write_icns(on_grid(tile), assets)}")
    else:
        sys.exit("error: .icns generation needs macOS iconutil; pass --linux here")


if __name__ == "__main__":
    main()
