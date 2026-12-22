# Changelog

All notable changes to `hogwatch` are documented in this file.

## [Unreleased]

- Updated the Windows, macOS and X11 libraries.
- Updated the interface library (egui 0.38). Text now goes through a maintained font engine, which replaces the unmaintained `ttf-parser`. Building from source needs Rust 1.95.
- Switching Windows or macOS between light and dark no longer changes the colors of tabs and text boxes while Hogwatch is open.
- Added a browser demo in `web/`, the real desktop showing invented data.
- The Windows `.sha256` file now has Unix line endings, so every version of `sha256sum -c` can read it.
- On Linux and macOS a program that shares a Windows system name, such as `wt` or Wine's `services.exe`, no longer raises a critical alert.
- On Linux an argument with spaces in it stays one argument. A prompt that mentions `--type=renderer` no longer hides a Claude Code session among ordinary programs.
- On Linux a program whose file was deleted or replaced by an update while it runs keeps its role. A Claude Code session that outlived its release was no longer listed as an agent.
- On Linux and macOS a process that turns into another program, as a start script does when it ends in `exec`, is read again. An agent started that way could stay listed as a shell.
- On Linux and macOS a program named like a Windows system process, such as a container `registry`, is no longer grouped with the system.
- Keys no longer reach the process table hidden behind the I/O page. In the window, an arrow key there could crash Hogwatch after processes had ended. In the terminal UI, **Del** or **x** could open an End confirmation, and the wheel now scrolls the page.
- **Y** and **End now** answer the End dialog only once it has been on screen for 0.2 seconds, so a key or click meant for something else cannot end a process.
- In the terminal UI the same wait covers starting the sensor helper and deleting a task. A key that is held down confirms nothing there on Windows, and neither does pasted text on Linux and macOS.
- **Esc** in the text box of the I/O page leaves the box and keeps the page open. In an empty filter it no longer clears the selected row as well.
- The Windows sensor helper keeps running when a reader leaves as soon as it connects.
- On Windows **Move now** and a saved window place set the window's place again when a display with another scale resizes it on the way.

## [0.3.0] - 2026-12-18

### Names
- Groups started through a wrapper such as `timeout`, `nice`, `env`, `nohup` or `sudo` are named after the command they run, so `timeout 3600 ffmpeg -i in.mkv out.mp4` shows as `ffmpeg` instead of `timeout`. The wrapper's row reads `timeout · ffmpeg`. Roles, alerts and End are unchanged.

### Clicks and keys
- A click on a group selects it. Its chevron, a double-click, **Enter** or **→** opens it, in the window and the terminal UI.
- A right-click selects the row before acting on it. In the terminal UI it opens Inspect instead of an End confirmation, and it does nothing on pills, tabs and headers.
- In the window **Tab** and **Shift+Tab** step through the category tabs, and the keyboard no longer stops working after **Tab**. Shortcuts pause only while you type in the filter.
- The End confirmation accepts **Y**, **N** and **T** in the window, as it does in the terminal UI. The right-click menu shows **Del** and **Shift+Del**.
- Clicking an alert keeps your tab and filter when its row is already in view, and says so when it has to widen the view.
- Select several rows with **Ctrl**+click, **Shift**+click, **Shift**+arrows or **Ctrl+A**, then end them in one confirmation that lists every PID by group. In the terminal UI **Insert** marks rows and **Del** or **x** ends all marked. The combined plan still ends children before parents, re-checks each PID's start time and never includes Windows or launcher processes, or anything below a launcher in its group. To end such a process, select it alone.

### Cross-platform preview
- Added native read-only macOS CPU, process, memory, hardware, display and thermal-pressure collectors, plus Apple Silicon and Intel test bundles. Unsupported counters stay unavailable.
- Added optional `--agents --roots` tree totals for terminal sessions. Each process belongs to at most one requested root. PID lifetime changes invalidate a root for the stream.
- Shared seven palettes, the template format, OLED movement and title-bar controls with Pirogue. Hog remains the default for new profiles.
- Added the airceo palette, graphite with neon blue and violet. hog stays the default. Built-in theme names are lowercase and both apps list them in one order: the app's own theme, airceo, then the seven shared palettes. The logo and window icon switch to airceo's colors only in that theme.
- Added platform setup guides, a queue walkthrough, offline user documentation and archive verification.
- Sensor views and `--sensors --jsonl` now say when the system is a virtual machine, with the vendor and model the firmware reports, instead of suggesting driver or permission checks. Linux uses the kernel's `hypervisor` CPU flag. macOS uses `kern.hv_vmm_present`. Windows uses the CPUID hypervisor bit and excludes the Hyper-V root partition, so virtualization-based security on a physical PC does not count. A root partition counts only when the firmware names a virtual platform, as on a cloud VM that runs virtualization-based security.
- Added Mac temperatures, fan speeds and total system power without elevated rights or prompts. Apple silicon die, board, storage and battery temperatures come from the IOKit HID event system. Fan speeds and system power come from the SMC, and so do CPU, GPU and enclosure temperatures on Intel. These interfaces are undocumented and read-only. A missing service or key leaves its channel absent.
- Fixed Claude Code detection for the native installer, which runs each release from `…/claude/versions/<version>`. On macOS and Linux those sessions appeared as plain processes named after the version. They now form Claude Code agent groups with their child processes.

### Dashboards and automation
- The desktop holds the sensor strip's place until the first reading arrives, so the process table no longer moves down just after the window opens. Without any sensor source the space closes.
- Added network and disk I/O (**F8**, `--io`): throughput down and up and read and write first, then per-interface packets, utilization, errors and drops, per-disk operations, latency, busy time and queue depth, gateway and DNS round trips with loss, p95 and jitter, TCP retransmissions and Wi-Fi signal and rates. Network and Disk tiles join the dashboard, the Situation Room shows the network totals, and `hogwatch-tui --io --jsonl N` streams the same numbers. Latency probes are the only traffic Hogwatch sends, run only while asked, and are opt-in on the dashboard. No per-connection data, addresses of this machine, SSIDs, MACs or serial numbers are read.
- Added the **F9** Memory page in both apps: RAM, file cache, kernel memory, commit, each pagefile or swap area with paging, cache and compression rates, and memory per graphics adapter, with history. A new **Paging** tile shows paging throughput and hard faults, and `hogwatch-tui --memory --jsonl N` logs the same figures. Nothing needs elevated rights.
- Integrated window controls into the desktop toolbar, including Hardware and Situation Room. Use `--native-frame` for system decorations.
- Added the **Hog** palette inspired by Louisiana wild hogs. New profiles start with it and saved preferences take precedence.
- Added `copy-agent-prompt` to both clients. Preview the prompt with `--print` or omit the executable path with `--portable`.
- Added a portable [worker guide](agents/AGENTS.md) and `--agent-guide` to both binaries. Workers can pass `--queue claim TASK --id N` to reject stale task assignments after edits, release, expiry or name reuse.
- Added the **F7** terminal Situation Room with configurable panes, zoom, keyboard navigation and mouse scrolling.
- Added **F6** hardware specifications and `--hardware` JSON, including processor identification and caches, graphics adapters, firmware, DIMMs, drive health and TRIM. The optional Windows helper adds sampled core clocks and supported AMD Vermeer DDR4 controller timings.
- Added CPU, GPU and combined slot estimates, `--gpu-pct` task costs and the **g** budget shortcut. Linux can report utilization and dedicated VRAM from AMDGPU and NVIDIA NVML.
- Updated serialization and font dependencies and added release checks for hardware privacy and resource accounting.
- Added a keyboard and mouse task editor for **F5**, including custom resource budgets, confirmed deletion and protection against editing a task that another worker has claimed. Both executables support `--queue edit` and `--queue delete`.
- Added the **F5** terminal agent workspace, per-task CPU, RAM, GPU and VRAM estimates, and a cooperative `--queue` CLI with expiring claims. `--agents --with-queue` includes aggregate counts and estimated Standard slots.
- Added a desktop display map and terminal snapshot on **F3**, along with `--displays` JSON and JSONL. Current refresh, driver modes, color and panel provenance are shown where available.
- Added per-view monitor and placement rules. Windows reuses a dashboard and a Situation Room independently, including when launched through the optional sensor script.
- Added shared tile visibility, per-channel names and pins, startup choices, availability explanations and a desktop hardware inspector. Press **F2** to configure.
- Added the desktop Situation Room with full-screen, half-screen and compact layouts. Select groups by stable ID, review a frozen process list and unlock management for one session.
- Added optional low-RPM alerts, confirmed handoff to installed cooling apps and requests for existing Fan Control profiles. The sensor helper remains read-only.
- Added `--agents` JSON reports, sorted group summaries and bounded readiness checks for CPU, RAM, VRAM, temperatures and concurrent work. The original process JSONL format is unchanged.
- CLI tools now exit cleanly when a pipe reader finishes early, including during benchmarks and hardware streams.

### Hardware monitoring
- Added **Connect helper** to the desktop and Situation Room. The desktop also accepts `--sensor-setup` and explains unavailable helper launches.
- Added **F4** sensor setup to the desktop, Situation Room and terminal. Missing CPU or board readings stay visible even alongside working GPU and drive sensors. Paired Windows builds can request approval to start their separate read-only helper.
- Added read-only providers, trend history and hardware-only JSONL logging via `--sensors --jsonl N`. Supported readings include Celsius, RPM and watts. Linux covers hwmon, thermal zones and readable powercap package energy. The optional NVIDIA driver reader is available on both platforms.
- Windows can read GPU, NVMe and firmware telemetry directly. An optional Windows helper can provide CPU, board and fan data through LibreHardwareMonitorLib and PawnIO. Build it separately. The default packages still contain two native executables.

### Release candidates
- Added a read-only Linux x86-64 desktop and terminal preview, procfs sampling, XDG preferences, and native CI archives for both operating systems.
- Windows executables now use the static MSVC runtime, Control Flow Guard, an as-invoker manifest, version resources, and the application icon. Packages include embedded font licenses and dependency notices.
- Fixed a Windows classification error that could list Registry and Memory Compression as ordinary apps and flag kernel memory compression as runaway work.
- Corrected termination reporting, overlapping tree order, deep ancestry checks, and session file validation. GPU readings distinguish missing samples from zero. JSONL consumers should accept nullable counter fields as documented in the README.

### Added
- **Shared theme engine, 8 curated presets & OLED burn-in protection (`hogwatch-engine::theme`):**
  - Built-in themes shared identically across `hogwatch.exe` (GUI) and `hogwatch-tui.exe` (TrueColor TUI): `hog`, `midnight`, `oled`, `nord`, `gruvbox`, `tokyo-night`, `catppuccin`, and `daylight` (high-legibility light theme).
  - **`oled` burn-in mitigation:** True `#000000` outer surfaces, low-luminance anti-glare palette, and automatic smooth 1-step serpentine (boustrophedon) pixel shifting (GUI: invariant `2r` px outer margins with repaint wakeup even when paused; TUI: 3×2 cell shift inside pure-black void on terminals `>= 84×26`).
  - **Custom theme templating system:** Drop `.ini` files into `%LOCALAPPDATA%\hogwatch\themes\` with cycle-safe `extends` inheritance, switch live via GUI header dropdown / `Ctrl+T` or TUI `p` / header pill, persist via `settings.ini`, and bootstrap themes with `--theme`, `--list-themes`, `--export-theme`, and [`themes/template.ini`](themes/template.ini).
- **Contributor & agent onboarding (`AGENTS.md` + `themes/README.md`):** Public-ready repo map, engineering invariants, extension recipes, and verification checklist.
- **Leak, hung-app, and structural security rules (`hogwatch-core`):**
  - `HandleLeak` (`HANDLES`): flags sustained 10-minute handle growth ($+1{,}500$) and extreme open-handle totals (exempting OS system processes).
  - `ThreadLeak` (`THREADS`): flags sustained 10-minute thread growth ($+100$) and extreme thread counts.
  - `Hung` (`HUNG`): non-blocking `IsHungAppWindow` detector ($\ge 10\text{ s}$ Warn, $\ge 60\text{ s}$ Critical) plus zero-I/O hot-loop detection (`0 B` I/O over a full 10-minute window on hot shells/runtimes/builds $\ge 30\text{ min}$ old).
  - `SuspiciousSpawn` (`SECURITY`): Critical alert when core Windows OS image names (`svchost.exe`, `csrss.exe`, `dllhost.exe`, etc.) run outside `%SystemRoot%`, plus Warn heuristics for obfuscated hidden/download PowerShell and suspicious LOLBin invocations (`mshta`, `certutil`, `regsvr32`, `rundll32`, temp `wscript`/`cscript`).
- **NDJSON telemetry streaming (`hogwatch-tui --jsonl <N>`):** Zero-dependency RFC-8259 JSONL export (`ts_unix_ms`, process metrics, deltas, hung seconds, flags) designed for DuckDB / Polars / separate Apache Parquet flight recorders without adding Arrow/Parquet bloat to the live binaries.
- **Distribution & architecture templates:** Scoop, Winget, Chocolatey, and Microsoft Store Desktop Bridge MSIX (`runFullTrust`) manifest templates under `packaging/`, plus `docs/ARCHITECTURE.md`, `docs/PUBLISHING.md`, and cross-platform `macos-latest`/`ubuntu-latest` + MSRV 1.88 CI jobs.

### Performance & Reliability
- Added `StrPool` string interning in `hogwatch-engine` so identical image names, labels, and app names share a single `Arc<str>` allocation across hundreds of processes.
- Upgraded `--bench` with `p99` latency and per-stage breakdown (`snap`, `gpu`, `hung`, `proc`).
- GUI and TUI inspect drawers now display 10-minute handle/thread growth deltas and hung-window duration.
- Hardened TUI terminal restoration via `WriteConsoleA` panic hook + `SetConsoleCtrlHandler`, fixed AltGr international keyboard input, sanitized wide/CJK/emoji/bidi characters to strict 1-cell columns, verified `hogwatch.exe` process ownership in single-instance window activation, bounded sampler shutdown join to 2 s, and separated `PidReused` reporting in `KillReport`.

## [0.2.0] - 2026-12-07

### Added
- **Native TrueColor TUI & synchronous CLI (`hogwatch-tui.exe`):** Standalone console-subsystem binary (~790 KB, ~9 MB RAM, zero GPU driver or TUI-framework deps) featuring a half-block ASCII gradient banner, 2×4 Unicode Braille sparklines, per-core `▁▂▃▄▅▆▇█` meters, rounded box borders, double-buffered synchronized ANSI diff rendering, mouse click/wheel + full keyboard navigation, inspect drawer, batch-kill modal, help overlay, `--tui-shot` capture mode, and synchronous `--bench`/`--help`/`--version` execution.
- **Batch & group remediation:** Right-click menu on groups, `End all N…` / `End K flagged…` actions in group details, and inline `End N…` buttons on aggregated alerts, all routed through the scrollable PID-reuse-safe confirmation modal.
- **Full keyboard navigation:** `↑`/`↓` row stepping, `←`/`→`/`Enter` group collapse/expand, `Delete`/`Shift+Delete` kill confirmation, `Space` pause/resume, and filter-first `Esc` handling.
- **Responsive layout for small and side-monitor windows:** Automatic compact summary bar below 740 px height, collapsible & scrollable `Needs attention` strip, proportional detail panel with a `×` close button, and dedicated side-by-side layout in group details.
- **Safety, CLI & persistence:** Frame freeze while a context menu is open, orphan-children warning with one-click switch to tree kill, separate `already exited` count, clickable `Group` and `Parent` links, strict CLI argument validation, single-instance guard, and atomic `%LOCALAPPDATA%\hogwatch\settings.ini` persistence.

### Performance
- Cached filtered/sorted/expanded table rows, `LazyLock` `semibold` `FontFamily`, dropped unused `\GPU Process Memory(*)\Shared Usage` PDH counter (~25% faster GPU collection), added minimized/paused low-work mode, lifetime-cached static rules, throttled/negative-cached Claude session stats, stack-allocated 4 KB cmdline buffer, and downsampled sparkline meshes.

## [0.1.0] - 2026-12-06

- Initial release: single-syscall `NtQuerySystemInformation` sampler, PDH/DXGI GPU & VRAM monitoring with driver sanity bounds, pure `hogwatch-core` classifier and suspicion rules, and native dark egui/OpenGL desktop window.
