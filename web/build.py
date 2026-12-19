"""Build the browser demo. Usage: python web/build.py OUTPUT_FOLDER

Needs the wasm32-unknown-unknown target, the wasm-bindgen CLI at the version in Cargo.lock, and
Binaryen's wasm-opt. Point WASM_BINDGEN and WASM_OPT at them if they are not on the path.
"""

import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET = "wasm32-unknown-unknown"
# What every browser with WebGL 2 and WebAssembly SIMD-era support accepts. Never --all-features.
FEATURES = ["bulk-memory", "mutable-globals", "nontrapping-float-to-int", "sign-ext", "reference-types", "multivalue"]


def main():
    out = Path(sys.argv[1]).resolve()
    tool = lambda name: os.environ.get(name.upper().replace("-", "_")) or shutil.which(name) or sys.exit(f"Install {name}")
    subprocess.run(["cargo", "build", "--locked", "--profile", "web", "--target", TARGET, "-p", "hogwatch-web"], cwd=ROOT, check=True)
    built = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / TARGET / "web/hogwatch_web.wasm"
    subprocess.run([tool("wasm-bindgen"), "--target", "web", "--no-typescript", "--out-name", "hogwatch", "--out-dir", out, built], check=True)
    wasm = out / "hogwatch_bg.wasm"
    flags = [f"--enable-{feature}" for feature in FEATURES]
    subprocess.run([tool("wasm-opt"), "-Oz", "--strip-debug", "--strip-producers", *flags, "-o", wasm, wasm], check=True)
    print(f"{wasm.stat().st_size:,} bytes")


if __name__ == "__main__":
    main()
