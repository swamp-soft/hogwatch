# AGENTS.md — Contributor & AI Coding Agent Onboarding

Welcome to `hogwatch`! This file gives human contributors and AI coding agents everything needed to understand the architecture, respect every safety and performance invariant, make clean changes, and verify them before submitting.

**Running jobs with Hogwatch?** Run `hogwatch copy-agent-prompt` for a message to paste into an agent session. Read the [worker guide](agents/AGENTS.md) or run `hogwatch-tui --agent-guide`. It covers readiness checks, task revisions, leases and recovery. The remainder of this file covers contributing to the Hogwatch source tree.

## 1. Project Mission & Non-Goals

`hogwatch` monitors processes, AI agents and hardware on Windows x64, Linux x86-64 and macOS (Apple Silicon and Intel). Each platform archive contains **two native Rust binaries** sharing one engine. The optional Windows sensor helper has a separate [build and test guide](providers/windows/README.md).

- **`hogwatch`** in `app/` uses `eframe`, `egui` and `glow` for the OpenGL desktop. Windows reuses a dashboard and a Situation Room independently. Use `--room` for the second display. Reserve `--new-window` for an explicit extra copy.
- **`hogwatch-tui`** in `tui/` provides a TrueColor terminal UI and synchronous CLI without a TUI framework. Use `--bench 30` to measure local sampling cost and memory usage. Use `--agents` for a bounded report without command lines or paths.

**Explicit Non-Goals:**
- Do **not** add async runtimes (`tokio`), TUI frameworks (`ratatui`/`crossterm`), or Apache Arrow/Parquet crates to this workspace. Columnar Parquet recording/analysis belongs in a separate companion tool fed by `hogwatch-tui --jsonl`.
- Do **not** hide or weaken termination confirmations, PID-reuse verification, or OS-process shielding.

---

## 2. Repository Map

```text
hogwatch/
├── core/                  # `hogwatch-core` — #![forbid(unsafe_code)], 0 deps, OS-free
│   └── src/
│       ├── types.rs       # RawProcess, OwnerKind, AgentKind, Role, ToolKind, Flag, FlagCode
│       ├── classify.rs    # Process classification, agent attribution, game/app grouping, anti-spoofing
│       ├── flags.rs       # Static (birth-time) & dynamic (per-tick) anomaly & security rules
│       └── lib.rs
├── engine/                # `hogwatch-engine` — platform collectors & shared domain logic
│   └── src/
│       ├── sys/           # Single-syscall NtQuerySystemInformation, PDH/DXGI GPU, IsHungAppWindow, details/kill
│       ├── linux/         # Linux procfs collectors and read-only process support
│       ├── macos/         # macOS read-only libproc, Mach CPU and memory collectors
│       ├── sensors/       # Read-only temperature, RPM and watt providers and channel history
│       ├── iostats/       # Network, disk, latency probe, TCP and Wi-Fi counters per platform (F8)
│       ├── memory/        # System memory detail: cache, kernel, commit, swap, GPU memory, paging rates
│       ├── demo.rs        # Invented data for README screenshots (--qa-demo)
│       ├── dashboard.rs   # Shared tiles, availability, pins, aliases and local RPM warnings
│       ├── displays/      # Read-only display inventory, model labels, placement and --displays JSON
│       ├── report.rs      # Bounded agent JSON reports and readiness checks (--agents)
│       ├── sampler.rs     # Rolling 10-min checkpoint ring, StrPool interning, Frame assembly
│       ├── kill.rs        # Leaf-first kill planner, cross-group & orphan warnings, async worker
│       ├── theme.rs       # Shared Theme, 9 curated presets, OLED serpentine pixel-shift, custom .ini loader
│       ├── settings.rs    # Atomic %LOCALAPPDATA%\hogwatch\settings.ini persistence
│       ├── export.rs      # RFC-8259 pure-ASCII NDJSON streaming (--jsonl)
│       ├── bench.rs       # Headless latency & RSS benchmark (--bench)
│       └── fmt.rs         # Formatting, case-insensitive ASCII search, Explorer open
├── app/                   # `hogwatch` — OpenGL desktop GUI (egui/eframe)
│   └── src/
│       ├── main.rs        # CLI flags, single-instance Win32 mutex/activation, eframe bootstrap
│       ├── placement.rs   # One-shot placement of this app's own window
│       └── ui/
│           ├── app.rs     # Main UI, OLED pixel-shift margins, keyboard nav, cached rows, modals
│           ├── configure.rs, sensors.rs  # Dashboard settings, sensor summary, inspector and history
│           ├── displays.rs # F3 display map and launch preferences
│           ├── room/      # Situation Room geometry, monitoring panels and confirmed actions
│           ├── theme.rs   # Dynamic GuiPalette bridge + egui Visuals + system font loader
│           ├── title.rs   # Dashboard, hardware and Situation Room toolbars
│           ├── chrome.rs  # Window controls and hit testing (also used by Pirogue)
│           ├── widgets.rs # Custom sparklines, per-core bars, meters, chips, app icon
│           └── qa.rs      # Native window PNG screenshot harness (--qa-shot)
├── tui/                   # `hogwatch-tui` — Console TrueColor TUI & synchronous CLI
│   └── src/
│       ├── main.rs        # CLI flags, interactive loop, --tui-shot capture
│       ├── canvas.rs      # Double-buffered cell grid, Braille sparklines, DEC sync ANSI diff, cell sanitizer
│       ├── app.rs         # Layout, OLED cell shift, keyboard/mouse handling, modals
│       ├── configure.rs, sensors.rs  # Keyboard dashboard settings and hardware view
│       ├── displays.rs    # F3 read-only display snapshot
│       ├── term.rs        # Shared terminal input vocabulary & platform dispatch
│       ├── term_windows.rs # Raw Win32 console I/O, mouse, AltGr, panic/Ctrl-C restore
│       └── term_linux.rs  # Unix terminal input, output and restore (Linux & macOS)
├── web/                   # The desktop running in a browser with invented data, for tools.swampsoft.com
├── providers/windows/     # Optional .NET 10 sensor helper, built and tested separately
├── themes/                # Custom theme template (`template.ini`) and theme guide (`README.md`)
├── docs/                  # `ARCHITECTURE.md`, `PUBLISHING.md`
├── packaging/             # Scoop, Winget, Chocolatey, and Microsoft Store MSIX manifests
└── .github/workflows/     # `ci.yml` (Win/macOS/Linux + MSRV 1.95) and `release.yml`
```

---

## 3. Hard Engineering Invariants (Read Before Editing)

1. **`hogwatch-core` stays pure, safe, and portable.**
   - `#![forbid(unsafe_code)]`, zero `[dependencies]`, zero I/O, zero clocks, zero `std::env`.
   - Every change to `core/` must compile and pass tests on Windows, Linux, and macOS (MSRV Rust 1.95, Edition 2024).
2. **Every `unsafe` block requires a `// SAFETY:` proof.**
   - Kernel buffers from `NtQuerySystemInformation` must verify alignment and byte bounds against the kernel-returned length before dereferencing (`utf16_within`, `utf16z_within`, compile-time layout assertions).
3. **PID-reuse safety & anti-spoofing are sacred.**
   - Every kill target is keyed by `(pid, create_time)` and verified via `GetProcessTimes` on the open handle immediately prior to `TerminateProcess`.
   - Core Windows system/launcher image names (`svchost.exe`, `csrss.exe`, `explorer.exe`, `WindowsTerminal.exe`, etc.) are **only** shielded when verified inside trusted non-writable Windows / Defender / WindowsApps install roots (using anchored `GetSystemWindowsDirectoryW` + DOS device paths, never blindly trusting user-set `%WINDIR%` or writable subfolders like `C:\Windows\Temp`).
4. **Shared single source of truth for themes.**
   - Keep Hogwatch defaults in `engine/src/theme.rs` and the seven shared presets, `.ini` parser and shift calculations in `engine/src/theme/suite.rs`. Pirogue pins the common module for independent offline builds.
   - Never hardcode hex palette literals inside `app/src/ui/app.rs` or `tui/src/app.rs` — always read from `theme::*()` (GUI) or `self.theme.*` (TUI).
   - Keep `oled` pure `#000000` on outer surfaces with invariant `2r` px (GUI) / `2×1` cell (TUI) margins so OLED shifting never causes layout reflow or jitter.
   - Keep `daylight` at readable WCAG AA+ contrast for text, borders, pills, and sparklines.
5. **TUI 1-column cell hygiene.**
   - Every untrusted string (process name, window title, cmdline, exe path, cwd) rendered to `Canvas` must pass through `sanitize_cell_char` so wide CJK/emoji, combining marks, control codes, or bidi overrides can never corrupt the diff buffer or spoof UI chrome.
6. **Zero private data in the repo.**
   - Never commit personal usernames, emails, hostnames, real local paths, or real conversation UUIDs in code, tests, docs, or screenshots.

---

## 4. Common Extension Recipes

### Adding a New Suspicion / Anomaly Rule
1. Add the variant to `FlagCode` in [`core/src/types.rs`](core/src/types.rs).
2. Decide whether it depends only on immutable birth facts (`static_process_flags` — runs once per process lifetime) or live metrics (`dynamic_process_flags` — must do zero heap allocations unless it fires) in [`core/src/flags.rs`](core/src/flags.rs).
3. Add a short uppercase badge label in `fmt::code_name` ([`engine/src/fmt.rs`](engine/src/fmt.rs)).
4. Add focused unit tests in `core/src/flags.rs` covering both trigger and non-trigger (false-positive) cases.

### Adding a New AI Agent Detector
1. Add the variant to `AgentKind` in [`core/src/types.rs`](core/src/types.rs) and add detection rules in [`core/src/classify.rs`](core/src/classify.rs).
2. Add its display name in `sampler::agent_name` ([`engine/src/sampler.rs`](engine/src/sampler.rs)) and short chip tags in `app/src/ui/app.rs` and `tui/src/app.rs`.
3. Add its color token to `Theme` (all 9 presets + `.ini` parser/exporter) in [`engine/src/theme.rs`](engine/src/theme.rs) and `GuiPalette` in [`app/src/ui/theme.rs`](app/src/ui/theme.rs).
4. Add classification unit tests in `core/src/classify.rs`.

### Adding or Tuning a Theme
1. Hog lives in [`engine/src/theme.rs`](engine/src/theme.rs). Common themes live in [`engine/src/theme/suite.rs`](engine/src/theme/suite.rs). When both checkouts are available, run `python3 tools/sync_themes.py ../hogwatch --check` from Pirogue to compare the shared files.
2. Users don't need to recompile to add themes — point them to [`themes/README.md`](themes/README.md) and `hogwatch-tui --export-theme <base> <file.ini>`.
3. Always verify new built-in themes visually using both `--qa-shot` (GUI) and `--tui-shot` (TUI) across dark, OLED, and light modes.

---

## 5. Verification Checklist (Run Before Opening a PR)

`--qa-shot` opens a real native window even when it does not request focus. Use an isolated graphical session such as Xvfb for capture batches. Keep every capture under ignored `target/`. Use `--displays` for nonvisual placement checks. Never move or close another application window during review.

```powershell
# 1. Formatting & strict lints (zero warnings)
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings

# 2. Full workspace tests (core + engine + tui + app)
cargo test --locked --workspace
# Windows desktop, also check native drag, resize and Snap hit targets
cargo test --locked --bin hogwatch hidden_frame_routes_native_hits -- --ignored

# 3. Release build + quick performance sanity check
cargo build --locked --release --workspace
.\target\release\hogwatch-tui.exe --bench 5

# 4. Visual / layout verification across themes (does not steal focus)
.\target\release\hogwatch.exe --theme oled --qa-shot target\oled.png --qa-size 1240x820
.\target\release\hogwatch.exe --theme daylight --qa-shot target\daylight.png --qa-size 1240x820
.\target\release\hogwatch-tui.exe --theme oled --tui-shot target\tui-oled.txt --tui-size 132x38
.\target\release\hogwatch.exe --room --qa-shot target\room.png --qa-size 1920x1080
.\target\release\hogwatch.exe --room --qa-panel fans --qa-shot target\fans.png --qa-size 720x520
.\target\release\hogwatch-tui.exe --displays --placement left
.\target\release\hogwatch-tui.exe --display-view --tui-shot target\displays.txt --tui-size 80x24
.\target\release\hogwatch-tui.exe --agents --no-sensors --top 1
.\target\release\hogwatch-tui.exe --sensors --jsonl 1
```

README screenshots live in `docs/images/` and show invented data only. `--qa-demo` with `--qa-shot` replaces every reading, setting and device name with the data in [`engine/src/demo.rs`](engine/src/demo.rs). It never starts a collector. `hogwatch-tui --tui-shot FILE --qa-demo` does the same for the terminal. Retake them after a visible change to the dashboard or the Situation Room, then compress the PNGs:

```powershell
.\target\release\hogwatch.exe --dashboard --qa-demo --qa-shot target\dashboard.png --qa-size 1440x960
.\target\release\hogwatch.exe --room --qa-demo --qa-shot target\room.png --qa-size 1600x900
```

In an isolated session, capture `--display-settings` at 1240×820 and 720×520. To review another layout, add `--qa-displays FILE` with a single UTF-8 `--displays` report and `--qa-shot`. The harness labels recorded data and never places a window from file coordinates. On Windows, `cargo test --locked -p hogwatch hidden_window_matches_monitor_plans -- --ignored` checks native bounds without showing a window.

Inspect screenshots and TUI captures directly before shipping UI changes, and remove temporary capture files before committing.

For the Situation Room, also check a vertical split at 1280×1440 and 853×960, a horizontal split at 2560×720 and a full 3840×2160 display. Store private review evidence under the ignored `target/` directory.

On Linux run the same Cargo checks and use `./target/release/hogwatch-tui` for headless checks over SSH. Run `--qa-shot` only in a graphical session. A VM may return an empty `sensors` array. Check that `--configure` explains unavailable sources. Linux process management remains read-only.

On Apple Silicon and Intel macOS run the full workspace checks. Use `python3 packaging/release.py` to verify the app bundle, including its embedded CLI. Check `--sensors --jsonl 1` for thermal state. Verify `--displays` distinguishes desktop points from signal pixels. Process control stays read-only.
