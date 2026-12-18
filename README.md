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

Hogwatch groups processes by the app or agent that started them. Follow a build across its child processes, check temperatures and power, or estimate whether a second job will fit. The desktop and terminal use the same sampler.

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

Start with `hogwatch copy-agent-prompt --print` to review the onboarding message. Run `hogwatch copy-agent-prompt` to copy it. The [worker guide](agents/AGENTS.md) and [queue walkthrough](docs/QUEUE.md) explain what to check before launching work and how to renew or release a claim.

## Go deeper

- [Map displays, identify a busy app and inspect sensors](docs/MONITORING.md)
- [Tune OLED shifting and share a theme with Pirogue](themes/README.md)
- [Look up switches, keyboard shortcuts, field units and exit codes](docs/REFERENCE.md)
- [Explore the architecture](docs/ARCHITECTURE.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Build an archive](docs/PUBLISHING.md) · Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE)

For a local build, run `cargo build --locked --release --workspace`. Both programs land in `target/release`.
