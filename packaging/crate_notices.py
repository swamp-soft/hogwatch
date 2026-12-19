"""Offline Cargo notices for both apps. Unreviewed gaps fail the package build."""

import hashlib
import re
from collections import defaultdict
from pathlib import Path

LICENSE = re.compile(r"^(licen[cs]e|notice|copying|copyright|unlicense)", re.IGNORECASE)
FOLDER = Path(__file__).resolve().parent / "licenses"

# Reviewed alongside Cargo.lock. These MIT crates omit the workspace license.
# Source of the original notice (same MIT author as rust-dispatch):
# https://github.com/madsmtm/objc2/blob/4fc083f1c6d6784577e38b0ee8dbd344481e2fd2/LICENSE.txt
# https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md
# https://github.com/madsmtm/objc2/blob/b4167b582b2f75f9a1be75495c41b765344fd03c/LICENSE.md
# https://github.com/SSheldon/rust-dispatch/blob/82d6c7a5b75dc0c71c3f46f87bb6c16a476f7748/Cargo.toml
REVIEWED_MIT = {
    ("block2", "0.5.1"),
    ("block2", "0.6.2"),
    ("dispatch", "0.2.0"),
    ("objc-sys", "0.3.5"),
    ("objc2", "0.5.3"),
    ("objc2", "0.6.5"),
    ("objc2-app-kit", "0.2.2"),
    ("objc2-core-data", "0.2.2"),
    ("objc2-core-image", "0.2.2"),
    ("objc2-encode", "4.1.0"),
    ("objc2-foundation", "0.2.2"),
    ("objc2-foundation", "0.3.2"),
    ("objc2-metal", "0.2.2"),
    ("objc2-quartz-core", "0.2.2"),
}
# CC0 1.0 Universal, also supplied in hayro-jpeg2000/assets/LICENSE.txt.
CHECKSUMS = {
    "CC0-1.0.txt": "469d87b5fa48f8aaf69e25f4fcac3a309c97dbb7d561b917638abdb640e004d9",
    "objc2-MIT.txt": "e353f37b12aefbb9f9b29490e837cfee05d9bda70804b3562839a3285c1df1e5",
}


def read(path):
    text = path.read_text("utf-8-sig").strip()
    if not text:
        raise ValueError(f"Empty license file {path.name}")
    return text


def bundled(filename):
    # Normalize CRLF checkouts before verifying the upstream LF text.
    text = (FOLDER / filename).read_text("utf8")
    if hashlib.sha256(text.encode("utf8")).hexdigest() != CHECKSUMS[filename]:
        raise ValueError(f"Review the changed notice in {filename}")
    return text.strip()


def supplemental(package, folders):
    key = package["name"], package["version"]
    spdx = package["license"]
    if spdx == "MIT" and key in REVIEWED_MIT:
        return bundled("objc2-MIT.txt")
    if spdx == "CC0-1.0":
        return bundled("CC0-1.0.txt")
    if spdx == "BSD-3-Clause" and key == ("alloc-stdlib", "0.2.4"):
        # Sibling packages share the same repository and BSD terms.
        return read(folders["alloc-no-stdlib"] / "LICENSE")
    return None


def sections(packages):
    """Return the inventory and one copy of each text with its package list."""
    ordered = sorted(packages, key=lambda p: (p["name"], p["version"]))
    folders = {p["name"]: Path(p["manifest_path"]).parent for p in ordered}
    owners = defaultdict(list)
    inventory = []
    missing = []
    for pkg in ordered:
        name = f"{pkg['name']} {pkg['version']}"
        inventory.append(f"{name}    {pkg['license'] or pkg['license_file']}")
        folder = Path(pkg["manifest_path"]).parent
        files = [
            f for f in sorted(folder.iterdir()) if f.is_file() and LICENSE.match(f.name)
        ]
        if pkg.get("license_file"):
            files.append(folder / pkg["license_file"])
        texts = dict.fromkeys(map(read, files))
        if not texts:
            extra = supplemental(pkg, folders)
            if extra:
                texts[extra] = None
            else:
                missing.append((name, pkg["license"] or ""))
        for text in texts:
            owners[text].append(name)

    # Reuse a full standard text already present in this graph. The app
    # packagers separately inventory and verify the embedded font assets.
    apache = {
        "Apache-2.0",
        "MIT OR Apache-2.0",
        "MIT OR Apache-2.0 OR Zlib",
        "Zlib OR Apache-2.0 OR MIT",
        "(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0",
    }
    for name, spdx in missing:
        if spdx in apache:
            match = next(
                (
                    t
                    for t in owners
                    if t.startswith("Apache License") and "Version 2.0" in t[:150]
                ),
                None,
            )
        elif spdx == "BSL-1.0":
            match = next(
                (t for t in owners if t.startswith("Boost Software License")), None
            )
        else:
            match = None
        if match is None:
            raise ValueError(f"Review the missing license for {name} ({spdx})")
        owners[match].append(name)
    result = ["\n".join(inventory)]
    for text, crates in owners.items():
        result.extend([", ".join(crates), text])
    return result
