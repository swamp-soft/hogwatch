"""Build the browser demo. Usage: python web/build.py OUTPUT_FOLDER

Needs the wasm32-unknown-unknown target, the wasm-bindgen CLI at the version in Cargo.lock, and
Binaryen's wasm-opt. Point WASM_BINDGEN and WASM_OPT at them if they are not on the path.
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET = "wasm32-unknown-unknown"
# What every browser with WebGL 2 and WebAssembly SIMD-era support accepts. Never --all-features.
FEATURES = ["bulk-memory", "mutable-globals", "nontrapping-float-to-int", "sign-ext", "reference-types", "multivalue"]


def private_paths():
    """Folders on this computer that rustc would otherwise write into panic messages."""
    home = Path.home()
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], check=True, capture_output=True, text=True, encoding="utf8").stdout.strip()
    # rustc uses the last prefix that matches, so the most general comes first.
    return [(home, "/home"), (Path(os.environ.get("CARGO_HOME") or home / ".cargo"), "/cargo"), (Path(sysroot), "/rust"), (ROOT, "/hogwatch")]


def notices():
    """The licenses of everything in this build, checked the way the release archives are."""
    sys.path.insert(0, str(ROOT / "packaging"))
    import release

    release.TARGET = TARGET
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET]
    data = json.loads(subprocess.check_output(command, cwd=ROOT))
    needs = {node["id"]: node["dependencies"] for node in data["resolve"]["nodes"]}
    found, queue = set(), [p["id"] for p in data["packages"] if p["name"] == "hogwatch-web"]
    while queue:
        package = queue.pop()
        if package not in found:
            found.add(package)
            queue.extend(needs[package])
    selawik = (ROOT / "web/fonts/OFL-Selawik.txt").read_text("utf8").strip()
    return f"Embedded Selawik fonts\n\n{selawik}\n\n" + release.notices([p for p in data["packages"] if p["id"] in found])


def main():
    out = Path(sys.argv[1]).resolve()
    private = private_paths()
    remap = "\x1f".join(f"--remap-path-prefix={path}={name}" for path, name in private)
    tool = lambda name: os.environ.get(name.upper().replace("-", "_")) or shutil.which(name) or sys.exit(f"Install {name}")
    subprocess.run(["cargo", "build", "--locked", "--profile", "web", "--target", TARGET, "-p", "hogwatch-web"], cwd=ROOT, check=True, env={**os.environ, "CARGO_ENCODED_RUSTFLAGS": remap})
    built = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / TARGET / "web/hogwatch_web.wasm"
    subprocess.run([tool("wasm-bindgen"), "--target", "web", "--no-typescript", "--out-name", "hogwatch", "--out-dir", out, built], check=True)
    wasm = out / "hogwatch_bg.wasm"
    flags = [f"--enable-{feature}" for feature in FEATURES]
    subprocess.run([tool("wasm-opt"), "-Oz", "--strip-debug", "--strip-producers", *flags, "-o", wasm, wasm], check=True)
    code = wasm.read_bytes().replace(b"\\", b"/").lower()
    if any(path.as_posix().lower().encode() in code for path, _ in private):
        wasm.unlink()
        sys.exit("The wasm file names a folder on this computer, so it was deleted. Check --remap-path-prefix.")
    (out / "licenses.txt").write_text(notices(), "utf8", newline="\n")
    print(f"{wasm.stat().st_size:,} bytes")


if __name__ == "__main__":
    main()
