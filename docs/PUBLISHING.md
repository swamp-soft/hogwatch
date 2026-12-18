# Publishing & Distribution Guide

## 1. GitHub builds and releases

Every push to `main` builds verified CI artifacts for all four targets, and pushing a `v*` tag publishes a public GitHub Release. Each release asset is a platform archive paired with a `.sha256` file. The build script runs with Python 3.10+ and the native Rust toolchain. Run `python packaging/release.py` on each platform to create the same layout under `dist/candidate/`. Use `--tag v0.3.0` to enforce version parity. Windows requires the MSVC tools and Windows SDK.

- Windows x64 produces `hogwatch-vX.Y.Z-x86_64-pc-windows-msvc.zip`. The script checks imports, CFG instrumentation and function table, manifest and version resources, and local build paths.
- Linux x86-64 produces `hogwatch-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz`. The archive preserves executable permissions and omits local owner names.
- macOS Apple Silicon (`aarch64-apple-darwin`) and Intel (`x86_64-apple-darwin`) runners each produce a `.zip` containing `Hogwatch.app` with its embedded CLI in `Contents/MacOS`. The archive check verifies Mach-O architecture, ad hoc signatures, extracted versions and executable modes.
- All packages include `LICENSE-MIT`, `LICENSE-APACHE`, the four font licenses copied from the locked `epaint_default_fonts` crate, and a target-specific dependency inventory (`THIRD-PARTY-NOTICES.txt`) with bundled license texts. Review license changes before updating the lockfile. User guides are linked inside the packaged README so they remain available offline.

Before tagging, check the version in `Cargo.toml`, `CHANGELOG.md` and the distribution templates. Validate the actual ZIP on a clean Windows installation without a VC redistributable, test the Linux tarball on a desktop and over SSH, verify the macOS archives, and review the dependency inventory. Windows builds are unsigned, and macOS app bundles carry ad hoc integrity signatures without Apple notarization.

Only push a version tag when ready to publish. The [release workflow](../.github/workflows/release.yml) requires all four native builds and verified SHA-256 checksums before creating a GitHub release. A branch push never creates a release.

### Font parser maintenance

Reviewed 2026-12-18 for 0.3.0. [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html) marks `ttf-parser 0.25.1` unmaintained. It comes through `eframe → egui → epaint → ab_glyph → owned_ttf_parser`. The advisory is informational and has no patched version. `eframe` 0.35 needs Rust 1.92, so retain the locked stack while evaluating an upstream migration compatible with Rust 1.88. The GUI uses bundled and local system fonts. Review by 2027-01-14 or before the release after 0.3.0, whichever comes first. Use `cargo tree --locked -i ttf-parser` and review current dependency advisories. CI tracks this temporary exception in [`deny.toml`](../deny.toml) with the same review deadline.

## 2. Scoop

Template: [`packaging/scoop/hogwatch.json`](../packaging/scoop/hogwatch.json)

1. After each release, update the version, the download URL and the SHA-256, then merge to `main`.
2. Users install straight from the manifest, and `scoop update hogwatch` follows it:

```powershell
scoop install https://raw.githubusercontent.com/swamp-soft/hogwatch/main/packaging/scoop/hogwatch.json
```

3. A shorter `scoop install hogwatch` needs a bucket, such as a PR to `ScoopInstaller/Extras`.

## 3. Windows Package Manager (Winget)

Templates (multi-file manifest format accepted by `winget-pkgs`):
- [`packaging/winget/hogwatch.hogwatch.yaml`](../packaging/winget/hogwatch.hogwatch.yaml)
- [`packaging/winget/hogwatch.hogwatch.locale.en-US.yaml`](../packaging/winget/hogwatch.hogwatch.locale.en-US.yaml)
- [`packaging/winget/hogwatch.hogwatch.installer.yaml`](../packaging/winget/hogwatch.hogwatch.installer.yaml)

1. Update the version, the download URL and the SHA-256, then run `winget validate --manifest packaging\winget`.
2. Submit the three files under `manifests/h/hogwatch/hogwatch/<version>/` in `microsoft/winget-pkgs` (or via `wingetcreate submit`).
3. Users install with:

```powershell
winget install hogwatch.hogwatch
```

## 4. Chocolatey

Templates: [`packaging/chocolatey/hogwatch.nuspec`](../packaging/chocolatey/hogwatch.nuspec) and [`tools/chocolateyinstall.ps1`](../packaging/chocolatey/tools/chocolateyinstall.ps1)

1. Update the version in `hogwatch.nuspec`, and the download URL and SHA-256 in `tools/chocolateyinstall.ps1`.
2. Pack and test locally:

```powershell
cd packaging\chocolatey
choco pack
choco install hogwatch --source . -y
```

3. Push to the Chocolatey Community Repository (`choco push hogwatch.0.3.0.nupkg --source https://push.chocolatey.org/`).

### Rebuilding the logo

The original vector artwork lives in [assets](../assets). The small version is
designed for 16–24 pixel icons. Normal builds include the pre-rendered PNG and
the multi-size Windows icon. After changing either SVG, use `resvg` 0.45.1 and
run `python3 packaging/icons.py`. Add `--check` to verify the generated files
without changing them. The Windows executables, desktop headers and Store
template use the same artwork.

## 5. Microsoft Store (Win32 Desktop Bridge MSIX)

Template: [`packaging/msix/AppxManifest.xml`](../packaging/msix/AppxManifest.xml)

Because `hogwatch` inspects and optionally terminates arbitrary user processes (`NtQuerySystemInformation`, `OpenProcess`, PDH GPU counters), it cannot run inside an AppContainer sandbox and must declare the restricted capability `rescap:runFullTrust`.

1. Register a developer account in Microsoft Partner Center and reserve the app name `hogwatch`.
2. Replace `<PACKAGE_IDENTITY_NAME_FROM_PARTNER_CENTER>`, `<PUBLISHER_CN_FROM_PARTNER_CENTER>`, and `<PUBLISHER_DISPLAY_NAME_FROM_PARTNER_CENTER>` in `AppxManifest.xml` with the exact values assigned in Partner Center, and use the included [Hogwatch icons](../packaging/msix/Assets).
3. Stage `hogwatch.exe`, `hogwatch-tui.exe`, `AppxManifest.xml`, `THIRD-PARTY-NOTICES.txt`, and `Assets\` into a folder, pack the `.msix`, and validate it with the Windows App Certification Kit (`appcert`) before uploading:

```powershell
makeappx pack /d stage-msix /p hogwatch-0.3.0-x64.msix
```

4. Upload the `.msix` to Partner Center with a brief `runFullTrust` justification: *"Native system process, memory, and GPU monitor requiring Win32 process enumeration, PDH GPU counters, and user-confirmed process termination."*
5. Microsoft Store automatically signs approved MSIX packages with a trusted Store certificate.
