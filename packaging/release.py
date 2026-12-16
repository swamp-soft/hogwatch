"""Build and package a native x86-64 release. Run from the workspace root."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import sys
import tarfile
import zipfile

WINDOWS = sys.platform == "win32"
TARGET = "x86_64-pc-windows-msvc" if WINDOWS else "x86_64-unknown-linux-gnu"
ROOT = Path(__file__).resolve().parents[1]
VERSION = re.search(r'^version\s*=\s*"([^"]+)"', (ROOT / "Cargo.toml").read_text("utf8"), re.M)[1]
TAG = f"v{VERSION}"
NAME = f"hogwatch-{TAG}-{TARGET}"
BINARIES = ("hogwatch.exe", "hogwatch-tui.exe") if WINDOWS else ("hogwatch", "hogwatch-tui")


def build():
    # Preserve the checked-in CRT and CFG options and remove local paths from panic locations.
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    paths = {ROOT: "hogwatch", cargo_home: "cargo", Path.home(): "home"}
    flags = [f"--remap-path-prefix={path}={label}" for path, label in paths.items()]
    config = f"target.{TARGET}.rustflags={json.dumps(flags, ensure_ascii=False)}"
    subprocess.run(["cargo", "--config", config, "build", "--workspace", "--release",
                    "--locked", "--target", TARGET], check=True)
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET]
    ))


def find_dumpbin():
    if tool := shutil.which("dumpbin.exe"):
        return tool
    installer = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer"
    root = subprocess.check_output([
        installer / "vswhere.exe", "-latest", "-products", "*", "-requires",
        "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath",
        "-utf8",
    ]).decode("utf8").strip()
    tools = Path(root) / "VC/Tools/MSVC"
    return max(tools.glob("*/bin/Hostx64/x64/dumpbin.exe"))


def verify_exe(path, dumpbin):
    report = subprocess.check_output(
        [dumpbin, "/nologo", "/headers", "/loadconfig", "/dependents", path],
        env={**os.environ, "VSLANG": "1033"},
    ).decode("ascii", errors="replace")
    if re.search(r"(?im)^\s*(?:vcruntime|msvcp|concrt|vcomp)\d.*\.dll\s*$", report):
        raise ValueError(f"{path.name} requires a Visual C++ runtime DLL")
    for pattern in (r"8664 machine \(x64\)", "Control Flow Guard", "CF instrumented",
                    r"\b0*[1-9A-F][0-9A-F]* Guard CF function table",
                    r"\b0*[1-9A-F][0-9A-F]* Guard CF function count"):
        if not re.search(pattern, report, re.IGNORECASE):
            raise ValueError(f"{path.name} missing {pattern}")
    data = path.read_bytes()
    if b'level="asInvoker" uiAccess="false"' not in data:
        raise ValueError(f"{path.name} missing asInvoker manifest")
    for value in ("FileVersion", "ProductVersion", VERSION, path.name):
        if (value + "\0").encode("utf-16-le") not in data:
            raise ValueError(f"{path.name} missing version resource value {value}")
    print(f"Verified {path.name} ({len(data):,} bytes)")


FONTS = {
    "Hack-Regular.ttf": ("Hack-Regular.txt", "Source Foundry Authors and Bitstream, Inc."),
    "NotoEmoji-Regular.ttf": ("OFL.txt", "Copyright 2013 Google Inc. All Rights Reserved."),
    "Ubuntu-Light.ttf": ("UFL.txt", "Copyright 2011 Canonical Ltd."),
    "emoji-icon-font.ttf": ("emoji-icon-font-mit-license.txt", "Copyright (c) 2014 John Slegers"),
}


def notices(packages):
    """Take notices from the exact crates used to build this target, including build tools."""
    packages = [p for p in packages if p["source"]]
    fonts, = [p for p in packages if p["name"] == "epaint_default_fonts"]
    folder = Path(fonts["manifest_path"]).parent / "fonts"
    if {p.name for p in folder.glob("*.ttf")} != FONTS.keys():
        raise ValueError("Review the changed embedded font inventory")
    parts = [f"Embedded fonts from epaint_default_fonts {fonts['version']}"]
    for name, (license_file, copyright_line) in FONTS.items():
        text = (folder / license_file).read_text("utf8").strip()
        if not text:
            raise ValueError(f"Missing font license for {name}")
        parts.extend([f"{name} — {copyright_line}", text])

    parts.append(f"Cargo packages for {TARGET} (including build dependencies)")
    by_text = {}
    for pkg in sorted(packages, key=lambda p: (p["name"], p["version"])):
        name = f"{pkg['name']} {pkg['version']}"
        parts.append(f"{name}   {pkg['license']}")
        folder = Path(pkg["manifest_path"]).parent
        for file in sorted(folder.iterdir()):
            if file.is_file() and re.match(r"^(licen[cs]e|notice|copying|copyright|unlicense)", file.name, re.I):
                text = file.read_text("utf8").strip()
                by_text.setdefault(text, []).append(name)
    # Some packages publish their SPDX declaration without a standalone license file.
    for text, owners in by_text.items():
        if text.startswith("Boost Software License"):
            owners.extend(p["name"] for p in packages if p["name"] == "clipboard-win")
        if text.startswith("Apache License") and "Version 2.0" in text[:150]:
            owners.append("Other packages offering Apache-2.0 above")
        parts.extend([", ".join(owners), text])
    return "\n\n".join(parts) + "\n"


def verify_closed_pipe(binary, *args):
    # Close the reader before spawning to avoid a race with short commands like "head".
    reader, writer = os.pipe()
    os.close(reader)
    with os.fdopen(writer, "wb", buffering=0) as output:
        subprocess.run([binary, *args], stdout=output, stderr=subprocess.PIPE,
                       timeout=30, check=True)


def verify_display_report(binary):
    # A runner may have no display. Avoid printing device names or geometry.
    frames = subprocess.check_output(
        [binary, "--displays", "--monitor", "primary", "--placement", "fill",
         "--jsonl", "2", "--interval", "0.5"], timeout=30
    ).splitlines()
    if len(frames) != 2:
        raise ValueError("Expected two display snapshots")
    for seq, line in enumerate(frames, 1):
        frame = json.loads(line)
        if (frame["schema"] != "hogwatch.displays.v1" or frame["seq"] != seq
                or not isinstance(frame["displays"], list) or not frame["backend"]):
            raise ValueError("Unexpected display report")
        seen, screens = set(), set()
        for display in frame["displays"]:
            number = display["number"]
            if number < 1 or number in seen or any(
                    key in display for key in ("serial", "edid", "path", "device_path")):
                raise ValueError("Invalid display identity")
            seen.add(number)
            if display["refresh_hz"] is not None and display["refresh_hz"] <= 0:
                raise ValueError("Invalid display rate")
            if display["active"] and display["bounds"]:
                screens.add(number)
        for view in ("dashboard", "room"):
            plan = frame["placement"][view]
            if screens:
                if (not plan or plan["display"] not in screens or plan["position"] != "fill"
                        or min(plan["outer"]["width"], plan["outer"]["height"]) < 1):
                    raise ValueError("Invalid window placement")
            elif plan is not None:
                raise ValueError("Placement without desktop geometry")


def verify_hardware(binary):
    # The headless path must also work on a VM with no DIMMs, GPU or SMART data.
    # Restrict diagnostics to field names. Do not print the inventory in CI.
    def check_fields(fields):
        if any(k in fields for k in ("serial", "serial_number", "edid", "uuid",
                                     "host", "hostname", "device_path", "path")):
            raise ValueError("Unexpected private hardware field")
        return fields

    data = json.loads(subprocess.check_output([binary, "--hardware"], timeout=45),
                      object_hook=check_fields)
    if (data["schema"] != "hogwatch.hardware.v1" or not data["cpu"]["architecture"]
            or not isinstance(data["board"], dict)
            or not all(isinstance(rows, list) for rows in (
                data["graphics"], data["memory"]["dimms"], data["memory"]["timings"],
                data["cpu"]["clocks_mhz"], data["storage"]["drives"]))):
        raise ValueError("Unexpected hardware inventory")


def verify_slots(slots, gpu_pct=20, vram_mib=2048):
    pair = (slots["cpu"], slots["gpu"])
    if (slots["combined"] != (None if None in pair else min(pair))
            or slots["gpu_pct"] != gpu_pct or slots["vram_mib"] != vram_mib):
        raise ValueError("Invalid combined slot estimate")


def verify_onboarding(release):
    # Exercise both programs without changing the build machine's clipboard.
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, LOCALAPPDATA=tmp, APPDATA=tmp, XDG_CONFIG_HOME=tmp)
        for name in BINARIES:
            def prompt(*flags):
                return subprocess.check_output(
                    [release / name, "copy-agent-prompt", "--print", *flags],
                    env=env, timeout=15
                ).decode("utf8")

            local, portable = prompt(), prompt("--portable")
            if (str(release / BINARIES[1]) not in local
                    or str(release) in portable or "hogwatch-tui" not in portable):
                raise ValueError("Incorrect worker executable in the onboarding prompt")
            for message in (local, portable):
                for step in ("--agent-guide", "--agents --with-queue --no-sensors --top 1",
                             "--queue claim TASK --id ID"):
                    if step not in message:
                        raise ValueError(f"Onboarding prompt is missing {step}")
            if (Path(tmp) / "hogwatch").exists():
                raise ValueError("Prompt generation modified a clean profile")


def verify_queue(release):
    # Both front ends must share the same queue. Never touch a developer's
    # actual tasks or depend on the CI machine having spare capacity.
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, LOCALAPPDATA=tmp, APPDATA=tmp, XDG_CONFIG_HOME=tmp)

        def invoke(index, *args, expected=0):
            result = subprocess.run([release / BINARIES[index], *args], env=env,
                                    capture_output=True, timeout=45)
            if result.returncode != expected:
                raise ValueError(f"Unexpected exit code for {args[0]} {args[1]}")
            return json.loads(result.stdout)

        status = invoke(1, "--queue", "status")
        if status["tasks"] or (Path(tmp) / "hogwatch").exists():
            raise ValueError("Queue status must be read-only on a clean profile")
        verify_slots(status["slots"])
        status = invoke(0, "--queue", "status", "--gpu-pct", "25", "--vram-mib", "4096")
        verify_slots(status["slots"], 25, 4096)
        invalid = subprocess.run([release / BINARIES[1], "--queue", "status", "--gpu-pct", "101"],
                                 env=env, capture_output=True, timeout=15)
        if invalid.returncode != 2 or invalid.stdout:
            raise ValueError("Invalid GPU percentage was accepted")
        job = invoke(0, "--queue", "add", "test-budget", "--cores", "0.5", "--memory-mib", "256",
                     "--gpu-pct", "25")
        duplicate = invoke(1, "--queue", "add", "test-budget", expected=5)
        status = invoke(1, "--queue", "status")
        if (status["schema"] != "hogwatch.queue.v1" or status["waiting"] != 1
                or status["tasks"][0]["demand"]["millicores"] != 500
                or duplicate["reason"] != "duplicate_task" or "lease" in status["tasks"][0]):
            raise ValueError("Invalid queue snapshot")
        agent = invoke(1, "--agents", "--with-queue", "--top", "1", "--no-sensors")
        verify_slots(agent["queue"]["slots"])
        if agent["queue"]["waiting"] != 1 or "test-budget" in json.dumps(agent):
            raise ValueError("Agent report must only include aggregate queue data")
        edited = invoke(1, "--queue", "edit", "test-budget", "--id", str(job["id"]),
                        "--name", "revised", "--cores", "0.25")
        stale = invoke(0, "--queue", "cancel", "revised", "--id", str(job["id"]), expected=5)
        stale_claim = invoke(1, "--queue", "claim", "revised", "--worker", "test-runner",
                             "--id", str(job["id"]), expected=5)
        row = invoke(0, "--queue", "status")["tasks"][0]
        if (row["task"] != "revised" or row["id"] != edited["id"] or row["id"] == job["id"]
                or row["demand"]["millicores"] != 250 or row["demand"]["memory_mib"] != 256
                or row["demand"]["gpu_pct"] != 25
                or row["state"] != "waiting" or stale_claim["reason"] != "claim_or_task_changed"
                or stale["reason"] != "claim_or_task_changed"):
            raise ValueError("Unsafe or incomplete task edit")
        invoke(1, "--queue", "delete", "revised", "--id", str(edited["id"]))
        if invoke(0, "--queue", "status")["tasks"]:
            raise ValueError("Canceled task is still pending")


def package(meta, output, repository):
    release = Path(meta["target_directory"]) / TARGET / "release"
    if WINDOWS:
        dumpbin = find_dumpbin()
        for name in BINARIES:
            verify_exe(release / name, dumpbin)
    for name in BINARIES:
        binary = (release / name).read_bytes()
        for path in (Path.home(), ROOT):
            if any(str(path).encode(enc) in binary for enc in ("utf8", "utf-16-le")):
                raise ValueError(f"{name} contains a local build path")
        version = subprocess.check_output([release / name, "--version"], timeout=15).decode().strip()
        if version != f"{Path(name).stem} {VERSION}":
            raise ValueError(f"Unexpected version for {name}: {version}")
    readme = Path("README.md").read_text("utf8").replace(
        'src="assets/hogwatch.png"', 'src="hogwatch.png"'
    )
    revision = os.environ.get("GITHUB_SHA", TAG)
    for path in ("packaging/", "docs/PUBLISHING.md", "AGENTS.md", "docs/ARCHITECTURE.md", "providers/windows/"):
        link = f"[`{path}`]({path})"
        replacement = f"`{path}`"
        if repository:
            replacement = link.replace(f"]({path})", f"](https://github.com/{repository}/tree/{revision}/{path})")
        readme = readme.replace(link, replacement)

    for name in BINARIES:
        verify_closed_pipe(release / name, "--bench", "1")
        verify_closed_pipe(release / name, "--list-themes")
        verify_closed_pipe(release / name, "--agents", "--help")
        verify_closed_pipe(release / name, "--agent-guide")
        verify_closed_pipe(release / name, "copy-agent-prompt", "--print")
        guide = subprocess.check_output([release / name, "--agent-guide"], timeout=15)
        if guide != Path("agents/AGENTS.md").read_bytes():
            raise ValueError(f"Worker guide out of date in {name}")
        verify_closed_pipe(release / name, "--queue", "--help")
        verify_closed_pipe(release / name, "--displays")
        verify_display_report(release / name)
        verify_closed_pipe(release / name, "--hardware")
        verify_hardware(release / name)
    verify_closed_pipe(release / BINARIES[1], "--sensors", "--jsonl", "1")
    verify_onboarding(release)
    verify_queue(release)

    # Smoke-test actual sampler output with an independent JSON parser. Never print telemetry.
    lines = subprocess.check_output([release / BINARIES[1], "--jsonl", "1"], timeout=45).splitlines()
    if not lines or any(json.loads(row)["seq"] != 1 for row in lines):
        raise ValueError("Expected one nonempty sampler frame")
    sensor_frame = json.loads(subprocess.check_output(
        [release / BINARIES[1], "--sensors", "--jsonl", "1"], timeout=20
    ))
    if sensor_frame["seq"] != 1 or not isinstance(sensor_frame["sensors"], list):
        raise ValueError("Expected one hardware frame, possibly with no exposed sensors")
    if sensor_frame["helper"] not in (
        {"offline", "connected", "empty", "busy", "unavailable", "invalid"}
        if WINDOWS else {"not_applicable"}
    ):
        raise ValueError("Unexpected sensor helper status")
    if sensor_frame["helper_board"] not in {
        "active", "retrying", "no_controller", "no_channels", "no_values", "read_error", "unknown"
    }:
        raise ValueError("Unexpected motherboard detection status")
    units = {"Cpu": "celsius", "Gpu": "celsius", "Board": "celsius", "Drive": "celsius",
             "Other": "celsius", "Fan": "rpm", "CpuPower": "watts", "GpuPower": "watts",
             "Psu": "watts", "Power": "watts"}
    for channel in sensor_frame["sensors"]:
        if channel["unit"] != units[channel["group"]]:
            raise ValueError("Sensor has incorrect units")
    agent_frame = json.loads(subprocess.check_output(
        [release / BINARIES[1], "--agents", "--top", "1", "--no-sensors", "--min-idle-cores", "0"],
        timeout=45,
    ))
    if (agent_frame["schema"] != "hogwatch.agents.v1"
            or agent_frame["hardware"]["status"] != "disabled"
            or agent_frame["check"]["state"] != "ready"
            or any(len(agent_frame[k]) > 1 for k in ("agents", "other", "alerts"))):
        raise ValueError("Invalid agent snapshot")
    for field in ("cmdline", "exe", "label", "title", "path", "image", "subtitle"):
        if f'"{field}":' in json.dumps(agent_frame):
            raise ValueError("Agent snapshot contains a private process field")
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        stage = Path(tmp) / NAME
        stage.mkdir()
        for name in BINARIES:
            shutil.copy2(release / name, stage / name)
        for name in ("LICENSE", "CHANGELOG.md", "agents/AGENTS.md", "themes/README.md", "themes/template.ini"):
            (stage / name).parent.mkdir(exist_ok=True)
            shutil.copyfile(name, stage / name)
        shutil.copyfile("assets/hogwatch.png", stage / "hogwatch.png")
        (stage / "README.md").write_text(readme, "utf8")
        notice = "THIRD-PARTY-NOTICES.txt"
        (stage / notice).write_text(notices(meta["packages"]), "utf8")
        files = sorted(p for p in stage.rglob("*") if p.is_file())
        if WINDOWS:
            archive = Path(tmp) / f"{NAME}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
                for file in files:
                    z.write(file, file.relative_to(stage))
            with zipfile.ZipFile(archive) as z:
                if z.testzip():
                    raise ValueError("Archive damaged")
                contents = z.read(notice)
                members = z.namelist()
        else:
            archive = Path(tmp) / f"{NAME}.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                for file in files:
                    info = tar.gettarinfo(file, arcname=file.relative_to(stage).as_posix())
                    info.uid = info.gid = 0
                    info.uname = info.gname = ""
                    info.mode = 0o755 if info.name in BINARIES else 0o644
                    with file.open("rb") as src:
                        tar.addfile(info, src)
            with tarfile.open(archive, "r:gz") as tar:
                contents = tar.extractfile(notice).read()
                members = tar.getnames()
        if any(font.encode() not in contents for font in FONTS):
            raise ValueError("Archive missing font notices")
        for link in re.findall(r"\]\(([^)]+)\)", readme):
            if not link.startswith(("https://", "#")) and link not in members:
                raise ValueError(f"Broken packaged README link: {link}")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        archive.replace(output / archive.name)
        (output / f"{archive.name}.sha256").write_text(f"{digest}  {archive.name}\n", "ascii")
        print(f"{digest}  {archive.name}")


if __name__ == "__main__":
    os.chdir(ROOT)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("dist/candidate"))
    parser.add_argument("--tag", default=TAG)
    args = parser.parse_args()
    if args.tag != TAG:
        parser.error(f"Expected tag {TAG}, got {args.tag}")
    package(build(), args.output, os.environ.get("GITHUB_REPOSITORY"))
