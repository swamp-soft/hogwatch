# hogwatch Architecture & Engineering Design

`hogwatch` is engineered as a low-overhead, reference-quality systems monitor split into four tightly scoped Rust crates.

## Crate Boundaries

```text
                ┌──────────────────────────────┐
                │        hogwatch-core         │  #![forbid(unsafe_code)], 0 deps, OS-free
                │  classify · flags · types    │  runs on Windows, macOS, and Linux
                └──────────────▲───────────────┘
                               │
                ┌──────────────┴───────────────┐
                │       hogwatch-engine        │  Windows and Linux collectors + shared logic
                │  sampler · kill · fmt · export│  (single NtQuery syscall, PDH/DXGI, IsHungAppWindow)
                └───────▲──────────────▲───────┘
                        │              │
        ┌───────────────┴──┐        ┌──┴────────────────┐
        │   hogwatch.exe   │        │  hogwatch-tui.exe │
        │  egui / glow GUI │        │  Win32 Console UI │
        │  (OpenGL desktop)│        │ (terminal + CLI)  │
        └──────────────────┘        └───────────────────┘
```

### 1. Pure Rules Engine (`hogwatch-core`)
- **`#![forbid(unsafe_code)]` and zero dependencies.** No clocks, no filesystem, no environment variables, no randomness.
- **Lifetime-split rules:**
  - `static_process_flags` (`TempDirExe`, `KnownBadName`, `SuspiciousSpawn`) depends solely on immutable birth facts (`image`, `exe_path`, `cmdline`) and runs **once per `(pid, create_time)` lifetime**.
  - `dynamic_process_flags` (`Runaway`, `MemoryHog`, `MemoryGrowth`, `HandleLeak`, `ThreadLeak`, `Hung`, `LeakedWatcher`, `Orphan`, `UnexpectedGpu`) runs per tick with **zero heap allocations** unless a rule fires.
- **Anti-spoofing protection:** Core Windows system and launcher names (`svchost.exe`, `csrss.exe`, `dllhost.exe`, `explorer.exe`, etc.) only receive `Role::System` / `Role::Launcher` shielding when `exe_path` is unreadable or resides under `%SystemRoot%` / Windows Defender paths. A rogue binary at `%TEMP%\svchost.exe` falls through to `Role::Plain` and emits a Critical `SuspiciousSpawn` alert.

### 2. Sampling & Performance Budget (`hogwatch-engine`)
- **Single-syscall process snapshot:** One `NtQuerySystemInformation(SystemProcessInformation)` call into a reusable 8-byte-aligned buffer (~8–10 ms across 600+ processes). Every kernel pointer and offset is bounds- and alignment-checked against the kernel-reported length via `utf16_within` / `utf16z_within`, with compile-time `const _: () = assert!(...)` layout guards.
- **String interning (`StrPool`):** Identical process image names, labels, and group app names share a single `Arc<str>` across instances (e.g. 90× `svchost.exe`, 48× `grep`), pruned automatically when dead.
- **Compact checkpoint ring buffer:** Each tracked `(pid, create_time)` keeps up to 61 10-second `Checkpoint` records (CPU 100 ns, commit bytes, handles, threads, total I/O), queried in $O(\log K)$ via `partition_point`.
- **Non-blocking hung-window detection:** `EnumWindows` + `IsWindowVisible` + `IsHungAppWindow` (~0.15 ms per tick) reuses a `HashSet<u32>`, opens zero process handles, and requires $\ge 10$ consecutive unresponsive seconds before flagging `Hung`.
- **Background low-work mode:** While paused or minimized, the sampler runs `sample_background()` (keeps rolling history warm, skips `Frame`/`Arc` allocations, relaxes minimized cadence to $\ge 2\text{ s}$).
- **GPU driver sanity bounds:** Per-process PDH VRAM readings are bounded against DXGI adapter totals (`Adapter::GetDesc1`) so known AMD/driver counter overflow glitches display as `?` instead of impossible gigabyte values.

### 3. PID-Reuse-Safe Termination (`engine/src/kill.rs`, `details.rs`)
- Every kill target carries `(pid, create_time)`.
- `details::terminate` opens `PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION`, reads `GetProcessTimes` **on that exact open handle**, verifies `create_time` equality, checks `has_exited()`, and only then calls `TerminateProcess`.
- Tree and group kills sort **leaves first**, reject children older than their parent, never cross `Role::System` / `Role::Launcher` / PID $\le 4$ / self, and never seed descendants beneath a protected ancestor.
- `KillReport` reports `requested`, `already_exited`, `reused` (PID reused), and `failed` distinctly. An accepted request does not confirm exit.

### 4. Shared Theme Engine & OLED Burn-In Protection (`engine/src/theme.rs`)
Both `hogwatch.exe` and `hogwatch-tui.exe` consume a single `Theme` struct and `ThemeRegistry` (7 curated built-ins + `%LOCALAPPDATA%\hogwatch\themes\*.ini` with cycle-safe `extends` inheritance up to depth 4, bounded to 64 files / 64 KB each).
- When `oled_shift = true`, the GUI reserves an invariant `2r` px outer `#000000` margin (`left = dx, right = 2r - dx, top = dy, bottom = 2r - dy`) and glides along a boustrophedon (serpentine) path across `(2r + 1)²` positions at 1 px per step — keeping inner dimensions strictly constant (zero layout reflow) and scheduling egui wakeups even while paused. The TUI applies the same 1-step serpentine glide across a 2-col × 1-row true-black void when terminal dimensions are `>= 84×26`.

### 5. Telemetry Streaming & Separate Parquet Flight Recorder
`hogwatch` deliberately keeps Apache Arrow / Parquet (~200 crates, +10 MB) **out** of the live monitor binaries to limit dependencies. `hogwatch-tui --jsonl <N>` streams clean RFC-8259 NDJSON rows designed for zero-friction ingestion into DuckDB, Polars, or a standalone Parquet flight-recorder companion tool:

```powershell
# Record 5 minutes of 1 Hz telemetry and compress directly into Zstd Apache Parquet via DuckDB
hogwatch-tui --jsonl 300 --interval 1 | Out-File -Encoding utf8 trace.jsonl
duckdb -c "COPY (SELECT * FROM read_json_auto('trace.jsonl')) TO 'trace.parquet' (FORMAT PARQUET, CODEC ZSTD);"
```

### 6. Linux monitoring preview

`engine/src/linux/` reads procfs with one open directory per process record, derives start and CPU times from kernel ticks, and rechecks identity around the one-time executable and argument reads. PID 1, kernel threads and systemd form system boundaries. Shared grouping, themes, export and history run on both targets. Linux preview builds disable termination in both planning and execution. See the [JSONL field guide](../README.md#jsonl-and-privacy) for platform differences.

`tui/src/term_linux.rs` handles tty modes, keyboard and SGR mouse input, resize detection, and terminal restoration. The GUI uses eframe with X11 and Wayland. Test the full workspace on Linux and Windows. The macOS job runs the portable classifier and fixtures.

### 7. macOS Porting Contract (v0.4 Roadmap)
`hogwatch-core` is already tested on `macos-latest` and `ubuntu-22.04` in CI, `eframe`/`glow` supports macOS natively, and `tui/src/{canvas,app}.rs` are pure Rust. A native macOS port still needs platform integration and testing. Potential components include

1. **`engine/src/sys/macos/` (~350 LOC):**
   - Process list & metrics: `proc_listallpids` + `proc_pidinfo(PROC_PIDTASKALLINFO)` + `proc_pid_rusage`.
   - Exe path & cmdline: `proc_pidpath` + `sysctl(KERN_PROCARGS2)`.
   - Machine CPU/RAM: `host_statistics64(HOST_VM_INFO64)` + `host_processor_info(PROCESSOR_CPU_LOAD_INFO)`.
   - Apple Silicon GPU/VRAM: `IOKit` (`IOAccelerator` statistics) / `IOReport`.
   - Termination: keep disabled until the platform can guarantee that an action addresses the confirmed process lifetime.
2. **`tui/src/term_unix.rs` (~150 LOC):**
   - `termios` raw mode, `SIGWINCH` resize handling, SGR mouse (`\x1b[?1006h`), `poll(2)` idle wait, and `pbcopy` clipboard.
