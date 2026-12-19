# Start with Hogwatch

[Home](../README.md) · [Mac](#mac) · [Windows](#windows) · [Linux](#linux) · [Build from source](#build-from-source) · [Upgrade](#upgrade-and-troubleshoot)

Each build gives you two programs. **`hogwatch`** opens the desktop. **`hogwatch-tui`** opens the terminal UI and prints reports for scripts. Keep them together.

## Choose a download

Open **[GitHub Releases](https://github.com/swamp-soft/hogwatch/releases)** and select the release you want. Download the archive for your machine along with its matching `.sha256` file.

| Machine | Archive |
| --- | --- |
| Mac with Apple Silicon | `hogwatch-v0.3.0-aarch64-apple-darwin.zip` |
| Intel Mac | `hogwatch-v0.3.0-x86_64-apple-darwin.zip` |
| Windows x64 | `hogwatch-v0.3.0-x86_64-pc-windows-msvc.zip` |
| Linux x86-64 | `hogwatch-v0.3.0-x86_64-unknown-linux-gnu.tar.gz` |

Keep the archive and its `.sha256` file in the same folder, then run the commands below for your platform. Compare the digest before extracting. A checksum detects corruption; use a build from a source you trust or compile from the [source build](#build-from-source).

## Mac

Check **Apple menu → About This Mac** for the chip. In Terminal, choose the matching archive. The example uses Apple Silicon. For Intel replace `aarch64` with `x86_64`.

```sh
archive=hogwatch-v0.3.0-aarch64-apple-darwin.zip
shasum -a 256 -c "$archive.sha256" && ditto -x -k "$archive" hogwatch-preview
```

Confirm the checksum printed **OK**. In Finder, drag **Hogwatch.app** from the extracted folder into **Applications** or **Applications** under your home folder. Keep the command-line tool inside its bundle. If you also use Pirogue, put both apps together so it can find Hogwatch.

Mac release archives are **ad hoc signed** without a Developer ID signature or Apple notarization, so macOS blocks the first launch of a downloaded copy. Once the checksum matches:

1. Open **Hogwatch** from Finder and dismiss the warning.
2. Go to **System Settings → Privacy & Security** and choose **Open Anyway** beside the message about Hogwatch. The button stays for about an hour after the blocked launch.
3. Confirm with your password.

This allows Hogwatch only. Leave Gatekeeper on for everything else. To avoid the step, use the [source build](#build-from-source).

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

With [Scoop](https://scoop.sh), one command installs both programs and checks the download:

```powershell
scoop install https://raw.githubusercontent.com/swamp-soft/hogwatch/main/packaging/scoop/hogwatch.json
```

For a portable installation, use PowerShell in the download folder. Extract into an empty directory. Windows release archives are unsigned, so SmartScreen may prompt on first run; if you prefer, use the [source build](#build-from-source).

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

Use a current stable Rust toolchain with Cargo (Rust 1.95 or newer). Start at the repository root with the checked-in lockfile.

| System | Build tools |
| --- | --- |
| macOS | Xcode Command Line Tools and a native Rust toolchain |
| Windows | Visual Studio x64 C++ build tools, Windows SDK and Rust MSVC |
| Linux | C compiler, linker, `pkg-config`, and OpenGL, X11, and Wayland development packages |

```sh
cargo test --locked --workspace
cargo build --locked --release --workspace
```

Launch `./target/release/hogwatch` on Mac or Linux, or `.\target\release\hogwatch.exe` on Windows. Replace `hogwatch` with `hogwatch-tui` for the command-line program.

To build the native archive locally with Python 3.10 or newer, run `python3 packaging/release.py --output dist/candidate`. On Windows use `py -3` in place of `python3`. The packaging check runs both programs and writes the archive with its digest.

## Upgrade and troubleshoot

Replace `hogwatch` and `hogwatch-tui` together after verifying the new archive's `.sha256` file. Settings are stored separately under `%LOCALAPPDATA%\hogwatch` or `$XDG_CONFIG_HOME/hogwatch`; back them up before a major upgrade. Rebuild the optional Windows helper and both Rust clients together after a helper update. An `invalid` helper status means the pair is malformed or incompatible, not that a sensor is zero.

- **Digest mismatch:** Download the archive and `.sha256` file again from the same release. Do not extract a mismatched archive.
- **SmartScreen or Gatekeeper:** Use the platform steps above, or compile from source. Do not disable system-wide protection.
- **Missing sensors:** Open **F4 → Sources** and check [sensor coverage](MONITORING.md#check-sensor-coverage). The optional helper must run elevated under the same Windows account and session, with .NET 10 and PawnIO where required. If setup reports `No verified reply`, or the helper is busy or unavailable, check for a conflicting process owning the predictable pipe name, close it and retry the paired flow. `unavailable` can also mean the server identity or paired-path check failed. See the [helper guide](../providers/windows/README.md).
- **Process actions unavailable:** Linux and macOS are intentionally read-only. See the [reference](REFERENCE.md) for platform differences and exit codes.
