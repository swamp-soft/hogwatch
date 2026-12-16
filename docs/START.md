# Start with Hogwatch

[Home](../README.md) · [Mac](#mac) · [Windows](#windows) · [Linux](#linux) · [Build from source](#build-from-source)

Each build gives you two programs. **`hogwatch`** opens the desktop. **`hogwatch-tui`** opens the terminal UI and prints reports for scripts. Keep them together.

## Choose a download

Open **Actions → CI** in the private repository. Select the successful `main` run for the revision you want. Scroll to **Artifacts**. Downloads expire after seven days. If a download has expired, use the [source build](#build-from-source).

| Machine | Artifact |
| --- | --- |
| Mac with Apple Silicon | `hogwatch-macOS-ARM64` |
| Intel Mac | `hogwatch-macOS-X64` |
| Windows x64 | `hogwatch-Windows-X64` |
| Linux x86-64 | `hogwatch-Linux-X64` |

Unzip the Actions download once. The inner archive starts with `hogwatch-v0.3.0-` and comes with a `.sha256` file. Run the commands below from the folder containing that pair. Compare the digest before extracting. A checksum detects corruption. Use a build from a source you trust.

## Mac

Check **Apple menu → About This Mac** for the chip. In Terminal, choose the matching archive. The example uses Apple Silicon. For Intel replace `aarch64` with `x86_64`.

```sh
archive=hogwatch-v0.3.0-aarch64-apple-darwin.zip
shasum -a 256 -c "$archive.sha256" && ditto -x -k "$archive" hogwatch-preview
```

Confirm the checksum printed **OK**. In Finder, drag **Hogwatch.app** from the extracted folder into **Applications** or **Applications** under your home folder. Put both apps together there for Pirogue to find Hogwatch. Keep the command-line tool inside its bundle.

These are private **ad hoc signed** test builds. They have no Developer ID signature or Apple notarization. If macOS blocks a download, use the [source build](#build-from-source). Keep system security settings enabled.

To try the bundle in this terminal, set `app` to the location you chose. For a per-user installation start with `app="$HOME/Applications/Hogwatch.app"`.

```sh
app="/Applications/Hogwatch.app"
codesign --verify --deep --strict "$app"
export PATH="$app/Contents/MacOS:$PATH"
hogwatch --version
hogwatch-tui --version
hogwatch-tui --agents --no-sensors --top 1
```

The PATH change lasts for this shell. Launch **Hogwatch** from Finder to try the desktop.

### First workflow on a Mac

1. Run `hogwatch-tui`. Open **F6** and compare CPU identity and memory with About This Mac. Hold **fn** if the function row controls media.
2. Check **F4** for thermal pressure, then **F5** for CPU and memory estimates. Missing GPU counters are expected.
3. Run `hogwatch-tui --displays` before choosing placement. Compare display geometry and pixel dimensions on a Retina screen.
4. In the desktop, open **Situation Room**, resize it to half a display, then try **OLED**.

## Windows

For a portable preview, use PowerShell in the download folder. Extract into an empty directory.

```powershell
$zip = 'hogwatch-v0.3.0-x86_64-pc-windows-msvc.zip'
$expected = (Get-Content -LiteralPath "$zip.sha256" -Raw).Split(' ')[0]
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash -ne $expected) { throw 'Digest mismatch' }
Expand-Archive -LiteralPath $zip -DestinationPath .\hogwatch-preview
Set-Location .\hogwatch-preview
.\hogwatch-tui.exe --version
.\hogwatch.exe
```

The standard archive works without drivers or elevation. For additional CPU, motherboard or fan readings, see [sensor setup](MONITORING.md#check-sensor-coverage) and the [optional Windows helper](../providers/windows/README.md).

## Linux

Use a glibc-based x86-64 distribution. The desktop needs OpenGL and X11 or Wayland. Use `hogwatch-tui` over SSH.

```sh
archive=hogwatch-v0.3.0-x86_64-unknown-linux-gnu.tar.gz
sha256sum -c "$archive.sha256" && mkdir hogwatch-preview && tar xzf "$archive" -C hogwatch-preview
cd hogwatch-preview
./hogwatch-tui --version
./hogwatch-tui --agents --no-sensors --top 1
```

From a graphical session, run `./hogwatch`. The Linux collector is read-only. In WSL, VMs and containers the host may hide processes or sensors.

## Build from source

Use a current stable Rust toolchain with Cargo (Rust 1.88 or newer). Start at the repository root with the checked-in lockfile.

| System | Build tools |
| --- | --- |
| macOS | Xcode Command Line Tools and a native Rust toolchain |
| Windows | Visual Studio x64 C++ build tools, Windows SDK and Rust MSVC |
| Linux | C compiler, linker and `pkg-config` |

```sh
cargo test --locked --workspace
cargo build --locked --release --workspace
```

Launch `./target/release/hogwatch` on Mac or Linux, or `.\target\release\hogwatch.exe` on Windows. Replace `hogwatch` with `hogwatch-tui` for the command-line program.

To build the native archive locally with Python 3.10 or newer, run `python3 packaging/release.py --output dist/candidate`. On Windows use `py -3` in place of `python3`. The packaging check runs both programs and writes the archive with its digest.
