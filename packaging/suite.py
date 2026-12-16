"""Shared native archive and offline guide support. Python 3.10 or newer."""

import platform
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path


def native_target():
    if sys.platform == "win32":
        return "x86_64-pc-windows-msvc"
    if sys.platform == "linux":
        return "x86_64-unknown-linux-gnu"
    if sys.platform == "darwin" and platform.machine() in ("arm64", "x86_64"):
        return {"arm64": "aarch64", "x86_64": "x86_64"}[
            platform.machine()
        ] + "-apple-darwin"
    raise SystemExit("Build on a supported native Windows, Linux or macOS host.")


def offline_readme(root, guides):
    """Bundle the user guides in README.md without adding installer files."""
    root = root.resolve()
    sections = {root / name: "guide-" + Path(name).stem.lower() for name in guides}
    if len(set(sections.values())) != len(guides):
        raise ValueError("Duplicate guide or anchor")
    sections[root / "README.md"] = "start"
    pages = []

    def page(path):
        def rewrite(match):
            label, target = match.groups()
            if target.startswith(("https://", "#")):
                return match.group()
            local = (path.parent / target.partition("#")[0]).resolve()
            if not local.is_relative_to(root) or not local.exists():
                raise ValueError(
                    f"Missing documentation target in {path.name}: {target}"
                )
            if local in sections:
                anchor = target.partition("#")[2] or sections[local]
                return f"[{label}](#{anchor})"
            # Developer-only files may not be installed.
            return label

        text = path.read_text("utf8")
        text = re.sub(r'<p align="center">\s*<img[^>]+>\s*</p>', "", text)
        text = re.sub(r"<img\b[^>]*>", "", text, flags=re.IGNORECASE)
        text = re.sub(r"\[([^\]\n]+)\]\(([^)\s]+)\)", rewrite, text)
        pages.append(f'<a id="{sections[path]}"></a>\n\n{text.strip()}')

    page(root / "README.md")
    for name in guides:
        page(root / name)
    return "\n\n---\n\n".join(pages) + "\n"


def _run(*args):
    return (
        subprocess.check_output(args, timeout=90, stderr=subprocess.STDOUT)
        .decode()
        .strip()
    )


def _icon(source, destination, work):
    folder = work / "AppIcon.iconset"
    folder.mkdir()
    for points in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            size = str(points * scale)
            suffix = "@2x" if scale == 2 else ""
            name = f"icon_{points}x{points}{suffix}.png"
            _run("/usr/bin/sips", "-z", size, size, source, "--out", folder / name)
    _run("/usr/bin/iconutil", "-c", "icns", folder, "-o", destination)


def mac_info(product, version, executable, minimum):
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Mac builds require a numeric version")
    return {
        "CFBundlePackageType": "APPL",
        "CFBundleIdentifier": f"com.swampsoft.{executable}",
        "CFBundleName": product,
        "CFBundleDisplayName": product,
        "CFBundleExecutable": executable,
        "CFBundleIconFile": "AppIcon.icns",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSMinimumSystemVersion": minimum,
        "NSHighResolutionCapable": True,
        "NSSupportsAutomaticGraphicsSwitching": True,
        "NSPrincipalClass": "NSApplication",
    }


def zip_tree(folder, archive):
    files = sorted(path for path in folder.rglob("*") if path.is_file())
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED, compresslevel=9) as out:
        for path in files:
            if path.is_symlink():
                raise ValueError(f"Unexpected link in package: {path.name}")
            out.write(path, path.relative_to(folder).as_posix())
    with zipfile.ZipFile(archive) as data:
        if data.namelist() != [path.relative_to(folder).as_posix() for path in files]:
            raise ValueError("Wrong app inventory")
        for path, member in zip(files, data.infolist(), strict=True):
            if data.read(member) != path.read_bytes():
                raise ValueError(f"Archive mismatch for {path.name}")
            if (member.external_attr >> 16) & 0o777 != path.stat().st_mode & 0o777:
                raise ValueError(f"Mode mismatch for {path.name}")


def mac_archive(stage, archive, product, version, executable, cli, icon):
    """Turn an already tested staging directory into a signed local test app."""
    if sys.platform != "darwin":
        raise RuntimeError("App signing and verification require a native Mac")
    with tempfile.TemporaryDirectory(dir=archive.parent) as private:
        work = Path(private).resolve()
        app = stage / f"{product}.app"
        contents = app / "Contents"
        tools = contents / "MacOS"
        resources = contents / "Resources"
        tools.mkdir(parents=True)
        resources.mkdir()
        minimums = []
        for name in (executable, cli):
            binary = tools / name
            shutil.move(stage / name, binary)
            binary.chmod(0o755)
            if _run("/usr/bin/lipo", "-archs", binary) != platform.machine():
                raise ValueError(f"Unexpected Mach-O architecture for {name}")
            build = _run("/usr/bin/otool", "-l", binary)
            target = re.search(r"\bminos\s+(\d+(?:\.\d+){1,2})", build)
            if not target:
                raise ValueError(f"Missing deployment target for {name}")
            minimums.append(target[1])
        minimum = max(minimums, key=lambda s: tuple(map(int, s.split("."))))
        info = mac_info(product, version, executable, minimum)
        (contents / "Info.plist").write_bytes(plistlib.dumps(info))
        _icon(icon, resources / "AppIcon.icns", work)
        # Ad hoc integrity signatures. Developer ID and notarization are
        # separate distribution steps and require a release identity.
        for path in (tools / cli, app):
            _run(
                "/usr/bin/codesign", "--force", "--sign", "-", "--timestamp=none", path
            )
        _run("/usr/bin/codesign", "--verify", "--strict", "--deep", app)
        zip_tree(stage, archive)
        check = work / "unpacked"
        _run("/usr/bin/ditto", "-x", "-k", archive, check)
        unpacked = check / app.name
        _run("/usr/bin/codesign", "--verify", "--strict", "--deep", unpacked)
        for name in (executable, cli):
            tool = unpacked / "Contents" / "MacOS" / name
            if _run(tool, "--version") != f"{name} {version}":
                raise ValueError(f"Incorrect version in extracted {tool.name}")
