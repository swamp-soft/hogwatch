# Hogwatch reference

[Home](../README.md) · [First run](START.md) · [Monitoring](MONITORING.md) · [Queue walkthrough](QUEUE.md) · [Themes](../themes/README.md)

[Displays](#display-map-and-placement) · [Situation Room](#situation-room) · [Hardware](#hardware-specifications) · [Sensors](#hardware-sensors) · [I/O](#network-and-disk-io) · [Memory](#memory) · [Commands](#usage) · [Queue](#agent-workspace-and-local-queue) · [JSONL](#jsonl-and-privacy) · [Keys](#keyboard-shortcuts)

## Platform coverage

| Platform | Desktop and terminal | Platform features |
|---|---|---|
| Windows x64 | `hogwatch.exe` and `hogwatch-tui.exe` | GPU and dedicated VRAM when available, window responsiveness, separate dashboard and Situation Room windows, and confirmed process actions |
| Linux x86-64 preview | `hogwatch` and `hogwatch-tui` | Read-only procfs monitoring, X11 or Wayland desktop, terminal over SSH, JSONL export. Hardware sensors depend on system drivers and permissions. GPU and VRAM totals use AMDGPU or NVIDIA NVML when available. Per-process GPU usage, window responsiveness and termination are unavailable. |
| macOS preview | `hogwatch` and `hogwatch-tui` | Apple Silicon and Intel. Read-only processes, CPU and system memory, Metal device names, displays, thermal pressure, temperatures, fan speeds, total system power and the CPU queue. No live GPU counters. |

## Window controls

Drag the logo or the status area to move the window. Double-click that area to
maximize or restore. Use the clock menu to change the sampling interval.
Narrow windows keep navigation available as icons with tooltips. F11 toggles
full screen. Start with `hogwatch --native-frame --new-window` for the system
title bar and borders.

## Choose a dashboard

In the terminal, press **F5** for [agents and task slots](#agent-workspace-and-local-queue) or **F7** for the [Situation Room](#situation-room). Both apps have **F4** for sensor setup, **F6** for [hardware specifications](#hardware-specifications), **F8** for [network and disk I/O](#network-and-disk-io) and **F9** for [memory](#memory).

The default view combines process groups, resource usage and live hardware tiles. Click a sensor tile to inspect its channels. A wide window keeps the process table beside the sensor details. A narrow window opens the selected sensor group in the detail view.

Press **F2** or start with `--configure`. Checked tiles appear when a source is available. The editor shows which counters are missing and why. Choose all available tiles, just process counters or just hardware tiles, then adjust individual entries. The desktop **Channels & names** tab lets you label a sensor and pin it to its tile. An offline pin stays offline until the same channel returns or you unpin it.

In the terminal, use **↑/↓** to move, **Space** to toggle, **←/→** to cycle a pin, **Backspace** to clear it, **r** to rename, and **o** to change the startup view. **Enter** saves and **Esc** cancels. In the alias editor the first **Enter** accepts the text. Both apps load `dashboard.json` beside `settings.ini` under `%LOCALAPPDATA%\hogwatch` or `$XDG_CONFIG_HOME/hogwatch` (default `~/.config/hogwatch`). Restart other open windows to load changes.

### Display map and placement

Press **F3** in a desktop window to see the physical arrangement. Select a display on the map or in the list to inspect its current signal, connector, driver modes, color format, HDR status, manufacturer, size and scaling. The green line marks the primary screen. **Here** marks the screen containing most of this window. The map refreshes every five seconds while open. On short windows, switch from **Display map** to **Window placement**.

| Window | Automatic placement |
|---|---|
| Dashboard, including the sensor view | Center on the primary display |
| Situation Room | Fill the work area of the largest other display by pixel count, or the primary if it is the only one |

Choose a destination and position for each window. **Move now** previews the current window. **Apply changes** saves both rules and places this window if its rule changed. Other open windows stay where they are. Dragging or snapping still works. Work areas exclude reported taskbars. Left and right split vertically, top and bottom split horizontally. A half too small at the current scale expands to the work area. An offline destination falls back to automatic placement. Reconnect and reopen to use the saved rule again.

```text
hogwatch --dashboard
hogwatch --room
hogwatch --room --monitor secondary --placement right
hogwatch-tui --display-view
hogwatch-tui --displays --monitor largest --placement left
hogwatch-tui --displays --interval 5 --jsonl 12
```

On Windows, reopening a dashboard or room activates the existing window for that launch mode. Launch options apply when creating a window. Use **F3** to move an existing one, or add `--new-window` for an extra copy. `--monitor` accepts `auto`, `primary`, `secondary`, `largest` or a number from `--displays`. `--placement` accepts `center`, `fill`, `left`, `right`, `top`, `bottom` or `fullscreen`. Overrides last for that launch.

In the terminal, **F3** opens a read-only snapshot. Use **Tab** or **←/→** to switch, **↑/↓** to scroll, **r** to refresh and **Esc** to go back. Both executables accept `--displays` for JSON without opening a window. Each `hogwatch.displays.v1` record contains `seq`, `ts_unix_ms`, `backend`, `note`, `displays` and predicted `placement` for both modes. Missing measurements and unavailable placements are null. `bounds`, `work_area` and `outer` use signed desktop origins. On macOS these coordinates use points and `signal` carries backing pixel dimensions. Windows and Linux report desktop pixel dimensions. `fallback` identifies an unavailable destination and `expanded` a split that was too small. `--jsonl N` streams 1–86400 snapshots. No display serial or device path is exported. Model names and geometry can still identify a setup.

Windows reports the configured refresh rate separately from the driver's whole-Hz mode list at the current resolution. This is a snapshot of the display configuration, independent of frame rate in a game. Color depth describes the output signal. Panel technology appears only when identified or labeled locally. A local label applies to displays of the same model. Hogwatch never changes monitor settings.

X11 uses RandR when available. Window managers may adjust placement. Under Wayland the compositor controls positioning. Readable DRM connectors can still identify displays. Headless or remote sessions can return an empty list.

### Situation Room

```text
hogwatch --room --fullscreen
hogwatch --room --monitor secondary --placement left
```

Press **R** to switch between the room and the desktop dashboard, and **F11** for full screen. Snap a window to a half or corner to change the layout. The room uses the available area after display scaling. **F2 → Situation Room** controls the five panels. Hiding unavailable hardware or a selected panel makes room for the others. An empty agent panel collapses when the other workloads panel is enabled. Both apps honor the saved Situation Room startup choice.

A generic shell or script host such as `wscript` or `bash` can show its worker's executable name alongside the host. Hogwatch leaves the hint out when several launchers or different jobs share a group. Expand a group to review its individual processes before taking action. The hint never changes which processes belong to the group.

| Window | Room layout |
|---|---|
| 3840×2160, 2560×1440, 1920×1080 or one 4K corner | Workloads, core activity and alerts, hardware with a selectable trend |
| 1920×2160 or 1280×1440 | Workloads and hardware above a full-width row of cores and warnings |
| 3840×1080 or 2560×720 | Separate agent and application columns, cores with alerts, hardware |
| Small windows | Vertically scrolling panels |

Click a workload to follow its group through resorting. The short agent ID is the last six hex digits of the full CLI ID. Use the full ID in the selection bar to disambiguate matches. Click the CPU or memory heading to rank both lists. In **Hardware**, switch to **All channels** or select a reading to inspect its graph. App names, script names and your sensor labels may be visible on a shared screen.

**The room opens locked.** Its switch guards management in this view only. The normal dashboard and terminal retain their existing controls. Leaving the room, minimizing, opening configuration or finishing a management session locks it again. Unlocking is a local interaction guard. It grants no OS permissions.

- **Processes** freezes the candidate list. On Windows choose a PID, its tree or a group and review the confirmation. The existing system and launcher protections and PID plus creation-time checks still apply. Linux and macOS process actions remain read-only.
- **Fans → RPM alerts** sets optional minimums for individual fans. Three consecutive low readings trigger a warning. One healthy reading clears it. A missing reading resets the history. Keep alerts off for fans designed to stop at idle. Saved alerts keep sensor sampling enabled even with hidden tiles. Pausing, minimizing or closing the app suspends monitoring.
- **Fans → Cooling controls** can open installed controllers in their standard locations after confirmation. On Windows these include Argus Monitor, AMD Software and Fan Control. On Linux they include CoolerControl and Fancontrol GUI. On compatible Windows installations you can request an existing [Fan Control configuration](https://getfancontrol.com/docs/) from its `Configurations` folder. Starting a controller may apply saved settings. Verify the actual state there. Hogwatch does not write PWM values, modify curves or confirm changes made by another program.

### Terminal Situation Room

Run `hogwatch-tui --room` or press **F7**. Large terminals show five panels across three columns. Smaller terminals use two columns or focus on one panel. Use **Tab** or **1–5** to focus, **↑/↓**, **PgUp/PgDn** or the wheel to scroll, and **Enter** or a double-click to zoom. **c** and **m** sort workloads by cores and memory. **F2** sets panel visibility, **F4** checks sensor coverage, **F5** opens the queue and **F6** opens specs. **Esc** leaves zoom or returns to the dashboard. The terminal Room is read-only.

## Hardware specifications

Press **F6** or run `hogwatch-tui --hardware-view memory`. Switch pages with **1–6** or **←/→**, refresh the snapshot with **R** and go back with **Esc**. Opening the view does not prompt for elevation.

| Page | What to look for |
|---|---|
| **1** Overview | CPU, graphics, board, memory and drive summaries. The live strip keeps updating independently of the snapshot. |
| **2** CPU | CPU identification, family, model, stepping, topology, socket, caches, features and clock samples. |
| **3** GPU | Per-adapter PCI identity, driver, dedicated and shared limits, link and vendor-reported memory details. |
| **4** Board | Manufacturer, product, revision and BIOS version and date. |
| **5** Memory | Slots, per-module part numbers, capacities, ranks, configured data rates, voltage and supported live controller timings. |
| **6** Storage | Physical disks, firmware, health, NVMe SMART, ATA failure prediction and attributes, device TRIM support and OS policy or discard limits. |

Fields depend on the hardware, permissions and driver. Firmware clocks and DIMM data rates describe configuration. The optional Windows helper can also sample core clocks and read active DDR4 timings on supported AMD Vermeer controllers. Connect it with **F4**, then refresh **F6**. Missing timings are never inferred from a DIMM speed or a part number. Linux reads accessible sysfs, DMI and EDAC fields. Guest systems often hide the physical host.

A drive’s TRIM support and OS settings do not establish when a discard last ran. NVMe percentage used is a vendor endurance estimate. Raw ATA attributes are vendor-specific. No benchmark, self-test or TRIM is started.

Both binaries accept `--hardware` for a single `hogwatch.hardware.v1` JSON snapshot. Review it before sharing. Model and part numbers, firmware and bus locations can identify a configuration. Serial numbers, device paths and machine names are excluded.

## Hardware sensors

Press **S** from the dashboard or use `hogwatch --sensors` or `hogwatch-tui --sensors`. **Esc** returns to the dashboard. On Windows add `--new-window` to open another desktop instance.

**F4** or **Sources** shows the current reading, channel count and provider for each main group. Open it directly with `hogwatch --sensor-setup` or `hogwatch-tui --sensor-setup`. GPU or storage readings can be live while CPU and board temperatures are missing. On Windows, check the helper status. When the helper is offline, click **Connect helper** on the dashboard or in the Situation Room. Review the executable, then select **Start helper**. An unpaired installation shows setup guidance and disables the launch button. In the terminal press **C**, review the file and confirm with **Y** once the question has been on screen for 0.2 seconds. Only the read-only helper requests administrator access. It exits after 90 seconds without a reader.

The overview defaults to the hottest reading for each temperature group and the fastest fan or pump. A fan with a warning takes priority unless a channel is pinned. A GPU hotspot, core and memory sensor can all report different temperatures. Check the name when comparing tools. Power tiles select one channel per group, preferring CPU package and GPU board power. Component, rail and package readings can overlap. Hogwatch never adds them to estimate wall power. PSU readings require an exposed sensor on a metered supply.

Rows show the latest reading, minimum, arithmetic mean and maximum since sampling began or stats were reset. Trends retain 120 samples. Click a row and hover over the chart to inspect samples. On short windows click the row again to collapse the chart.

- **Space** pauses updates. Use **Reset stats** or terminal **r** to start a fresh range. Select a group or use terminal **Tab** and **Shift+Tab** to filter the list. Other channels keep updating. In the terminal, **i** changes interval and the arrows or wheel scroll.
- **Windows** reads GPU temperatures and RPM through WDDM. AMD ADL can add Radeon junction, memory and power readings. Windows storage can supply NVMe temperatures. Firmware can expose ACPI zones and IPMI sensors. Open **Sources** to inspect active providers.
- **Optional Windows helper**. Build `hogwatch-sensors.exe` separately with .NET 10 and LibreHardwareMonitorLib for CPU temperature and power, board temperatures and fan speeds on compatible systems with PawnIO. To enable the F4 connection button, run `.\providers\windows\Build-Sensors.ps1` from the repository root, then use the executables under `target\release`. Standard archives support an independently started helper. Keep both Rust apps running as your normal user. The client verifies the helper's elevated same-user process token, image identity and process lifetime; paired builds also check the exact adjacent path. Servers that fail policy are rejected. Setup reports only a launch request, and the normal reader must accept an authenticated, valid frame before reporting a connection. A same-session squatter can still occupy the predictable pipe name and deny telemetry; the unpaired manual flow retains elevated same-user image-name trust. See [`providers/windows/`](../providers/windows/README.md) for the local launcher, prerequisites and limitations, and the [security notes](../SECURITY.md) for sidecar and runtime-attestation boundaries. An existing LibreHardwareMonitor or Open Hardware Monitor WMI provider can also supply readings.
- **macOS** reports system thermal pressure as a categorical state when available. Apple silicon adds die, board, storage and battery temperatures from the HID event system. Every Mac with an SMC adds fan speeds and total system power. Intel Macs add the SMC's CPU, GPU and enclosure temperatures. Sensors that share a name are numbered, such as `PMU tdie3 · 1` and `PMU tdie3 · 2`. No reading needs elevated rights or a prompt. Apple does not document these interfaces, so a macOS update can remove channels. Hogwatch reads them only.
- **Linux** reads hwmon temperatures, limits, alarms, RPM and measured or averaged power. It also reads thermal zones and derives CPU package watts from consecutive readable powercap energy counters. A VM, container or WSL instance may expose no host sensors.
- **NVIDIA**. An installed NVML driver can supply GPU temperature, watts and measured fan RPM on both platforms. Some drivers report a percentage only. Hogwatch never converts it to RPM.
- **Missing readings**. A reported zero fan speed is valid. An absent channel disappears and loses its history. Multiple sources may expose the same probe. A numbered board sensor or tachometer does not identify its physical header. Name it only after checking the board.

Log hardware during a workload with one JSON object per sample, independent of the process stream.

```text
hogwatch-tui --sensors --interval 1 --jsonl 60 > sensors.jsonl
```

Each object has `seq`, completion time `ts_unix_ms`, `helper`, `helper_board` and a `sensors` array. The array can be empty. The helper status is `not_applicable` on Linux and macOS. On a Mac, `thermal_state` can be populated even with an empty `sensors` array. On a virtual machine, `virtual_machine` holds the nullable `vendor` and `product` the firmware or hypervisor reports, such as `Amazon EC2` and an instance type. The field is absent on physical hardware. Each channel has a source-specific `id`, `source`, `name`, `group`, `unit` (`celsius`, `rpm` or `watts`), `value`, nullable provider limits `high` and `critical`, and a provider `alarm` flag. Device names can identify hardware. Local aliases and RPM alert preferences stay out of the raw export.

## Network and disk I/O

Press **F8**, click the **I/O** button or a Network or Disk tile, or start with `hogwatch --io` or `hogwatch-tui --io`. **Esc** returns to the dashboard. The page leads with throughput: network down and up in bits per second, and disk read and write in bytes per second.

- **Network.** One row per interface that is up, except loopback: down and up rates, packets per second, utilization of the link speed, link speed, MTU, and errors and drops since the page opened. Virtual adapters, VPN tunnels and switch ports are listed and dimmed. Their traffic repeats what a physical interface carries, so totals count physical interfaces only. An adapter that has never carried a byte is hidden.
- **Disks.** One row per physical disk: read and write bytes and operations per second, average latency per operation, busy time and queue depth. Windows reads the disk performance counters of `\.\PhysicalDriveN` with a handle that has no read or write access. Linux reads `/proc/diskstats` for whole disks and skips partitions, loop, RAM and zram devices. macOS reads the IOKit block storage statistics, which have no busy time or queue depth. The model comes from the device's product name.
- **Latency.** Round trip, loss, p95 and jitter (the RFC 3550 smoothed difference between consecutive round trips) over the last 60 probes to the default gateway and the first DNS resolver. A VPN's next hop often never answers, so the gateway is the local router's when another route has one. Add up to six targets of your own on the page: an IP address or a host name. In the terminal **a** adds one, **Tab** picks one and **x** removes it. Targets are saved in `dashboard.json`.
- **TCP.** Segments sent, the share retransmitted, resets sent, established connections reset and failed connection attempts, per second, for the whole machine. macOS counts resets only together with SYN and FIN, so it shows no resets-sent figure.
- **Wi-Fi.** Signal in dBm, rates, channel, band and PHY. Windows uses the WLAN service and falls back to the adapter's link speeds where location access is off. Linux asks nl80211 the way `iw dev <name> link` does, without root. macOS uses CoreWLAN.

**Probes are the only traffic Hogwatch sends.** Each target gets one 32-byte ICMP echo a second, with a one-second timeout, and only while the I/O page is open, the **Latency** tile shows, or an `--io` export runs. They stop when you leave the page, another view covers it, or you turn the tile off. The Latency tile is off until you turn it on with **F2**. Windows uses the ICMP helper API. Linux and macOS use unprivileged ICMP sockets. Where Linux refuses them (`net.ipv4.ping_group_range`), a TCP handshake to port 53 (resolver) or 80 (others) measures the round trip, and the page labels it TCP.

**Privacy.** Hogwatch reads no per-connection, per-process or remote-address network data, and no SSID, BSSID, MAC address, serial number, volume label or path. The gateway and resolver appear as "gateway" and "DNS resolver"; their addresses are never shown or exported. Only a target you typed appears as typed. Interface names are the adapter names you see in the OS, which you may have customized.

Stream the same numbers as NDJSON:

```text
hogwatch-tui --io --interval 1 --jsonl 60 > io.jsonl
hogwatch-tui --io --no-probes --jsonl 60 > io.jsonl     Counters only, no probe traffic
```

Each object starts with `seq`, `ts_unix_ms`, `interval_ms` and `totals`: `net_rx_bps`, `net_tx_bps` (bits per second, physical interfaces), `disk_read_bps`, `disk_write_bps` (bytes per second) and `disk_read_iops`, `disk_write_iops`. Then:

| Field | Contents |
|---|---|
| `network` | `name`, `media` (`ethernet`, `wifi`, `cellular`, `tunnel`, `virtual`, `other`), `virtual`, `mtu`, `link_bps`, `rx_bps`, `tx_bps`, `rx_pps`, `tx_pps`, `rx_errors`, `tx_errors`, `rx_drops`, `tx_drops` (during the interval) and `utilization_pct` |
| `disks` | `device`, `model`, `kind` (bus), `read_bps`, `write_bps`, `read_iops`, `write_iops`, `read_latency_ms`, `write_latency_ms`, `busy_pct`, `queue_depth` |
| `probes` | `label`, `role` (`gateway`, `dns_resolver`, `custom`), `method` (`icmp` or `tcp`), `sent`, `received`, `loss_pct`, `rtt_ms` with `last`, `min`, `avg`, `max`, `p95`, and `jitter_ms`. Absent with `--no-probes`. |
| `tcp` | `out_segs_per_s`, `retrans_per_s`, `retrans_pct`, `resets_sent_per_s`, `estab_resets_per_s`, `attempt_fails_per_s` |
| `wifi` | `interface`, `signal_dbm`, `quality_pct`, `rx_mbps`, `tx_mbps`, `channel`, `band`, `phy` |

Rates need two samples, so the stream waits one interval before its first object. A value the OS doesn't report is `null`. Counter wraps are handled; a counter reset skips that interval.

## Memory

Press **F9**, click the **Paging** tile, or run `hogwatch --memory` or `hogwatch-tui --memory`. **F9** or **Esc** returns to the dashboard. The page shows machine-wide memory: RAM, file cache, kernel memory, commit, pagefiles or swap with paging rates, and memory per graphics adapter, each with up to 300 samples of history. Nothing needs elevated rights. Rates cover the last interval. A rate stays empty until the second sample, after a counter reset, and where the OS has no such counter. Sizes use the same binary units as the rest of Hogwatch. Throughput uses decimal `kB/s`, `MB/s` and `GB/s`.

The **Paging** dashboard tile shows paging reads plus writes per second, with direction, operations and hard faults below. Hide it in **Configure** (**F2**). The Situation Room has no Paging panel.

| Area | Windows | Linux | macOS |
|---|---|---|---|
| Cache | Standby and modified lists (Task Manager's *Cached*) and the system cache working set. Cache faults, copy-read hit ratio, lazy-writer writeback, logical file reads and writes | `Cached` plus `Buffers`, with dirty, writeback and shared memory. Reads into the cache (`pgpgin`), writeback (`nr_written`) and newly dirtied pages | File-backed and purgeable pages. File page-ins and page-outs, object cache hit ratio |
| Compressed | Working set of the Memory Compression process | Zswap pool | Pages the compressor occupies |
| Kernel | Paged and non-paged pool and driver code | Slab, kernel stacks and page tables | Wired memory |
| Commit | Commit charge and limit | `Committed_AS` and `CommitLimit` | None. macOS has no commit limit |
| Paging | Size, use and peak of each pagefile by drive letter. Page reads and writes as operations and bytes. Memory-mapped files count too, and every page read is a hard fault | Swap areas as `partition N` or `file N`. Pages swapped in and out as bytes, major faults, zswap stores and loads | One swap pool from `vm.swapusage`. Compressed pages swapped in and out, compressions and decompressions. File page-ins count as hard faults |
| GPU memory | Dedicated and shared use of each adapter across all processes, against the sizes DXGI reports | AMDGPU VRAM and GTT, NVIDIA NVML VRAM | `IOAccelerator` statistics: unified memory the GPU uses on Apple silicon, against Metal's working-set limit, and VRAM on Macs with AMD graphics |

Not every counter exists everywhere. Linux counts swapped pages, not I/O operations, so its paging operation rates are null. Only Windows has system-wide logical file I/O and cache faults. Windows reads into the cache arrive as paging reads, so `cache_fill_bytes` is null there.

Log memory with one JSON object per sample, independent of the process stream. The first object already carries rates over a full interval.

```text
hogwatch-tui --memory --interval 1 --jsonl 60 > memory.jsonl
```

| Field | Meaning |
|---|---|
| `seq`, `ts_unix_ms`, `interval_ms` | Sample number from 1, completion time in Unix milliseconds, and the measured interval the rates cover |
| `ram` | `total`, `available` and `used` bytes |
| `cache` | Bytes by part. `cached` is the headline. Platform parts are `standby`, `modified` and `system_working_set` on Windows, `buffers`, `page_cache`, `dirty`, `writeback` and `shared` on Linux, and `file_backed` and `purgeable` on macOS |
| `compressed` | Bytes, or null |
| `kernel` | Bytes by part: `paged_pool`, `nonpaged_pool` and `drivers`, or `slab`, `kernel_stack` and `page_tables`, or `wired` |
| `commit` | `used` and `limit` bytes, or null |
| `swap` | Array of `label` (a drive letter such as `C:`, `partition 1`, `file 1` or `swap`), `size`, `used` and nullable `peak` bytes |
| `gpus` | Array of `name` and nullable `dedicated_used`, `dedicated_total`, `shared_used` and `shared_total` bytes |
| `rates` | Per second, each nullable: `faults`, `hard_faults`, `page_in_ops`, `page_in_bytes`, `page_out_ops`, `page_out_bytes`, `cache_faults`, `cache_hit_ratio` (0 to 1), `cache_fill_bytes`, `writeback_bytes`, `dirtied_bytes`, `file_read_bytes`, `file_write_bytes`, `file_read_ops`, `file_write_ops`, `compressions`, `decompressions` |

The export holds no process names, file paths or user names. Pagefile and swap paths are reduced to a drive letter or a kind and number. Adapter names are the models `--hardware` already reports.

## Process grouping

The most complete detection rules run on Windows. Group names and ownership are inferred from available process metadata.

- **Agents:** Claude Code sessions (by name, live status, and working folder), Antigravity conversations, Codex (CLI, app-server daemon, desktop), Mistral Vibe, Gemini CLI, Cursor Agent, and local model servers (Ollama, llama.cpp, LM Studio, vLLM). Shells, builds, scripts, and watchers spawned by an agent roll up to that agent through arbitrary shell depth; nested agents form their own groups.
- **Games:** Detected from Steam, Epic Games, GOG Galaxy, Xbox, and Riot install roots plus known titles.
- **Apps, Background & Windows:** Merged app families (`Firefox`, `VS Code`, `Discord`, `Steam`), Session-0 background services, and Windows OS infrastructure kept separate from user apps.
- **Wrappers:** A group started through a pass-through wrapper is named after the command it runs. `timeout 3600 ffmpeg -i in.mkv out.mp4` forms an `ffmpeg` group, and the wrapper's own row reads `timeout · ffmpeg`. Hogwatch reads `timeout`, `nice`, `nohup`, `env`, `stdbuf`, GNU `time`, `ionice`, `taskset`, `chrt`, `setsid`, `flock`, `caffeinate`, `xvfb-run`, `sudo` and `doas` with each tool's own option rules, through up to four nested wrappers. Arguments it can't parse, free-text option values such as `time -f`, `sudo -p` and `xvfb-run -s` (a process can report its arguments as one string, so where such a value ends can be unknown), and Windows' own `timeout /t` pause keep the wrapper's name. Only names change: a wrapper keeps its own role for alerts and End.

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

## Themes and display comfort

Hogwatch includes nine palettes: hog (the default), airceo, then the seven shared with Pirogue. Cycle with **Ctrl+T** on the desktop or **p** in the terminal. For custom files, OLED settings and shared colors see the [theme guide](../themes/README.md).

## What It Detects

Alerts are heuristics. Inspect the process and its work before taking action. Similar alerts are grouped.

| Code | What it catches |
|---|---|
| **`RUNAWAY`** | Eligible tools at least 2 hours old averaging at least 0.5 CPU cores (critical at 1.0) over the last 10 minutes or the shorter observed history |
| **`MEMORY`** / **`GROWING`** | High private commit (≥4 / 8 GB, 2× for browsers/content/local LLMs) or rapid 10-min growth (≥1 GB) |
| **`HANDLES`** / **`THREADS`** | Sustained 10-minute handle/thread leaks (+1,500 handles or +100 threads) or extreme totals (system processes exempt) |
| **`HUNG`** | Windows GUI unresponsive for 10 seconds (critical at 60), or a shell, runtime or build at least 30 minutes old averaging ≥0.4 cores with no measured I/O across at least 9 minutes. Compute-only jobs can trigger this warning. |
| **`LEAKED`** / **`ORPHAN`** / **`SWARM`** | Orphaned CLI pipelines, leaked `tail -F` / `Get-Content -Wait` watchers, and watcher swarms |
| **`SECURITY`** / **`KNOWN BAD`** / **`TEMP DIR`** | Core Windows image names (`svchost.exe`, `csrss.exe`, `dllhost.exe`, etc.) running outside `%SystemRoot%` (Critical, never shielded), protected names with unknown paths (Warn, not shielded), suspicious encoded/LOLBin spawns, 16 known crypto-miner names, and `%TEMP%`/`Downloads` executables |
| **`GPU`** | Heavy GPU utilization (≥30%) by non-game, non-browser, non-content, non-agent processes (with driver VRAM sanity checks) |


## Usage

Windows process actions show a confirmation with a fixed set of targets. A successful request can precede actual exit. Each target is checked against its original PID and creation time. Linux and macOS process controls are read-only.

### Desktop GUI (`hogwatch`)

```text
hogwatch                             Open the desktop window (activates existing instance)
hogwatch --dashboard                 Open the dashboard regardless of saved startup view
hogwatch --room --fullscreen         Full-screen Situation Room
hogwatch --display-settings          Open the display map and window placement controls
hogwatch --configure                 Configure dashboard tiles and startup
hogwatch --sensors                   Inspect hardware readings and trends
hogwatch --io                        Network and disk throughput, latency, TCP and Wi-Fi (F8)
hogwatch --memory                    Inspect RAM, cache, commit, paging and GPU memory
hogwatch --theme oled                Launch with a built-in or custom theme (e.g. oled, nord, daylight)
hogwatch --list-themes               List all built-in and custom themes
hogwatch --export-theme oled f.ini   Write a commented custom theme template based on `oled`
hogwatch --interval 2                Choose 0.5, 1, 2 or 5 seconds between samples
hogwatch --new-window                Allow opening an additional window
hogwatch --tui                       Launch hogwatch-tui (new console on Windows)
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
hogwatch-tui --configure             Edit dashboard preferences
hogwatch-tui --display-view          Inspect a display snapshot
hogwatch-tui --displays              Display details and predicted placements as JSON
hogwatch-tui --sensors               Inspect sensor channels
hogwatch-tui --io                    Network and disk throughput, latency, TCP and Wi-Fi (F8)
hogwatch-tui --io --jsonl 60         Stream 60 NDJSON I/O samples (add --no-probes for no traffic)
hogwatch-tui --memory                Inspect RAM, cache, commit, paging and GPU memory
hogwatch-tui --memory --jsonl 60     Stream 60 NDJSON memory samples to stdout
hogwatch-tui --sensor-setup          Inspect available providers and gaps
hogwatch-tui --agent-view            Open live agents, capacity and local tasks
hogwatch-tui --room                  Open the terminal Situation Room
hogwatch-tui --hardware-view cpu      Open hardware specifications
hogwatch-tui --hardware              Read a hardware inventory as JSON
hogwatch-tui --queue status          Inspect tasks and estimated slots as JSON
hogwatch-tui --agents                One compact JSON report for an agent
hogwatch-tui --jsonl 300             Stream 300 NDJSON process snapshots to stdout
hogwatch-tui --tui-shot out.txt      Capture a live TUI frame (add --ansi for TrueColor)
hogwatch-tui --help                  Show CLI help
hogwatch-tui --version               Show version
```

### Agent workspace and local queue

**Onboard a worker.** Run `hogwatch copy-agent-prompt` and paste the resulting message into the agent session. The prompt points to the local executable and starts with two read-only checks. It contains no telemetry, queue contents or user settings. Use `--portable` to omit the executable path before sharing it with another machine.

```text
hogwatch copy-agent-prompt
hogwatch-tui copy-agent-prompt --portable
hogwatch-tui copy-agent-prompt --print
```

On Windows the command uses the system clipboard. On macOS it uses `/usr/bin/pbcopy`. Linux uses `wl-copy`, `xclip` or `xsel` from `/usr/bin`. For SSH or a clipboard-free preview, use `--print`. This writes only the message to stdout. The flags can be combined.

**For coding agents** — Read [`agents/AGENTS.md`](../agents/AGENTS.md) or run `hogwatch-tui --agent-guide` for a self-contained worker guide. Each platform archive includes the file. Point workers at it or merge the relevant guidance into an existing project’s instructions.

Run `hogwatch-tui --agent-view` or press **F5**. The left pane ranks detected agent groups by CPU or memory. The right pane shows waiting tasks, the resource limiting each task, and each worker’s progress and remaining lease time. Smaller terminals stack the panes or show one at a time. Worker IDs are supplied by cooperating tools. Hogwatch makes no assumption about which process owns a task.

| Key | In the agent workspace |
|---|---|
| **Tab**, **←/→** | Switch between agent groups and tasks. |
| **↑/↓**, **PgUp/PgDn**, **Home/End** | Select a row. A manual agent selection follows its ID across rank changes. **Home** follows the top group again. |
| **c**, **m** | Rank by CPU cores or working memory. |
| **[** and **]** | Preview a different budget per task. The choice applies to the next task you add. |
| **g** | Switch between the GPU and Standard presets. |
| **a** | Add a task. Use **Tab** or **↑/↓** to change ID, CPU cores, RAM, VRAM and GPU percent. |
| **Enter**, **e** or **F2** | Edit a selected waiting task. Type to replace a field or use **←/→** to position the cursor. **Enter** saves and **Esc** discards the draft. |
| **Delete** or **d**, then **Y** | Delete the selected waiting task after review. **Y** counts once the question has been on screen for 0.2 seconds. A worker must release or finish a claimed task. |
| **F4**, **Space**, **Esc**, **q** | Inspect sensors, pause the view, go back or quit. Pausing does not stop a lease clock. |

| Preset | Logical cores | RAM (MiB) | GPU (%) | Dedicated VRAM (MiB) |
|---|---:|---:|---:|---:|
| Light | 0.25 | 256 | 0 | 0 |
| Standard | 1 | 1024 | 0 | 0 |
| Build | 2 | 4096 | 0 | 0 |
| Large | 4 | 8192 | 0 | 0 |
| GPU | 1 | 2048 | 20 | 2048 |

**What a slot means.** Each slot is one more task of the selected size that appears to fit now. Hogwatch keeps 10% of logical cores and 10% of physical memory in reserve, capped at one core and 1024 MiB. It subtracts all outstanding claims from measured headroom, even for work that may already be consuming resources. It divides each remaining resource by its requested amount and rounds the smallest result down. An explicit GPU budget reserves percentage points of utilization. Hogwatch also leaves five percentage points free. GPU and VRAM costs are independent. A zero cost skips just that check. A missing required reading yields `null`.

**Reading F5.** CPU + RAM and GPU + VRAM show how many additional tasks fit each pair of resources. Combined is the smaller of the two counts when both are known. A CPU-only profile previews a reference GPU workload of 20% and 2048 MiB alongside it. The preview does not change what a CPU-only claim needs. For example, three CPU slots and two GPU slots give two combined slots. Utilization is a recent sample, so the estimate can change between status and claim.

Windows uses the busiest engine on the primary adapter. On Linux, the sampler uses device zero if NVIDIA NVML reports utilization, otherwise the AMDGPU device reporting the most VRAM at startup. VRAM belongs to that same device. Linux hides per-process GPU columns. On macOS, unavailable live GPU counters also make GPU and combined slot estimates unavailable.

**Coordination is local to one user on one machine.** A worker claims a task, runs its own work and reports back. Hogwatch never executes queue entries, controls the worker or enforces resource limits. Use short opaque IDs with no paths, commands or secrets. IDs are case-sensitive, 1–48 ASCII letters, digits, dots, hyphens or underscores and must start with a letter or digit. There are at most 128 tasks.

```text
hogwatch-tui --queue status --cores 1.5 --memory-mib 2048 --jsonl 3 --interval 1
hogwatch-tui --queue add build-a --cores 2 --memory-mib 4096
hogwatch-tui --queue add gpu-a --cores 1 --memory-mib 2048 --gpu-pct 25 --vram-mib 4096
hogwatch-tui --queue status --gpu-pct 25 --vram-mib 4096
hogwatch-tui --queue claim --worker worker-1 --ttl 300
```

Both executables accept `--queue` as the first argument. Status returns `hogwatch.queue.v1` with `capacity`, `estimate`, `slots` (`cpu`, `gpu`, `combined` and the GPU budget), waiting and claimed counts, `tasks` and the first fitting task in `next`. Multiple tasks can fit individually without fitting together. Claiming rechecks capacity under the queue lock. To claim exactly the row you reviewed, use `--queue claim build-a --id ID --worker worker-1` with the numeric `id` from add or status. If the budget changes or the name is reused, this returns **5**. Omitting `--id` accepts the current revision of that name. An unnamed claim selects the first waiting task that fits. Only begin work on exit **0** with a valid claim receipt. Keep the returned `task`, `lease` and `expires_unix_ms` values.

```text
hogwatch-tui --queue renew TASK --lease N --progress 50
hogwatch-tui --queue finish TASK --lease N
hogwatch-tui --queue release TASK --lease N
hogwatch-tui --queue edit TASK --id ID --name build-b --cores 0.5
hogwatch-tui --queue delete TASK --id ID
```

Replace `TASK`, `N` and `ID` with the task ID, lease number and pending row’s numeric `id` respectively. Renew before expiry. Leases default to 300 seconds and accept `--ttl 10` through `--ttl 86400` on claim or renewal. Progress is optional and cannot decrease. Finish removes the task. Release or expiry returns it to the tail. Expiry cannot stop the old worker, so make retries safe and stop work if renewal fails.

Only waiting tasks accept `edit` and `delete` (also called `cancel`). Supply `--id` to reject stale selections. Edits preserve queue position and omitted fields. A change returns a fresh numeric `id`. Use that new value for the next edit or delete.

Queue exit codes are **0** success, **1** storage or sampling error, **2** invalid arguments or progress, **3** busy or empty, **4** missing or stale capacity, and **5** conflict, missing task or full queue. The queue stores IDs, estimates and claims in `queue-v1.json` beside the settings file. Only trusted local participants should share it. Status, F5 and terminal captures can include task and worker IDs. Use `--agents --with-queue` for a summary without those IDs.

### Coordinating agents and builds

Use `hogwatch-tui` for synchronous results, especially in PowerShell. Both binaries accept `--agents` without opening a window or entering terminal mode. The default is one JSON object. A stream emits one object per sample and flushes each line.

```text
hogwatch-tui --agents --top 5 --sort memory
hogwatch-tui --agents --jsonl 60 --interval 1 --top 3
hogwatch-tui --agents --min-idle-cores 3 --min-free-mib 4096 --max-builds 0 --until-ready 30 --no-sensors
hogwatch-tui --agents --max-gpu-c 80 --min-vram-mib 2048
```

A PowerShell worker can defer its build when the machine is busy.

```powershell
$report = hogwatch-tui --agents --min-idle-cores 2 --min-free-mib 2048 --max-builds 0 --until-ready 15 --no-sensors
$code = $LASTEXITCODE
if ($code -eq 0) {
    cargo build --locked
} elseif ($code -in 3, 4) {
    ($report | ConvertFrom-Json).check
} else {
    throw "Hogwatch could not check capacity. Exit code $code."
}
```

| Option | Contract |
|---|---|
| `--top N`, `--sort KEY` | Limit each list to 1–100 entries, default 5. Sort workloads by `cpu` (default), `memory`, `gpu` or `vram`. Totals and change counts cover all visible groups. |
| `--jsonl N`, `--interval S` | Stream 1–86400 reports. Intervals are 0.5, 1, 2 or 5 seconds. Exit status uses the final report. |
| `--min-idle-cores N`, `--min-free-mib N`, `--min-vram-mib N` | Require idle CPU capacity, available RAM or free dedicated video memory. CPU accepts fractional logical cores. |
| `--max-builds N`, `--max-agents N` | Limit concurrent visible build processes or agent groups. Counts depend on process visibility and classification. |
| `--max-cpu-c N`, `--max-gpu-c N`, `--max-board-c N` | Require the hottest reading in the group to be at or below the chosen Celsius limit. Unavailable data cannot pass. |
| `--roots PID[,PID…]` | Add `roots` with CPU cores, summed process memory, peak per-process GPU percent and summed known VRAM for up to 64 process trees. Each process counts toward the nearest named root. A missing or reused PID stays unavailable for the rest of the stream. GPU data may be partial or null. |
| `--with-queue` | Add local counts, available capacity and a Standard slot estimate under `queue`. An unreadable queue reports `unavailable`. The readiness check remains independent. |
| `--no-sensors` | Skip hardware probes. Incompatible with temperature checks. |
| `--until-ready N` | Wait for two consecutive passing reports within 2–86400 probes. Requires a check. Mutually exclusive with `--jsonl`. Emits only the last report. Probe counts include cached controller readings. |

Exit **0** means ready or unchecked, **1** means sampling or output failed, **2** means invalid options, **3** means at least one limit failed or the ready streak was too short, and **4** means required counters were missing. When checks fail and other data is missing, **3** takes precedence. Inspect `check.insufficient` and `check.unknown`. This observation reserves no resources. Use the local queue to coordinate participating workers.

The `hogwatch.agents.v1` report contains `seq`, `ts_unix_ms`, `machine`, `hardware`, `check`, `agent_totals`, `changes`, `agents`, `other`, `other_count`, `alerts` and `alert_count`. `changes` is null on the first observation. Later it counts newly seen and departed agent groups. Workloads include an opaque 16-digit hex ID, tool counts, CPU in logical cores, memory in bytes, optional GPU values, and busiest process identity. Use the PID together with its creation time, encoded here as a decimal string. Treat IDs as local to a machine and boot. Reports omit process names, command lines, paths and session titles. They still reveal activity, process IDs and resource use.

Hardware status is `live`, `empty`, `unavailable` or `disabled`. Metrics use `_c`, `_rpm` and `_w` suffixes and retain their source. The agent CLI ignores local display preferences. Missing metrics are absent. Thermal checks use unrounded measurements. Summary values are rounded for display.

### JSONL and privacy

`hogwatch-tui --jsonl N` emits one object per visible process per successful sample after an initial warmup. `seq` starts at 1 and may skip failed samples. `ts_unix_ms` is the sample's UTC time in Unix milliseconds. Use `(pid, create_time)` together within a machine and boot. Read `create_time` as a 64-bit integer in 100 ns ticks since 1601 UTC. Linux converts boot time and kernel start ticks to the same unit. macOS converts the process start timestamp to that unit. JavaScript numbers can lose precision.

| Fields | Meaning |
|---|---|
| `pid`, `ppid`, `image`, `group`, `label`, `owner`, `role`, `tool` | Process, observed parent, and inferred identity. A parent may have exited. |
| `cpu`, `cpu_10m` | Logical cores during the last interval and over up to 10 minutes of observed history. Divide by logical CPU count and multiply by 100 for machine percentage. |
| `mem`, `commit`, `ws` | Bytes. Windows uses private working set, private commit, and working set. Linux uses anonymous RSS, anonymous RSS plus swap, and RSS. On macOS use the platform notes in [Monitoring](MONITORING.md). |
| `gpu`, `vram` | Busiest process engine in percent and dedicated bytes across adapters. Missing or implausible readings are null. The UI shows the busiest observed member for group GPU. |
| `handles`, `threads`, `handle_delta_10m`, `thread_delta_10m` | Counts and signed changes. Growth counters stay zero until 90% of the window is available. Linux counts visible file descriptors. The macOS provider has no handle counts. Inaccessible descriptor counts and changes are null. |
| `io_read`, `io_write` | Cumulative bytes transferred. Linux uses `rchar` and `wchar`. macOS uses available disk I/O byte counters. Denied counters are null. |
| `age_secs`, `hung_secs`, `orphaned` | Age and observed window hang duration in seconds, plus a parent-missing indicator. Linux and macOS have null hang duration. |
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
| Configure dashboard | `F2` | `F2` or `,` |
| Displays | `F3` map and placement | `F3` snapshot |
| Sensor setup | `F4` | `F4` |
| Agent workspace | `--queue` CLI | `F5` or `--agent-view` |
| Hardware specifications | `F6` | `F6` or `--hardware-view` |
| Situation Room / full screen | `R` / `F11` | `F7` or `--room`, terminal controls full screen |
| Hardware sensors | `S` | `s` |
| Network and disk I/O | `F8` or `--io` | `F8` or `--io`; `a` add target, `Tab` pick, `x` remove, `r` reset |
| Memory | `F9` or `--memory` | `F9` or `--memory` |
| Filter (name, cmdline, path, group subtitle, flag, PID) | `Ctrl+F` | `/` or `Ctrl+F` |
| Navigate rows | `↑` / `↓` | `↑` / `↓`, `j` / `k`, `PgUp` / `PgDn`, `Home` / `End` |
| Select / expand / collapse group | Click selects; chevron, double-click, `→` / `←` / `Enter` expand and collapse | Click selects; chevron, double-click, `→` / `l`, `←` / `h`, `Enter` |
| Switch category tab | Click tabs, `Tab` / `Shift+Tab` | `1`–`7`, `Tab` / `Shift+Tab` |
| Sort & reverse | Click column headers | `c` CPU, `m` Mem, `g` GPU, `v` VRAM, `n` Name, `r` reverse |
| Toggle `Now` / `10-min avg` | Toolbar button | `t` |
| Pause / Resume | `Space` | `Space` |
| Cycle theme (incl. OLED shift) | `Ctrl+T` or header dropdown | `p`, `Ctrl+T`, or header pill |
| Compact telemetry bar / Inspect / Alerts | Header buttons | `z` compact, `d` inspect, `a` / `A` alerts |
| End process / End tree / End group / Flagged | `Del`, `Shift+Del`, right-click menu, Detail/Alert buttons | `x` / `Del`, `X` / `Shift+Del`, `K`, `F` |
| Select several rows and end them together | `Ctrl`+click, `Shift`+click, `Shift`+`↑`/`↓`, `Ctrl+A`; `Del` or the right-click menu ends them in one confirmation listed by group; `Esc` clears | `Insert` marks a row and moves down; `Del` / `x` ends all marked, `X` with children; `Esc` clears |
| Confirm or cancel an End | `Y` or **End now** once the dialog has been on screen for 0.2 seconds, `N` / `Esc` or **Cancel**, `T` includes children | `Y` once the dialog has been on screen for 0.2 seconds, `N` / `Esc`, `T` includes children |
| Right-click a row | Selects it and opens its menu | Selects it and opens Inspect |
| Copy command line / Open location | Detail buttons / right-click | `y` copy, `o` Explorer |
| Help / Close / Quit | `Esc` closes a menu or leaves a text box, then clears the selection, the filter or a panel (no help screen) | `?` help, `Esc` clears marks, then the filter or a panel; `q` / `Ctrl+C` quit |

## Further reading

- [Contributor guide](../AGENTS.md) and [architecture](ARCHITECTURE.md)
- [Archive and publishing checks](PUBLISHING.md)
- [MIT](../LICENSE-MIT) / [Apache-2.0](../LICENSE-APACHE) licenses and distribution notices in `THIRD-PARTY-NOTICES.txt`
