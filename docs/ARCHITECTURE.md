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
                │       hogwatch-engine        │  Windows, Linux, and macOS collectors + shared logic
                │  sampler · kill · fmt · export│  (NtQuery/procfs/libproc, PDH/DXGI/NVML/IOKit)
                └───────▲──────────────▲───────┘
                        │              │
        ┌───────────────┴──┐        ┌──┴────────────────┐
        │     hogwatch     │        │   hogwatch-tui    │
        │  egui / glow GUI │        │  Cross-platform   │
        │  (OpenGL desktop)│        │  Console UI & CLI │
        └──────────────────┘        └───────────────────┘
```

### 1. Pure Rules Engine (`hogwatch-core`)
- **`#![forbid(unsafe_code)]` and zero dependencies.** No clocks, no filesystem, no environment variables, no randomness.
- **Lifetime-split rules:**
  - `static_process_flags` (`TempDirExe`, `KnownBadName`, `SuspiciousSpawn`) depends solely on immutable birth facts (`image`, `exe_path`, `cmdline`) and runs **once per `(pid, create_time)` lifetime**.
  - `dynamic_process_flags` (`Runaway`, `MemoryHog`, `MemoryGrowth`, `HandleLeak`, `ThreadLeak`, `Hung`, `LeakedWatcher`, `Orphan`, `UnexpectedGpu`) runs per tick with **zero heap allocations** unless a rule fires.
- **Anti-spoofing protection:** Core Windows system and launcher names (`svchost.exe`, `csrss.exe`, `dllhost.exe`, `explorer.exe`, etc.) only receive `Role::System` / `Role::Launcher` shielding when `exe_path` verifies inside trusted `%SystemRoot%`, Windows Defender, or WindowsApps roots. Unknown paths fail closed to `Role::Plain` and emit a Warn `SuspiciousSpawn` alert for protected names; known untrusted paths emit Critical. Kernel pseudo-processes such as `System`, `Registry`, and `Memory Compression` are the exception because they genuinely have no executable path. The sampler's `SystemProcessIdInformation` fallback resolves genuine process paths before these rules run.

### 2. Sampling & Performance Budget (`hogwatch-engine`)
- **Single-syscall process snapshot:** One `NtQuerySystemInformation(SystemProcessInformation)` call into a reusable 8-byte-aligned buffer (~8–10 ms across 600+ processes). Every kernel pointer and offset is bounds- and alignment-checked against the kernel-reported length via `utf16_within` / `utf16z_within`, with compile-time `const _: () = assert!(...)` layout guards.
- **String interning (`StrPool`):** Identical process image names, labels, and group app names share a single `Arc<str>` across instances (e.g. 90× `svchost.exe`, 48× `grep`), pruned automatically when dead.
- **Compact checkpoint ring buffer:** Each tracked `(pid, create_time)` keeps up to 61 10-second `Checkpoint` records (CPU 100 ns, commit bytes, handles, threads, total I/O), queried in `O(log K)` via `partition_point`.
- **Non-blocking hung-window detection:** `EnumWindows` + `IsWindowVisible` + `IsHungAppWindow` (~0.15 ms per tick) reuses a `HashSet<u32>`, opens zero process handles, and requires ≥10 consecutive unresponsive seconds before flagging `Hung`.
- **Background low-work mode:** While paused or minimized, the sampler runs `sample_background()` (keeps rolling history warm, skips `Frame`/`Arc` allocations, relaxes minimized cadence to ≥2 s).
- **GPU driver sanity bounds:** Per-process PDH VRAM readings are bounded against DXGI adapter totals (`Adapter::GetDesc1`) so known AMD/driver counter overflow glitches display as `?` instead of impossible gigabyte values.

### 3. PID-Reuse-Safe Termination (`engine/src/kill.rs`, `details.rs`)
- Every kill target carries `(pid, create_time)`.
- `details::terminate` opens `PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION`, reads `GetProcessTimes` **on that exact open handle**, verifies `create_time` equality, checks `has_exited()`, and only then calls `TerminateProcess`.
- Tree and group kills sort **leaves first**, reject children older than their parent, never cross `Role::System` / `Role::Launcher` / PID ≤4 / self, and never seed descendants beneath a protected ancestor.
- `KillReport` reports `requested`, `already_exited`, `reused` (PID reused), and `failed` distinctly. An accepted request does not confirm exit.

### 4. Shared Theme Engine & OLED Burn-In Protection (`engine/src/theme.rs`)
`engine/src/theme/suite.rs` is the canonical shared palette engine. Pirogue pins a copy alongside the same desktop chrome, theme starter and guide. Host adapters own app-specific defaults, text sanitation and file access.

Both `hogwatch` and `hogwatch-tui` consume a single `Theme` struct and `ThemeRegistry` (9 curated built-ins + shared Swampsoft themes in `%LOCALAPPDATA%\Swampsoft\themes` or `$XDG_CONFIG_HOME/swampsoft/themes` and app-specific `%LOCALAPPDATA%\hogwatch\themes\*.ini`, with cycle-safe `extends` inheritance up to depth 4, bounded to 64 files / 64 KB each; see [`themes/README.md`](../themes/README.md)).
- When `oled_shift = true`, the GUI reserves an invariant `2r` px outer `#000000` margin (`left = dx, right = 2r - dx, top = dy, bottom = 2r - dy`) and glides along a boustrophedon (serpentine) path across `(2r + 1)²` positions at 1 px per step — keeping inner dimensions strictly constant (zero layout reflow) and scheduling egui wakeups even while paused. The TUI applies the same 1-step serpentine glide across a 2-col × 1-row true-black void when terminal dimensions are `>= 84×26`.

### 5. Telemetry Streaming & Separate Parquet Flight Recorder
`hogwatch` deliberately keeps Apache Arrow / Parquet (~200 crates, +10 MB) **out** of the live monitor binaries to limit dependencies. `hogwatch-tui --jsonl <N>` streams clean RFC-8259 NDJSON rows designed for zero-friction ingestion into DuckDB, Polars, or a standalone Parquet flight-recorder companion tool:

```powershell
# Record 5 minutes of 1 Hz telemetry and compress directly into Zstd Apache Parquet via DuckDB
hogwatch-tui --jsonl 300 --interval 1 | Out-File -Encoding utf8 trace.jsonl
duckdb -c "COPY (SELECT * FROM read_json_auto('trace.jsonl')) TO 'trace.parquet' (FORMAT PARQUET, CODEC ZSTD);"
```

### 6. Linux monitoring preview

`engine/src/linux/` reads procfs with one open directory per process record, derives start and CPU times from kernel ticks, and rechecks identity around the one-time executable and argument reads. PID 1, kernel threads and systemd form system boundaries. Grouping, themes, export and history are shared across platforms. Linux preview builds disable termination in both planning and execution. See the [JSONL field guide](REFERENCE.md#jsonl-and-privacy) for platform differences.

`tui/src/term_linux.rs` handles tty modes, keyboard and SGR mouse input, resize detection, and terminal restoration. The GUI uses eframe with X11 and Wayland. The same tty backend supports macOS. CI tests the full workspace on all three operating systems.

On Linux, `engine/src/linux/gpu.rs` reads utilization and memory together from one device. The worker first tries NVIDIA NVML device zero, then looks for an AMDGPU DRM card with `gpu_busy_percent` and the most reported VRAM. Its choice is fixed for the sampler lifetime. The worker never holds the snapshot lock over a driver call. A failed sample clears the snapshot and a blocked driver loses validity after two seconds, measured from the start of the call. Per-process counters remain absent. See the [AMDGPU utilization ABI](https://docs.kernel.org/gpu/amdgpu/thermal.html), [memory accounting](https://docs.kernel.org/gpu/amdgpu/driver-misc.html) and [NVML C ABI](https://github.com/NVIDIA/go-nvml/blob/main/pkg/nvml/nvml.h).

### 7. Native macOS preview

`engine/src/macos/` uses [libproc](https://github.com/apple-oss-distributions/xnu/blob/main/libsyscall/wrappers/libproc/libproc.c) to enumerate visible PIDs. Each task record includes process birth time. The collector checks the same lifetime around a supplemental usage read, uses physical footprint when available, and falls back to resident size. I/O and handle counters remain nullable. The Mac provider never opens a termination handle.

Mach host counters supply system CPU and memory. Process CPU uses [task accounting](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/bsd_kern.c) with a cached timebase. Available RAM is an estimate from free and inactive pages. Neither system nor process commit is measured.

CoreGraphics supplies display locations in points and signal dimensions in backing pixels. Metal device names are inventory only. The [Foundation thermal state](https://developer.apple.com/documentation/foundation/processinfo/thermalstate-swift.enum) travels separately from numerical readings. Apple silicon temperature services come from the IOKit HID event system: the vendor usage page 0xff00, usage 5 services and their temperature events. The client functions IOKit exports without a public header are declared locally. Services that share a location are numbered by registry ID, so channel identities stay stable. The AppleSMC user client supplies fan speeds (`FNum`, `F<n>Ac`), total system power (`PSTR`) and, on Intel, documented temperature keys. Each value is decoded by its reported type (`flt `, `fpe2`, `sp78`, `ui8 `, `ui16`). Unknown types are skipped. Neither interface needs elevated rights, and neither is ever written. A failed open is retried after 30 seconds. GPU admission requires a real utilization measurement and remains unavailable.

### 8. Bounded process-tree reports

`--agents --roots` is opt-in. The reporter builds a PID lookup and a flat child index from the current sample. It cuts links across requested roots, checks parent birth time, and walks without recursion. A missing or reused PID cannot silently become a different process in the same stream. The report includes state, process count, CPU cores, memory bytes, maximum reported GPU utilization and summed VRAM with partial-data flags. No command line, title or working folder is added.

## Hardware specifications

`engine/src/hardware` owns the F6 inventory and the `hogwatch.hardware.v1` schema. It caches one snapshot per inspector, reuses snapshots for 30 seconds when reopening a view and allows one outstanding reader. The UI can keep rendering if a driver times out. The CLI and captures wait for a bounded interval. Neither path launches a helper.

- CPU identification uses supported CPUID leaves. Cache capacities describe individual cache instances. Core clocks from the helper and Linux frequency readings are samples.
- Windows combines local WMI, DXGI, storage queries and optional Radeon ADL data. The helper can supply DDR4 timings on explicitly recognized controllers. Missing information stays unavailable. No speed-to-latency conversion or SPD profile inference takes place.
- Linux reads sysfs, accessible SMBIOS memory records and EDAC. Storage can use read-only NVMe health requests and optional local smartctl results. The report selects individual fields instead of forwarding vendor or driver buffers.
- Storage distinguishes firmware-reported health, NVMe health counters, ATA attributes, device TRIM support and OS discard policy. It sends no discard requests.

## Hardware telemetry

`engine/src/sensors` owns the sensor session, separate from the process sampler. Each window lazily creates a worker. The dashboard tiles, sensor view, configuration preview, fan alerts and room share that worker. At most one request can be outstanding. Switching views keeps history while a consumer is active. Disabling all consumers clears the session and discards any pending response. Pausing stops requests. The desktop also skips polling while minimized. The worker waits between requests. Blocking provider calls cannot delay process sampling, keyboard input or shutdown. An eight-second timeout clears stale readings. A blocked provider must return before the same worker can accept another request. CLI sensor export uses the same provider and exits with an error on timeout.

- The provider collects up to 256 readings. A channel key combines its group, provider and native ID. On disappearance or a changed name, the engine drops that channel's history. The last 120 observations feed the chart. A running mean, minimum and maximum span the continuous session. Readings are samples, so an average weights each observation equally when the interval changes.
- Windows queries DXGI adapter LUIDs and WDDM performance data. Implausible driver limits are omitted. Radeon ADL2 PMLog is optional, loaded from the system directory and queried for active adapter IDs. Only supported [ADL PMLog](https://github.com/GPUOpen-LibrariesAndSDKs/display-library/blob/master/include/adl_defines.h) temperature and power fields are used. Multiple display indices on one card share an ADL ID. WMI services are local and bound to the worker's COM apartment. IPMI NumericSensor units and decimal modifiers are converted before display. Generic ACPI zones stay separate from CPU readings.
- Windows storage discovery checks up to 32 physical disk indices every 30 seconds. Each query opens a metadata-only handle and verifies the NVMe bus before requesting [temperature properties](https://learn.microsoft.com/en-us/windows/win32/fileio/working-with-nvme-devices#temperature-queries). The parser checks the driver byte count, descriptor size and version before reading the variable-length array. Device-wide thresholds apply to the composite channel. No serial numbers or disk contents enter a snapshot.
- `engine/src/iostats` reads network, disk, TCP and Wi-Fi counters on its own worker thread with the same one-request-in-flight and 8-second deadline as the sensors. Latency probes run on one thread per target, only while a view or export asks. Each request keeps them running until the next sample is due plus three seconds, and a request without probes stops them at once. Platform readers wrap each OS interface once, with RAII handles. Parsers for sysfs and procfs text, macOS routing-socket and `tcpstat` records and nl80211 messages are pure functions with fixture tests for truncated, malformed and wrapped input.
- The optional [Windows sensor helper](../providers/windows/) is a separate process. The Rust worker checks for it on every poll. Each connection reads one versioned message of at most 64 KiB and 128 temperature, power or fan channels, with finite group-specific value ranges. A 1.5 second polling deadline prevents a missing or slow helper from blocking the next provider indefinitely. The reader validates the server session and process ID, then requires an elevated token with the same user SID and the `hogwatch-sensors.exe` image; paired builds also require the exact adjacent helper path. It retains the verified process handle and revalidates PID, creation time, image, SID and elevation after reading. Servers that fail policy are rejected. The payload remains untrusted telemetry and the client never sends a command. A same-session squatter can still occupy the predictable pipe name and deny telemetry; setup does not probe or trust listeners. The unpaired image-name trust and lack of runtime image/process-memory attestation are documented in [SECURITY.md](../SECURITY.md). Matching LibreHardwareMonitor WMI identifiers are suppressed when the helper already supplied them. A failed connection clears the helper channels on the next dashboard update.
- Linux enumerates [hwmon](https://docs.kernel.org/hwmon/sysfs-interface.html) and thermal classes. Millidegrees are converted to Celsius. Power uses microwatts from input or average readings. A power cap never substitutes for measured power. [Powercap](https://docs.kernel.org/power/powercap/powercap.html) package power uses energy deltas over monotonic time. Resets, wraps and long gaps drop a sample. Faulted, disabled, malformed or unreadable channels are omitted. A zero RPM report is valid. File descriptors are short-lived, and each sample rediscovers hotplugged devices. The engine never writes sysfs values.
- Both platforms can use [NVML](https://github.com/NVIDIA/go-nvml/blob/main/pkg/nvml/nvml.h) from system driver directories. Resolve functions before initializing and release the library after shutdown. Optional queries are independent. Power is converted from milliwatts. A fan speed in percent is never reported as RPM.
- Hardware JSONL is opt-in. The existing process schema and the dependency-free classification crate are independent of sensor availability.

To add a provider, implement collection inside the platform module. Validate units and native support flags before submitting a reading, supply a distinct source and device key, and keep missing values absent. Test with synthetic inputs and a real device when available.

The F4 dialog in both clients uses `engine/src/sensors/setup.rs`. Coverage considers each enabled group individually. Native GPU, storage or RPM data cannot mask a missing CPU or board reading. The optional Windows pairing script supplies a build-time SHA-256 digest. On confirmation a worker checks the adjacent local executable, rejects reparse points on the opened helper and directory, and holds read-only handles across the Windows approval request. A session mutex limits simultaneous launches. Setup deliberately does not connect to or probe the pipe: its success means only that the verified launch was requested. The normal reader remains the sole source of connection state and must authenticate the server and decode a valid frame before reporting `Connected` or `Empty`. A busy or unverified listener therefore cannot complete setup as a successful connection, although it can still deny service by occupying the predictable name. The CLI, capture modes and preferences do not launch the helper.

## Shared dashboard and Situation Room

The terminal F7 view consumes the same panel visibility flags and sampled frame as the desktop. Its pane rectangles also define mouse targets. Focus, per-pane scroll offsets, workload sort and zoom live in `tui/src/room.rs`. This input context handles no process management actions.

`engine/src/dashboard.rs` stores visible tiles, room panels, startup choice, aliases, pins and RPM thresholds in a size-bounded JSON file. Both frontends apply settings explicitly. An editor merges changed fields against the latest saved file before the atomic replacement. This preserves unrelated edits saved by a second open window. Monitor values and management unlock state never enter the file. Pins and thresholds include the provider ID and original name to avoid following a reused slot. Local warning thresholds inspect the last three samples and leave the provider's alarm flag intact.

`app/src/ui/room/layout.rs` maps the usable rectangle in logical points to cards and panels. Narrow split windows use a lower band for cores and warnings. Very wide windows separate agent and application lists. Small windows use a scrollable stack. The panel matrix test checks all visibility combinations at supported display sizes.

The room starts locked and has no direct termination path. A management selection freezes the process frame while choosing a PID. The existing planner and confirmation modal retain target identities, protection rules, cross-group warnings and descendant ordering. A reviewed group cannot be replaced by a new row after a sort.

The sensor helper accepts no control messages. The desktop can hand off to fixed installed cooling applications after confirmation. Program paths come from OS installation directories. Fan Control configuration filenames must pass validation and remain present at confirmation time. The application is launched directly without a shell. A successful launch records a request only. The controller owns its settings and actual fan behavior.

## Display inventory and placement

`engine/src/displays/` is independent of the process and thermal samplers. A desktop launch probes once. While the map is open it refreshes on a worker with at most one outstanding query. The terminal refreshes on demand and the CLI uses an explicitly bounded stream.

Windows combines GDI monitor rectangles and mode lists with active DisplayConfig paths. A thread-local per-monitor DPI context is restored after probing. Target color information falls back to the older advanced-color query when necessary. X11 uses RandR and the window manager's work area. Without a trustworthy desktop layout, the engine returns no placement. The DRM fallback never treats an advertised mode as active.

The EDID parser checks the base block header and checksum. Model keys omit serial numbers and OS device paths. Panel type can come from an explicit display name, a verified model specification such as the [Samsung Odyssey G60SF](https://www.samsung.com/us/monitors/gaming/27-inch-odyssey-oled-g6-g60sf-qhd-500hz-gaming-monitor-sku-ls27fg602snxza/), or a local per-model override. Color depth and HDR support cannot establish panel type.

`Inventory::plan` uses signed pixel coordinates and skips mirrored areas when choosing a secondary display. A saved model and display number can follow a unique match across renumbering. Identical models rely on the saved number. The desktop applies a plan once at launch or on explicit request. Windows uses the native handle of its own viewport. Dashboard and room launches have separate session-local mutexes. The terminal and JSON preview never move a window.

## Agent reports

`engine/src/report.rs` is the shared entry point for `--agents`. It primes the sampler, ranks visible groups and emits one bounded object per observation. The hardware worker runs independently. Its first response has a 1.2 second wait budget and follow-up samples have a 350 ms budget. A late response cannot satisfy the next temperature check. Checks compare raw values before display rounding. Unavailable counters stay unknown.

Source filtering happens during report construction. No process labels, arguments, paths or conversation metadata are serialized. The full group ID matches the desktop key and the root identity uses PID and a string creation timestamp. Agent churn counts come from all groups even when the output is limited. The readiness loop exits after two consecutive passes or the configured probe bound. With `--with-queue`, the report reads an aggregate snapshot only when it emits a record. A queue read failure marks the summary unavailable. The readiness result always describes the measured machine.

## Local task coordination

`engine/src/queue` is the shared implementation for both binaries and the terminal F5 view. It accepts up to 128 short task IDs and integer costs in millicores, MiB and percentage points of GPU utilization. It has no command or script fields. Tasks and worker names are local metadata. They never appear in agent summaries. A worker supplies its own ID, independent of process attribution.

`Capacity` uses the last primed frame and no saved user thresholds. It subtracts capped reserves from CPU and RAM, five percentage points from GPU headroom, and every live claim from its corresponding resource. The CPU/RAM and GPU/VRAM comparisons are independent. Combined slots require both. A zero GPU and VRAM request previews a 20% and 2048 MiB GPU budget but does not add either to the claim. Each job is admitted against its own explicit costs. A requested counter with no sample yields an unknown estimate. The minimum whole number of tasks that fit across required resources is the current slot estimate. The estimate may count running work twice. It cannot enforce limits on the OS, detect every workload or guarantee future headroom.

Readers open an atomic file snapshot without a lock or any writes. Writers obtain an exclusive handle on Windows or `flock` on Linux on a stable sibling lock file. They load and validate the latest state, expire leases, recheck the operation and atomically replace the JSON file through a synced temporary file. A claim requires a frame within five seconds of the locked snapshot. No worker holds the lock while sampling or running a job. Keep this directory on a local filesystem with reliable locking and replacement semantics.

The first fitting task wins unless the caller requests a particular ID. Lease numbers and row IDs come from the same increasing sequence. Renew, release and finish check the current lease. Requeued tasks receive fresh row IDs so stale cancellation dialogs cannot remove returned work. Expired leases use wall-clock UTC and are projected into read-only snapshots. The next successful mutation persists them. Lease numbers distinguish stale clients, and offer no protection against a participant with access to the queue file. The worker owns retry, shutdown and idempotence.

F5 consumes the shared sampler frame. It refreshes the queue once per second while live and uses an independent worker for mutations. It suppresses process actions and displays only recognized agent classes, group IDs and resource metrics. The dashboard itself never reads the queue unless requested.
