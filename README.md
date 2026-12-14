# hogwatch

**Find the process, tool, or AI session using your resources.** Hogwatch groups a live process tree by owner and shows CPU, memory, threads, I/O, and warning signs in a native desktop window or a TrueColor terminal.

| Platform | Desktop and terminal | Platform features |
|---|---|---|
| Windows x64 | `hogwatch.exe` and `hogwatch-tui.exe` | GPU and dedicated VRAM when available, window responsiveness, single-instance desktop, and confirmed process actions |
| Linux x86-64 preview | `hogwatch` and `hogwatch-tui` | Read-only procfs monitoring, X11 or Wayland desktop, terminal over SSH, JSONL export. GPU, VRAM, window responsiveness and termination are unavailable. |
| macOS | Portable core tests only | No desktop or terminal binary yet |

## Process grouping

The most complete detection rules run on Windows. Group names and ownership are inferred from available process metadata.

- **Agents:** Claude Code sessions (by name, live status, and working folder), Antigravity conversations, Codex (CLI, app-server daemon, desktop), Mistral Vibe, Gemini CLI, Cursor Agent, and local model servers (Ollama, llama.cpp, LM Studio, vLLM). Shells, builds, scripts, and watchers spawned by an agent roll up to that agent through arbitrary shell depth; nested agents form their own groups.
- **Games:** Detected from Steam, Epic Games, GOG Galaxy, Xbox, and Riot install roots plus known titles.
- **Apps, Background & Windows:** Merged app families (`Firefox`, `VS Code`, `Discord`, `Steam`), Session-0 background services, and Windows OS infrastructure kept separate from user apps.

```text
  ▄   █▄█ █▀█ █▀▀ █   █ ▄▀█ ▀█▀ █▀▀ █▄█  412 procs · 8,420 threads · 245,100 handles       0.5s  1s  2s  5s  ● LIVE
 ▄█▆  █ █ █▄█ █▄█ ▀▄▀▄▀ █▀█  █  █▄▄ █ █  self 0.2% CPU · 8.9 MB · sample 8.9 ms
╭─ ● CPU ──────────────────╮╭─ ● MEMORY ───────────────╮╭─ ● GPU ──────────────────╮╭─ ● VRAM ─────────────────╮
│ 13.0%           ▄▁▂▁▁▁▅▁ ││ 18.4 GB                  ││ 0%                       ││ 3.20 GB                  │
│ 1.6/12 thr      ▁▂▁▁▁▁▁▁ ││ of 32.0 GB · commit 24.1 ││ Dedicated GPU            ││ of 12.0 GB dedicated     │
│ ⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀ ││ ⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣶⣶ ││ ⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⡀ ││ ⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀⣀ │
╰──────────────────────────╯╰──────────────────────────╯╰──────────────────────────╯╰──────────────────────────╯
```

Both interfaces share the same classifier, sampling engine, themes, and preferences. The desktop uses OpenGL. The terminal also runs without a display server. Use `hogwatch-tui --bench 30` to measure sampling costs on your workload.

## Themes & OLED Burn-In Protection

Both the desktop GUI and TrueColor TUI share **7 curated built-in themes** plus a zero-dependency `.ini` custom theme system with inheritance (`extends`):

| Theme ID | Preset | Highlights |
|---|---|---|
| `midnight` | **Midnight** *(default)* | Obsidian slate tuned for always-on side-monitor telemetry |
| `oled` | **OLED** | Pure `#000000` black (pixels off), dimmed low-luminance palette, and **automatic serpentine burn-in pixel shifting** |
| `nord` | **Nord** | Arctic polar-night slate with calm frost and aurora accents |
| `gruvbox` | **Gruvbox** | Warm retro dark charcoal with amber and ochre accents |
| `tokyo-night` | **Tokyo Night** | Indigo-charcoal with crisp electric sky/violet/mint accents |
| `catppuccin` | **Catppuccin** | Mocha dark base with gentle pastel semantic separation |
| `daylight` | **Daylight** | Crisp high-legibility light theme for bright rooms & laptops |

- **Switch live:** Click the theme dropdown in the GUI header (or press **`Ctrl+T`**); press **`p`** (or **`Ctrl+T`**) or click the header theme badge in `hogwatch-tui`. Your choice is persisted automatically.
- **OLED burn-in protection:** In `oled` mode (or any custom theme with `oled_shift = true`), `hogwatch` reserves an invariant pure-black outer margin and smoothly glides the entire UI by **1 pixel (GUI) or 1 cell (TUI)** along a serpentine path every 45 seconds — zero layout reflow, zero jitter, and active even while paused.
- **Custom themes in 5 lines:** Drop any `<name>.ini` into `%LOCALAPPDATA%\hogwatch\themes\` with `extends = oled` (or any built-in) and override only the colors you want, or export a ready-to-edit starter file:
  ```powershell
  hogwatch-tui --export-theme oled "$env:LOCALAPPDATA\hogwatch\themes\my-oled.ini"
  ```
  Full token reference, OLED tuning (`shift_interval_secs`, `shift_radius_px`), and starter template: [`themes/README.md`](themes/README.md) & [`themes/template.ini`](themes/template.ini).

## What It Detects

Alerts are heuristics. Inspect the process and its work before taking action. Similar alerts are grouped.

| Code | What it catches |
|---|---|
| **`RUNAWAY`** | Eligible tools at least 2 hours old averaging at least 0.5 CPU cores (critical at 1.0) over the last 10 minutes or the shorter observed history |
| **`MEMORY`** / **`GROWING`** | High private commit ($\ge 4 / 8\text{ GB}$, 2× for browsers/content/local LLMs) or rapid 10-min growth ($\ge +1\text{ GB}$) |
| **`HANDLES`** / **`THREADS`** | Sustained 10-minute handle/thread leaks ($+1{,}500$ handles or $+100$ threads) or extreme totals (system processes exempt) |
| **`HUNG`** | Windows GUI unresponsive for 10 seconds (critical at 60), or a shell, runtime or build at least 30 minutes old averaging ≥0.4 cores with no measured I/O across at least 9 minutes. Compute-only jobs can trigger this warning. |
| **`LEAKED`** / **`ORPHAN`** / **`SWARM`** | Orphaned CLI pipelines, leaked `tail -F` / `Get-Content -Wait` watchers, and watcher swarms |
| **`SECURITY`** / **`KNOWN BAD`** / **`TEMP DIR`** | Core Windows image names (`svchost.exe`, `csrss.exe`, `dllhost.exe`, etc.) running outside `%SystemRoot%` (Critical, never shielded), suspicious encoded/LOLBin spawns, 16 known crypto-miner names, and `%TEMP%`/`Downloads` executables |
| **`GPU`** | Heavy GPU utilization ($\ge 30\%$) by non-game, non-browser, non-content, non-agent processes (with driver VRAM sanity checks) |

## Installation

### Prebuilt Release (Windows x64)

Download `hogwatch-vX.Y.Z-x86_64-pc-windows-msvc.zip` from Releases, verify its `.sha256` checksum, and place `hogwatch.exe` and `hogwatch-tui.exe` anywhere on your `PATH`.

The source repository contains distribution templates in [`packaging/`](packaging/) and instructions in [`docs/PUBLISHING.md`](docs/PUBLISHING.md).

Windows releases use the static MSVC runtime. Keep `THIRD-PARTY-NOTICES.txt` alongside redistributed copies. These builds are unsigned. A checksum verifies file integrity against the supplied digest.

### Linux preview (x86-64, glibc)

Built on Ubuntu 22.04. Extract into a new directory and run as your regular user. An SSH session only needs the terminal binary and a mounted `/proc`. To run the desktop, use a graphical session with OpenGL and the runtime libraries for your display server.

```sh
sha256sum -c hogwatch-v0.3.0-x86_64-unknown-linux-gnu.tar.gz.sha256
mkdir hogwatch-local
tar xzf hogwatch-v0.3.0-x86_64-unknown-linux-gnu.tar.gz -C hogwatch-local
cd hogwatch-local
./hogwatch-tui --bench 5
./hogwatch-tui
# In a graphical session
./hogwatch
```

On Ubuntu, typical desktop dependencies include `libwayland-client0`, `libwayland-egl1`, `libxkbcommon0`, `libegl1`, `libgl1` and `libgl1-mesa-dri`. X11 also needs Xlib, XInput, Xcursor, Xrandr and XKB. Clipboard copying in the TUI uses `wl-copy` or `xclip`. Settings and themes live in `$XDG_CONFIG_HOME/hogwatch`, defaulting to `~/.config/hogwatch`. Processes hidden by permissions or namespaces are outside the monitor's view. CPU and memory totals describe the visible host, which may differ from container quotas.

### Build from Source

Use Rust 1.88+ (Edition 2024). On Windows install MSVC C++ Build Tools and the Windows SDK, including `rc.exe` (`x86_64-pc-windows-msvc`):

```powershell
cargo build --locked --release --workspace
# target\release\hogwatch.exe      (Desktop GUI)
# target\release\hogwatch-tui.exe  (TrueColor TUI + synchronous CLI)
```

The same Cargo command on Linux builds `target/release/hogwatch` and `target/release/hogwatch-tui`. Install a C linker and `pkg-config`. For distribution, use `python packaging/release.py` from the source tree to include license notices and checksums.

Optional Windows local install

```powershell
Copy-Item target\release\hogwatch.exe, target\release\hogwatch-tui.exe "$env:USERPROFILE\.cargo\bin\"
```

## Usage

Windows process actions show a confirmation with a fixed set of targets. A successful request can precede actual exit. Each target is checked against its original PID and creation time. Linux preview builds are read-only.

### Desktop GUI (`hogwatch`)

```text
hogwatch                             Open the desktop window (activates existing instance)
hogwatch --theme oled                Launch with a built-in or custom theme (e.g. oled, nord, daylight)
hogwatch --list-themes               List all built-in and custom themes
hogwatch --export-theme oled f.ini   Write a commented custom theme template based on `oled`
hogwatch --interval 2                Set sampling interval: 0.5, 1, 2, or 5 seconds
hogwatch --new-window                Allow opening an additional window
hogwatch --tui                       Launch hogwatch-tui in a new console window
hogwatch --bench 10                  Headless benchmark (pipe `| Out-Host` in PowerShell)
hogwatch --help                      Show CLI help
hogwatch --version                   Show version
```

### Terminal UI & Synchronous CLI (`hogwatch-tui`)

```text
hogwatch-tui                         Launch the interactive TrueColor TUI
hogwatch-tui --theme oled            Launch with a built-in or custom theme
hogwatch-tui --list-themes           List all built-in and custom themes + user folder
hogwatch-tui --export-theme oled f   Write a commented custom theme template based on `oled`
hogwatch-tui --interval 2            Set sampling interval: 0.5, 1, 2, or 5 seconds
hogwatch-tui --bench 30              Headless benchmark: 30 samples at 1 Hz (min/p50/p95/p99/max)
hogwatch-tui --bench 10 --dump       Headless benchmark + dump all classified groups
hogwatch-tui --jsonl 300             Stream 300 NDJSON process snapshots to stdout
hogwatch-tui --tui-shot out.txt      Capture a live TUI frame (add --ansi for TrueColor)
hogwatch-tui --help                  Show CLI help
hogwatch-tui --version               Show version
```

### JSONL and privacy

`hogwatch-tui --jsonl N` emits one object per visible process per successful sample after an initial warmup. `seq` starts at 1 and may skip failed samples. `ts_unix_ms` is the sample's UTC time in Unix milliseconds. Use `(pid, create_time)` together within a machine and boot. Read `create_time` as a 64-bit integer in 100 ns ticks since 1601 UTC. Linux converts boot time and kernel start ticks to the same unit. JavaScript numbers can lose precision.

| Fields | Meaning |
|---|---|
| `pid`, `ppid`, `image`, `group`, `label`, `owner`, `role`, `tool` | Process, observed parent, and inferred identity. A parent may have exited. |
| `cpu`, `cpu_10m` | Logical cores during the last interval and over up to 10 minutes of observed history. Divide by logical CPU count and multiply by 100 for machine percentage. |
| `mem`, `commit`, `ws` | Bytes. Windows uses private working set, private commit, and working set. Linux uses anonymous RSS, anonymous RSS plus swap, and RSS. |
| `gpu`, `vram` | Busiest process engine in percent and dedicated bytes across adapters. Missing or implausible readings are null. The UI shows the busiest observed member for group GPU. |
| `handles`, `threads`, `handle_delta_10m`, `thread_delta_10m` | Counts and signed changes. Growth counters stay zero until 90% of the window is available. Linux counts visible file descriptors. Inaccessible descriptor counts and changes are null. |
| `io_read`, `io_write` | Cumulative bytes transferred. Linux uses `rchar` and `wchar`. Denied counters are null. |
| `age_secs`, `hung_secs`, `orphaned` | Age and observed window hang duration in seconds, plus a parent-missing indicator. Linux has null hang duration. |
| `severity`, `flags` | Highest severity or null, plus an array of rule names. |

Traces omit dedicated command-line and path fields, but labels and groups can include arguments, project names and session details. Screenshots, terminal captures, and benchmark output may also contain private data. Review them before sharing.

### Recording traces with DuckDB

To capture compressed columnar traces without linking a Parquet runtime into either monitor:

```powershell
hogwatch-tui --jsonl 300 --interval 1 | Out-File -Encoding utf8 trace.jsonl
duckdb -c "COPY (SELECT * FROM read_json_auto('trace.jsonl')) TO 'trace.parquet' (FORMAT PARQUET, CODEC ZSTD);"
```

### Keyboard Shortcuts

| Action | Desktop GUI (`hogwatch`) | Terminal UI (`hogwatch-tui`) |
|---|---|---|
| Filter (name, cmdline, path, group subtitle, flag, PID) | `Ctrl+F` | `/` or `Ctrl+F` |
| Navigate rows | `↑` / `↓` | `↑` / `↓`, `j` / `k`, `PgUp` / `PgDn`, `Home` / `End` |
| Expand / collapse group | `→` / `←` / `Enter` | `→` / `l`, `←` / `h`, `Enter` |
| Switch category tab | Click tabs | `1`–`7`, `Tab` / `Shift+Tab` |
| Sort & reverse | Click column headers | `c` CPU, `m` Mem, `g` GPU, `v` VRAM, `n` Name, `r` reverse |
| Toggle `Now` / `10-min avg` | Toolbar button | `t` |
| Pause / Resume | `Space` | `Space` |
| Cycle theme (incl. OLED shift) | `Ctrl+T` or header dropdown | `p`, `Ctrl+T`, or header pill |
| Compact telemetry bar / Inspect / Alerts | Header buttons | `z` compact, `d` inspect, `a` / `A` alerts |
| End process / End tree / End group / Flagged | `Del`, `Shift+Del`, right-click, Detail/Alert buttons | `x` / `Del`, `X` / `Shift+Del`, `K`, `F`, right-click |
| Copy command line / Open location | Detail buttons / right-click | `y` copy, `o` Explorer |
| Help / Close / Quit | `Esc` | `?` help, `Esc` clear/close, `q` / `Ctrl+C` quit |

## Contributing, Onboarding & Architecture

- **New contributors & AI coding agents:** Start with [`AGENTS.md`](AGENTS.md) for the repository map, hard safety/performance invariants, step-by-step recipes (adding rules, agents, or themes), and the verification checklist.
- **Internals & platform roadmap:** See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for safety proofs, performance budget, and the macOS porting contract.
- **Custom themes:** See [`themes/README.md`](themes/README.md) and [`themes/template.ini`](themes/template.ini).

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

## License

Hogwatch is MIT licensed. See [LICENSE](LICENSE). Binary archives include third-party notices for the embedded fonts and locked dependencies.
