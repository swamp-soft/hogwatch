<p align="center">
  <img src="assets/hogwatch.png" width="88" height="88" alt="">
</p>

<h1 align="center">Hogwatch</h1>

<p align="center">
  <strong>See what’s running and what fits next.</strong><br>
  Native Rust &nbsp; · &nbsp; Desktop &nbsp; · &nbsp; Terminal &nbsp; · &nbsp; JSONL
</p>

<div align="center">

[Install](docs/START.md) · [Monitor](docs/MONITORING.md) · [Queue](docs/QUEUE.md) · [Themes](themes/README.md) · [Reference](docs/REFERENCE.md)

</div>

Hogwatch groups processes by the app, game or AI agent that started them. Follow a build across its child processes, check temperatures and power, or estimate whether a second job will fit. The desktop and terminal use the same sampler.

<p align="center">
  <img src="docs/images/dashboard.png" width="900" alt="The dashboard: CPU, memory, GPU, network, disk and sensor tiles, three alerts, and a Claude Code group open to show the build it started">
</p>

<p align="center"><sub>Screenshots use example data.</sub></p>

## What it shows

| | |
| --- | --- |
| **Who is using the machine** | One group per app, game or agent, with its shells, tools and builds inside. Hogwatch recognizes Claude Code, Codex, Gemini CLI, Antigravity, Cursor, Mistral Vibe and local model servers. |
| **What looks wrong** | Alerts for runaway tools, growing memory, handles or threads, orphans, forgotten log watchers, unresponsive windows, unexpected GPU use, and programs that run from temporary folders or pose as Windows system files. |
| **Sensors** | Temperatures, fan speeds and power with minimum, average, maximum and history. Set a low-RPM alert for a fan. |
| **Hardware** | CPU, graphics, board, memory modules and drive health. |
| **Network and disk** | Throughput, operations and latency for each interface and disk, TCP retransmissions, Wi-Fi signal, and optional gateway and DNS probes. |
| **Memory** | RAM, file cache, kernel, commit, pagefile or swap, and memory for each graphics adapter. |
| **Situation Room** | Workloads, cores, alerts and hardware on one screen, sized for a second monitor or half of one. |
| **Displays** | A map of your monitors with refresh rate, color depth and connector. Choose where each Hogwatch window opens. |

On Windows you can end a process, its tree or several groups at once. Hogwatch lists every target first and checks each one again before ending it. Linux and macOS views are read-only. Some readings depend on the platform, and Hogwatch says why one is missing.

<p align="center">
  <img src="docs/images/situation-room.png" width="900" alt="The Situation Room: resource charts, agents, other workloads, logical processors, alerts and hardware readings on one screen">
</p>

## First run

**[Install for Windows, Linux or Mac](docs/START.md)** from [GitHub Releases](https://github.com/swamp-soft/hogwatch/releases) or compile the locked source. Mac builds cover Apple Silicon and Intel.

With the commands on your path, pick the view you need.

| Run | What you get |
| --- | --- |
| `hogwatch` | The interactive dashboard. Expand an owner to see its process tree. |
| `hogwatch --room` | A live Situation Room for a dedicated screen or split desktop. |
| `hogwatch-tui` | A keyboard and mouse interface that also runs over SSH. |
| `hogwatch-tui --agents --no-sensors --top 3` | A bounded JSON snapshot without process names, paths or command lines. |
| `hogwatch-tui --queue status` | Capacity estimates and local tasks. This command does not claim work. |

## Learn the controls

| Key | View | What to look for |
| --- | --- | --- |
| **S** | Sensors | Latest reading, recent history and units for each channel |
| **F4** | Sources | Why a reading is missing and which provider can supply it |
| **F5** in the terminal | Agents | CPU, GPU and combined slots, waiting tasks and leases |
| **F6** | Hardware | CPU identity, memory, graphics and storage details |
| **F7** in the terminal | Situation Room | Resource pressure and busy owners on one screen |
| **F8** | I/O | Network down and up, disk read and write, gateway and DNS latency. Probes run only while asked. |
| **F9** | Memory | RAM, cache, kernel, commit, swap, GPU memory and paging rates |

**Sensor coverage varies.** Windows can use a separate read-only helper. Linux reads exposed kernel and driver counters. Macs report thermal pressure, temperatures, fan speeds and total system power without elevated rights. Live GPU counters stay unavailable. [Check your hardware coverage](docs/MONITORING.md).

## Work with agents

Before starting another job, an agent can ask whether it fits. `hogwatch-tui --agents` reports free CPU, GPU and combined slots without process names, paths or command lines. The local queue gives each task a resource budget and a claim that expires, so two workers don't take the same one.

Start with `hogwatch copy-agent-prompt --print` to review the onboarding message. Run `hogwatch copy-agent-prompt` to copy it. The [worker guide](agents/AGENTS.md) and [queue walkthrough](docs/QUEUE.md) explain what to check before launching work and how to renew or release a claim.

## Export the numbers

Add `--jsonl N` to write N samples, one JSON object per line.

| Run | What it writes |
| --- | --- |
| `hogwatch-tui --jsonl 60` | Processes and groups |
| `hogwatch-tui --sensors --jsonl 60` | Temperatures, fans and power |
| `hogwatch-tui --io --jsonl 60` | Network, disk and latency |
| `hogwatch-tui --memory --jsonl 60` | Memory and paging |
| `hogwatch-tui --hardware` | One hardware snapshot |
| `hogwatch-tui --displays` | One display snapshot |

Full traces can identify your projects and devices. [Check what each one contains](docs/REFERENCE.md#jsonl-and-privacy) before sharing it.

## What it costs to run

On an Apple M3 Pro, `hogwatch-tui --bench` measured 0.007 cores and 8 MB of memory at one sample a second. Run `hogwatch-tui --bench 30` to measure your own machine.

## Go deeper

- [Map displays, identify a busy app and inspect sensors](docs/MONITORING.md)
- [Tune OLED shifting and share a theme with Pirogue](themes/README.md)
- [Look up switches, keyboard shortcuts, field units and exit codes](docs/REFERENCE.md)
- [Explore the architecture](docs/ARCHITECTURE.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Build an archive](docs/PUBLISHING.md) · Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE)

For a local build, run `cargo build --locked --release --workspace`. Both programs land in `target/release`.
