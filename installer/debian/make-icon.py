#!/usr/bin/env python3
"""Konversi ikon Oasis (.ico) ke PNG hicolor untuk paket .deb.

Pakai: make-icon.py <sumber.ico> <root-hicolor>
Menaruh <root>/<size>x<size>/apps/id.bywan.oasis.png untuk beberapa ukuran.
Butuh Pillow (python3-pil).
"""
import os
import sys

from PIL import Image

APP_ID = "id.bywan.oasis"
SIZES = (256, 128, 64, 48, 32)


def main() -> int:
    if len(sys.argv) != 3:
        print("pakai: make-icon.py <sumber.ico> <root-hicolor>", file=sys.stderr)
        return 2
    src, root = sys.argv[1], sys.argv[2]
    base = Image.open(src).convert("RGBA")
    for size in SIZES:
        out_dir = os.path.join(root, f"{size}x{size}", "apps")
        os.makedirs(out_dir, exist_ok=True)
        icon = base.resize((size, size), Image.LANCZOS)
        icon.save(os.path.join(out_dir, f"{APP_ID}.png"), format="PNG")
        print(f"  ikon {size}x{size} -> {out_dir}/{APP_ID}.png")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
