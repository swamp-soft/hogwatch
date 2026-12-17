"""Package the Hogwatch SVG artwork for native windows, Windows resources and MSIX.

Run only when editing the logo. Normal builds use the checked-in icons.
Requires resvg 0.45.1 (cargo install resvg --version 0.45.1 --locked).
"""
import argparse
from pathlib import Path
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[1]
ART = ROOT / "assets"
SIZES = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)


def render(resvg, size, art="hogwatch"):
    source = ART / (f"{art}-small.svg" if size <= 24 else f"{art}.svg")
    png = subprocess.check_output([resvg, "--skip-system-fonts", "-w", str(size), source, "-c"])
    if (not png.startswith(b"\x89PNG\r\n\x1a\n")
            or struct.unpack_from(">II", png, 16) != (size, size)
            or png[24:26] != b"\x08\x06"):
        raise ValueError(f"Expected {size} × {size} RGBA artwork")
    return png


def icon_group(images):
    # ICO holds a directory followed by the original PNG streams. Width and
    # height 256 use a zero byte in ICONDIRENTRY.
    header = bytearray(struct.pack("<HHH", 0, 1, len(images)))
    offset = 6 + 16 * len(images)
    for size, png in images.items():
        header.extend(struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(png), offset))
        offset += len(png)
    return bytes(header) + b"".join(images.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--resvg", default="resvg")
    parser.add_argument("--check", action="store_true", help="Report stale files without writing")
    args = parser.parse_args()
    if subprocess.check_output([args.resvg, "--version"], text=True).strip() != "0.45.1":
        parser.error("Use resvg version 0.45.1")
    images = {size: render(args.resvg, size) for size in SIZES}
    store = ROOT / "packaging/msix/Assets"
    assets = {
        ART / "hogwatch.png": images[128],
        # The in-app logo and window icon while the airceo theme is active. Packages keep
        # the default artwork.
        ART / "hogwatch-airceo.png": render(args.resvg, 128, "hogwatch-airceo"),
        ART / "hogwatch.ico": icon_group(images),
        store / "Square44x44Logo.png": render(args.resvg, 44),
        store / "Square150x150Logo.png": render(args.resvg, 150),
        store / "StoreLogo.png": render(args.resvg, 50),
    }
    for path, data in assets.items():
        if args.check:
            if not path.exists() or path.read_bytes() != data:
                parser.error(f"Missing or out of date: {path.relative_to(ROOT)}")
        else:
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(data)
        print(path.relative_to(ROOT), len(data))


if __name__ == "__main__":
    main()
