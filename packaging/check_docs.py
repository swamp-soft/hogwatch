"""Check local guide navigation, offline packaging and the Mac bundle metadata."""

import plistlib
import re
import tempfile
from pathlib import Path
from urllib.parse import unquote, urlsplit

import suite

ROOT = Path(__file__).resolve().parents[1]
LINK = re.compile(r"\[[^\]\n]+\]\(([^)\s]+)\)")
IMAGE = re.compile(r'<img[^>]+\bsrc="([^"]+)"')
FENCED = re.compile(r"^ *```[^\n]*\n.*?^ *```[ \t]*$", re.DOTALL | re.MULTILINE)


def ids(text):
    anchors = set(re.findall(r'<a id="([^"]+)">', text))
    for title in re.findall(r"^#{1,6} (.+)$", text, re.MULTILINE):
        anchors.add(re.sub(r"[^\w -]", "", title.lower()).replace(" ", "-"))
    return anchors


def check(path, text, *, offline=False):
    body = FENCED.sub("", text)
    if "```" in body:
        raise ValueError(f"Unclosed code fence in {path}")
    for target in LINK.findall(body) + IMAGE.findall(body):
        if target.startswith("https://"):
            continue
        url = urlsplit(target)
        if url.scheme or url.netloc or url.query or (offline and url.path):
            raise ValueError(f"Unexpected link in {path.name}: {target}")
        local = (path.parent / unquote(url.path)).resolve() if url.path else path
        if not local.is_relative_to(ROOT) or not local.exists():
            raise ValueError(f"Missing link in {path.name}: {target}")
        if url.fragment:
            page = text if path == local else local.read_text("utf8")
            if unquote(url.fragment) not in ids(FENCED.sub("", page)):
                raise ValueError(f"Missing anchor in {path.name}: {target}")


def check_notices(root):
    from crate_notices import sections

    crate = {
        "name": "block2",
        "version": "0.5.1",
        "license": "MIT",
        "manifest_path": root / "Cargo.toml",
    }
    output = sections([crate, dict(crate, name="hexf-parse", license="CC0-1.0")])
    assert any("MIT License" in item for item in output)
    assert any("CC0 1.0 Universal" in item for item in output)
    try:
        sections([dict(crate, version="0.0.0")])
    except ValueError as error:
        assert "missing license" in str(error)
    else:
        raise AssertionError("Unreviewed package accepted")


def main():
    hogwatch = (ROOT / "engine").is_dir()
    if hogwatch:
        from release import GUIDES

        name, executable = "Hogwatch", "hogwatch"
    else:
        from package import GUIDES

        name, executable = "Pirogue", "pirogue"
    docs = [ROOT / "README.md", ROOT / "themes/README.md", ROOT / "AGENTS.md"]
    docs.extend(sorted((ROOT / "docs").glob("*.md")))
    for path in docs:
        check(path, path.read_text("utf8"))
    offline = suite.offline_readme(ROOT, GUIDES)
    check(ROOT / "README.md", offline, offline=True)
    if any(
        (ROOT / guide).read_text("utf8").splitlines()[0] not in offline
        for guide in GUIDES
    ):
        raise ValueError("Guide missing from the offline manual")
    info = suite.mac_info(name, "1.2.3", executable, "12.0")
    assert plistlib.loads(plistlib.dumps(info))["CFBundleExecutable"] == executable
    with tempfile.TemporaryDirectory() as private:
        work = Path(private)
        check_notices(work)
        content = work / "stage"
        content.mkdir()
        (content / "README.md").write_bytes(offline.encode("utf8"))
        suite.zip_tree(content, work / "example.zip")
    print(
        f"{name}: checked {len(docs)} guides, offline links, bundle metadata and archive inventory"
    )


if __name__ == "__main__":
    main()
