#!/usr/bin/env python3
"""Generate binary icon files from assets/icon.png.b64.

Requires Pillow: pip install pillow
Outputs (git-ignored): assets/icon*.png, icon.ico, icon.icns, tray*.png
"""
import base64
import pathlib

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"


def main() -> None:
    raw = base64.b64decode((ASSETS / "icon.png.b64").read_text())
    (ASSETS / "icon.png").write_bytes(raw)
    base = Image.open(ASSETS / "icon.png").convert("RGBA")
    for size in (512, 256, 128, 64, 32, 16):
        base.resize((size, size), Image.LANCZOS).save(ASSETS / f"icon-{size}.png")
    base.resize((64, 64), Image.LANCZOS).save(ASSETS / "tray.png")
    base.resize((32, 32), Image.LANCZOS).save(ASSETS / "tray-32.png")
    base.save(
        ASSETS / "icon.ico",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    base.save(ASSETS / "icon.icns")
    print("icons generated in", ASSETS)


if __name__ == "__main__":
    main()
