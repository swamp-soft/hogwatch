# Reading a busy machine

[Home](../README.md) · [First run](START.md) · [Queue walkthrough](QUEUE.md) · [Field reference](REFERENCE.md#jsonl-and-privacy)

## Find the owner

Start with `hogwatch` or `hogwatch-tui`. Let the first sampling interval finish before judging a process. Sort by CPU to find active work or memory to find a large footprint. Expand a group to see the parent shell, client and workers separately.

An agent group is an attribution based on visible processes. Reparented workers, containers and permission boundaries can hide a relationship. Compare a process's start time and parent with your job records before taking action. A warning is a reason to inspect.

**Before stopping anything**, use the job's own stop command if one exists. On Windows, review the exact targets in Hogwatch. A tree can include more processes than the selected row. Linux and macOS process views are read-only.

## Set up a second screen

Press **F3** to inspect the display map or run `hogwatch-tui --displays`. Check the monitor number and the proposed placement. The desktop can save a separate rule for the dashboard and Situation Room.

```sh
hogwatch --room --monitor secondary --placement right
hogwatch --room --monitor primary --placement fullscreen
hogwatch-tui --room
```

| Available space | Placement |
| --- | --- |
| Whole display | `fill` for the work area or `fullscreen` for the full screen |
| Left or right half | `left` or `right` for a vertical split |
| Top or bottom half | `top` or `bottom` for a horizontal split |
| SSH session | **F7** in the terminal for the Situation Room |

Layouts adapt to available space. A small display can expand a requested split to the work area. On Windows, a running view can receive focus instead of moving. Use **F3 → Move now** or add `--new-window`. The Mac preview uses desktop points for layout and backing pixels for signal dimensions. The configured refresh rate can be unknown.

## Check sensor coverage

Open **Sources** with **F4**. A missing sensor can mean there is no driver, the device exposes no data, or access is restricted. On a virtual machine, Hogwatch says so and names the vendor and model when the firmware reports them. A guest sees only the devices its hypervisor passes through. Cloud instances usually expose no temperature, fan or power sensors. Use **S** to see current readings and history, **F6** for specifications, and **Configure** to show or hide modules.

| Platform | Available sources | What to check |
| --- | --- | --- |
| Windows | Supported graphics, storage and firmware interfaces. An optional helper adds supported CPU, board and fan channels. | Inspect the provider for each group separately. **Connect helper** requires a paired build. |
| Linux | Readable hwmon, thermal zone, powercap and supported GPU driver files | Check permissions and whether the OS can see the physical device. A VM can expose no channels. Hogwatch detects a VM from the kernel's `hypervisor` CPU flag. |
| macOS preview | System thermal pressure. Apple silicon die, board, storage and battery temperatures. SMC fan speeds and total system power. Intel CPU, GPU and enclosure temperatures. CPU identity, RAM, Metal device names and active display information | No CPU or GPU watts, live GPU utilization or dedicated VRAM. Apple silicon has no separate GPU temperature. A fanless Mac reports no fans. |

Apple's [thermal state](https://developer.apple.com/documentation/foundation/processinfo/thermalstate-swift.enum) describes system pressure. The Mac provider reports `nominal`, `fair`, `serious` or `critical`. Use `hogwatch-tui --sensors --jsonl 1` to see `thermal_state` and the channels. A pressure state cannot satisfy a Celsius threshold.

**Power and fans.** CPU package watts and GPU board watts cover different parts of a machine. Their sum cannot establish wall draw or power supply efficiency. A PSU channel requires an actual meter. A fan warning compares observed RPM to a local threshold. Hogwatch does not write fan speeds. [Controller handoff and helper details](REFERENCE.md#situation-room) cover supported setups.

**Memory and storage.** Check the source for a DIMM data rate or timing. Configured speed alone cannot establish active timings. SMART, TRIM and health fields depend on what the storage interface exposes. An unavailable field cannot establish drive health.

## Watch network and disk throughput

Press **F8** for the I/O page. The headline shows network down and up and disk read and write. Below it, each interface, disk and latency target has its own row with rates, operations per second and a trend. Totals count physical interfaces only, because a VPN or virtual switch repeats the traffic its physical interface carries.

Turn on the **Latency** tile with **F2** to keep the gateway and DNS round trips on the dashboard. It is off by default because it sends one small ICMP echo a second to each target. Nothing else Hogwatch does sends traffic. A rising p95 or any loss to the gateway points at the local link or Wi-Fi; the same pattern only on the resolver points further out.

Hogwatch never reads which programs talk to which hosts, the addresses of this machine, network names, access point or hardware addresses, or disk serial numbers and paths. The gateway and resolver stay labelled by role. See [Network and disk I/O](REFERENCE.md#network-and-disk-io) for the export fields.

## Understand the numbers

| Reading | Interpretation |
| --- | --- |
| Process CPU | One busy logical CPU is one core in JSON. The desktop can show a share of machine capacity. |
| Process memory | Windows uses private working set. Linux uses anonymous RSS. macOS prefers physical footprint and falls back to resident size. |
| Mac available memory | Estimate from free and inactive pages, capped at physical RAM. macOS can reclaim or compress memory differently. Process `commit` is `null`. |
| Paging and hard faults | Sustained paging reads with many hard faults mean the machine is short of RAM. Brief bursts are normal when a program starts or a file is mapped. **F9** shows the pagefile or swap, cache and commit behind them. See [Memory](REFERENCE.md#memory). |
| GPU usage | Windows can report per-process data. Linux can supply adapter totals with compatible drivers. The Mac provider reports identity only. |
| Missing values | Check availability and freshness before making scheduling decisions. Treat `null` as unknown. |

## Share a limited snapshot

```sh
hogwatch-tui --agents --top 3 --no-sensors
hogwatch-tui --agents --with-queue --no-sensors --top 1
```

Both exclude process names, command lines and paths. They still reveal timing, process IDs and system activity. Full `--jsonl` process traces, hardware inventories, queue listings and screenshots can identify projects or devices. Keep raw captures private.
