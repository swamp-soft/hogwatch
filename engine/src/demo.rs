//! Invented data for documentation screenshots: `hogwatch --qa-shot FILE --qa-demo`.
//!
//! Nothing here is read from the machine, so a capture shows no real process, path or device.
//! The numbers only have to look plausible together.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use hogwatch_core::{AgentKind, Flag, FlagCode, OwnerKind, Role, Severity, ToolKind};

use crate::memory::{Commit, Detail, GpuMemory, History, Ram, Rates, Snapshot, Swap};
use crate::model::{Alert, EngineType, Frame, GpuTotals, Group, HISTORY, MemStats, Proc, Totals};
use crate::sampler::Command;

/// The processor name shown with the invented data.
pub const CPU: &str = "Ryzen 7 9700X";
const GPU: &str = "Radeon RX 9070 XT";
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const CORES: u32 = 16;

/// A smooth, repeatable curve between -1 and 1. Each seed gives a different one.
pub(crate) fn wave(i: usize, seed: usize) -> f32 {
    let (t, s) = (i as f32, seed as f32 * 1.7);
    (t * 0.19 + s).sin() * 0.45 + (t * 0.053 + s * 2.3).sin() * 0.4 + (t * 0.71 + s).sin() * 0.15
}

fn curve(mid: f32, swing: f32, seed: usize) -> Arc<[f32]> {
    // The last point matches the value printed beside the chart.
    (1..=HISTORY)
        .map(|i| (mid + swing * (wave(i, seed) - wave(HISTORY, seed))).max(0.))
        .collect()
}

/// Publish the invented frame until the window closes. Each one counts as a new sample.
pub fn run(publish: impl Fn(Frame), commands: &Receiver<Command>) {
    for seq in 1.. {
        publish(frame(seq));
        let wait = commands.recv_timeout(Duration::from_millis(120));
        if matches!(wait, Err(RecvTimeoutError::Disconnected)) {
            return;
        }
    }
}

struct Row {
    /// Position of the parent within the group.
    parent: Option<usize>,
    image: &'static str,
    label: &'static str,
    args: &'static str,
    tool: ToolKind,
    cpu: f32,
    mem_mib: u64,
    age_mins: u64,
    gpu: Option<(f32, EngineType, u64)>,
    flag: Option<(Severity, FlagCode, &'static str)>,
}

#[allow(clippy::too_many_arguments)] // One line of the table below.
fn row(
    parent: Option<usize>,
    image: &'static str,
    label: &'static str,
    args: &'static str,
    tool: ToolKind,
    cpu: f32,
    mem_mib: u64,
    age_mins: u64,
) -> Row {
    Row {
        parent,
        image,
        label,
        args,
        tool,
        cpu,
        mem_mib,
        age_mins,
        gpu: None,
        flag: None,
    }
}

impl Row {
    fn gpu(mut self, util: f32, engine: EngineType, vram_mib: u64) -> Self {
        self.gpu = Some((util, engine, vram_mib));
        self
    }

    fn flag(mut self, severity: Severity, code: FlagCode, reason: &'static str) -> Self {
        self.flag = Some((severity, code, reason));
        self
    }
}

/// Several similar processes that share `cpu` and `mem_mib`.
fn many(image: &'static str, count: usize, cpu: f32, mem_mib: u64, age_mins: u64) -> Vec<Row> {
    let n = count as f32;
    (0..count)
        .map(|i| {
            let share = 2. * (n - i as f32) / (n * (n + 1.));
            let mem = (mem_mib as f32 * share) as u64;
            let parent = (i > 0).then_some(0);
            row(
                parent,
                image,
                image,
                "",
                ToolKind::Other,
                cpu * share,
                mem,
                age_mins,
            )
        })
        .collect()
}

type Spec = (
    OwnerKind,
    Option<AgentKind>,
    &'static str,
    &'static str,
    Vec<Row>,
);

fn groups() -> Vec<Spec> {
    use EngineType::{Compute, ThreeD};
    use OwnerKind::{Agent, App, Background, System};
    use ToolKind::{Build, Content, Other, Runtime, Search, Shell, Vcs, Watcher};
    vec![
        (
            Agent,
            Some(AgentKind::ClaudeCode),
            "checkout redesign",
            "busy · projects/storefront",
            vec![
                row(None, "claude.exe", "claude", "", Other, 0.21, 412, 96),
                row(
                    Some(0),
                    "bash.exe",
                    "bash",
                    "-c \"cargo build --release\"",
                    Shell,
                    0.,
                    9,
                    4,
                ),
                row(
                    Some(1),
                    "cargo.exe",
                    "cargo build",
                    "build --release",
                    Build,
                    0.06,
                    88,
                    4,
                ),
                row(
                    Some(2),
                    "rustc.exe",
                    "rustc · storefront",
                    "--crate-name storefront",
                    Build,
                    0.98,
                    940,
                    2,
                ),
                row(
                    Some(2),
                    "rustc.exe",
                    "rustc · catalog",
                    "--crate-name catalog",
                    Build,
                    0.96,
                    710,
                    2,
                ),
                row(
                    Some(2),
                    "rustc.exe",
                    "rustc · payments",
                    "--crate-name payments",
                    Build,
                    0.93,
                    655,
                    1,
                ),
                row(
                    Some(0),
                    "node.exe",
                    "node · vite",
                    "vite --port 5173",
                    Runtime,
                    0.31,
                    1_480,
                    92,
                )
                .flag(
                    Severity::Warn,
                    FlagCode::MemoryGrowth,
                    "+512 MB within 10 min",
                ),
                row(
                    Some(0),
                    "rg.exe",
                    "rg",
                    "-n \"cart_total\" src",
                    Search,
                    0.12,
                    24,
                    0,
                ),
            ],
        ),
        (
            Agent,
            Some(AgentKind::Codex),
            "Codex",
            "PID 14208",
            vec![
                row(None, "codex.exe", "codex", "", Other, 0.12, 286, 51),
                row(Some(0), "pwsh.exe", "pwsh", "-NoProfile", Shell, 0., 64, 12),
                row(
                    Some(1),
                    "python.exe",
                    "python · pytest",
                    "-m pytest tests -n 4",
                    Runtime,
                    0.88,
                    530,
                    3,
                ),
                row(
                    Some(0),
                    "git.exe",
                    "git diff",
                    "diff --stat",
                    Vcs,
                    0.02,
                    18,
                    0,
                ),
            ],
        ),
        (
            Agent,
            Some(AgentKind::GeminiCli),
            "Gemini CLI",
            "PID 9312",
            vec![
                row(
                    None,
                    "node.exe",
                    "gemini",
                    "@google/gemini-cli",
                    Runtime,
                    0.08,
                    320,
                    34,
                ),
                row(
                    Some(0),
                    "tail.exe",
                    "tail -f server.log",
                    "-f server.log",
                    Watcher,
                    0.,
                    6,
                    31,
                ),
            ],
        ),
        (
            Agent,
            Some(AgentKind::LocalModel),
            "Local model",
            "PID 7740",
            vec![
                row(
                    None,
                    "ollama.exe",
                    "ollama serve",
                    "serve",
                    Other,
                    0.02,
                    96,
                    1_310,
                ),
                row(
                    Some(0),
                    "llama-server.exe",
                    "llama-server",
                    "--ctx-size 32768",
                    Other,
                    0.42,
                    1_920,
                    47,
                )
                .gpu(71., Compute, 9_830),
            ],
        ),
        (
            App,
            None,
            "Blender",
            "",
            vec![
                row(
                    None,
                    "blender.exe",
                    "blender",
                    "product-render.blend",
                    Content,
                    1.82,
                    3_410,
                    138,
                )
                .gpu(22., ThreeD, 2_140),
            ],
        ),
        (
            App,
            None,
            "python",
            "",
            vec![
                row(
                    None,
                    "python.exe",
                    "python · sync_thumbnails.py",
                    "sync_thumbnails.py --watch",
                    Runtime,
                    1.,
                    210,
                    1_560,
                )
                .flag(
                    Severity::Critical,
                    FlagCode::Runaway,
                    "1.0 cores avg (up to 10 min), up 26 h",
                ),
            ],
        ),
        (
            App,
            None,
            "Firefox",
            "",
            many("firefox.exe", 14, 0.41, 2_660, 410),
        ),
        (
            App,
            None,
            "Visual Studio Code",
            "",
            many("Code.exe", 11, 0.24, 1_940, 385),
        ),
        (
            App,
            None,
            "Windows Terminal",
            "",
            many("WindowsTerminal.exe", 3, 0.05, 190, 610),
        ),
        (
            App,
            None,
            "Docker Desktop",
            "",
            many("com.docker.backend.exe", 6, 0.11, 2_210, 1_310),
        ),
        (
            App,
            None,
            "node",
            "",
            vec![
                row(
                    None,
                    "node.exe",
                    "node · preview.mjs",
                    "preview.mjs",
                    Runtime,
                    0.01,
                    118,
                    1_290,
                )
                .flag(Severity::Warn, FlagCode::Orphan, "orphaned, up 21 h"),
            ],
        ),
        (
            Background,
            None,
            "postgres",
            "",
            many("postgres.exe", 7, 0.04, 310, 1_310),
        ),
        (
            Background,
            None,
            "svchost",
            "",
            many("svchost.exe", 64, 0.06, 620, 1_320),
        ),
        (
            System,
            None,
            "Windows",
            "kernel, drivers, security, desktop",
            many("System", 48, 0.34, 3_020, 1_320),
        ),
    ]
}

/// One invented sample.
pub fn frame(seq: u64) -> Frame {
    let mut f = Frame {
        seq,
        ts_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_millis() as i64),
        logical_cpus: CORES,
        self_cpu: 0.01,
        self_mem: 41 * MIB,
        ..Frame::default()
    };
    for (gi, (kind, agent, title, subtitle, rows)) in groups().into_iter().enumerate() {
        let first = f.procs.len();
        for (i, r) in rows.into_iter().enumerate() {
            let pid = 4_000 + ((gi * 97 + i) * 4) as u32;
            let parent = r.parent.map(|p| first + p);
            let exe = format!("C:\\Example\\{}", r.image);
            let flags: Vec<Flag> = r
                .flag
                .into_iter()
                .map(|(severity, code, reason)| Flag {
                    severity,
                    code,
                    reason: reason.into(),
                })
                .collect();
            f.procs.push(Proc {
                pid,
                ppid: parent.map_or(900, |p| f.procs[p].pid),
                create_time: 1 + i64::from(pid),
                group: gi,
                tree_parent: parent,
                image: r.image.into(),
                label: r.label.into(),
                cmdline: Some(format!("{exe} {}", r.args).trim_end().into()),
                exe: Some(exe.into()),
                role: match (agent, i, kind) {
                    (Some(a), 0, _) => Role::Agent(a),
                    (_, _, OwnerKind::System) => Role::System,
                    _ => Role::Plain,
                },
                tool: r.tool,
                cpu: r.cpu,
                cpu_avg_10m: r.cpu * 0.92,
                mem: r.mem_mib * MIB,
                commit: r.mem_mib * MIB * 5 / 4,
                working_set: r.mem_mib * MIB * 9 / 8,
                gpu: r.gpu.map(|g| g.0),
                gpu_engine: r.gpu.map_or(EngineType::Other, |g| g.1),
                vram: r.gpu.map(|g| g.2 * MIB),
                vram_raw: r.gpu.map_or(0, |g| g.2 * MIB),
                age_secs: r.age_mins * 60,
                threads: 12,
                handles: 340,
                handle_delta_10m: 0,
                thread_delta_10m: 0,
                io_available: true,
                handles_available: true,
                io_read: 48 * MIB,
                io_write: 12 * MIB,
                orphaned: flags.iter().any(|f| f.code == FlagCode::Orphan),
                hung_secs: 0,
                worst: flags.iter().map(|f| f.severity).max(),
                flags,
            });
        }
        let procs = &f.procs[first..];
        let cpu: f32 = procs.iter().map(|p| p.cpu).sum();
        f.groups.push(Group {
            // The last six digits are the short ID the Situation Room shows.
            key: 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(gi as u64 + 3),
            kind,
            agent,
            title: title.into(),
            subtitle: subtitle.into(),
            members: (first..f.procs.len()).collect(),
            cpu,
            cpu_avg_10m: procs.iter().map(|p| p.cpu_avg_10m).sum(),
            mem: procs.iter().map(|p| p.mem).sum(),
            commit: procs.iter().map(|p| p.commit).sum(),
            gpu: procs.iter().filter_map(|p| p.gpu).reduce(f32::max),
            vram: procs.iter().filter_map(|p| p.vram).sum(),
            vram_unknown: false,
            spark: curve(cpu, cpu * 0.45, gi),
            flags: vec![],
            worst: procs.iter().filter_map(|p| p.worst).max(),
        });
    }
    for (i, p) in f.procs.iter().enumerate() {
        if let Some(flag) = p.flags.first() {
            f.alerts.push(Alert {
                severity: flag.severity,
                group: p.group,
                proc_: Some(i),
                flag: flag.clone(),
                count: 1,
                max_age_secs: p.age_secs,
            });
        }
    }
    f.alerts.sort_by_key(|a| std::cmp::Reverse(a.severity));

    f.cpu = f.groups.iter().map(|g| g.cpu).sum::<f32>() / CORES as f32;
    f.per_core = (0..CORES as usize)
        .map(|i| (f.cpu + 0.42 * wave(i * 7, i)).clamp(0.03, 1.))
        .collect();
    let detail = |i: usize| Detail {
        ram: Ram {
            total: 64 * GIB,
            available: 38 * GIB - swing(GIB, i, 1),
            used: 26 * GIB + swing(GIB, i, 1),
        },
        cache: BTreeMap::from([
            ("cached", 21 * GIB + swing(GIB, i, 2)),
            ("standby", 20 * GIB),
            ("modified", 640 * MIB),
            ("system_working_set", 310 * MIB),
        ]),
        compressed: Some(420 * MIB),
        kernel: BTreeMap::from([
            ("paged_pool", 910 * MIB),
            ("nonpaged_pool", 740 * MIB),
            ("drivers", 64 * MIB),
        ]),
        commit: Some(Commit {
            used: 37 * GIB + swing(GIB, i, 3),
            limit: 72 * GIB,
        }),
        swap: vec![Swap {
            label: "C:".into(),
            size: 8 * GIB,
            used: 1_240 * MIB,
            peak: Some(1_910 * MIB),
        }],
        gpus: vec![GpuMemory {
            name: GPU.into(),
            dedicated_used: Some(12_900 * MIB + swing(300 * MIB, i, 4)),
            dedicated_total: Some(16 * GIB),
            shared_used: Some(380 * MIB),
            shared_total: Some(32 * GIB),
        }],
        rates: Rates {
            faults: Some(18_400.),
            hard_faults: Some(f64::from(14. + 9. * wave(i, 5))),
            page_in_ops: Some(11.),
            page_in_bytes: Some(f64::from(620e3 + 410e3 * wave(i, 6))),
            page_out_ops: Some(2.),
            page_out_bytes: Some(f64::from(90e3 + 80e3 * wave(i, 7))),
            cache_faults: Some(2_900.),
            cache_hit_ratio: Some(0.994),
            writeback_bytes: Some(f64::from(36e6 + 22e6 * wave(i, 8))),
            file_read_bytes: Some(f64::from(340e6 + 160e6 * wave(i, 9))),
            file_write_bytes: Some(f64::from(150e6 + 70e6 * wave(i, 10))),
            file_read_ops: Some(4_100.),
            file_write_ops: Some(1_900.),
            ..Rates::default()
        },
    };
    let mut history = History::default();
    for i in 1..=HISTORY {
        history.record(&detail(i));
    }
    let now = detail(HISTORY);
    let used = now.ram.used as f32 / now.ram.total as f32;
    let vram = now.gpus[0].dedicated_used.unwrap_or(0);
    f.mem = MemStats {
        phys_total: now.ram.total,
        phys_avail: now.ram.available,
        commit_total: now.commit.map_or(0, |c| c.used),
        commit_limit: 72 * GIB,
        system_cache: now.cached().unwrap_or(0),
        kernel_paged: 910 * MIB,
        kernel_nonpaged: 740 * MIB,
        handles: 142_000,
        processes: f.procs.len() as u32,
        threads: 2_870,
    };
    f.gpu = GpuTotals {
        available: true,
        adapter_name: GPU.into(),
        util: 74.,
        vram_used: vram,
        vram_total: 16 * GIB,
    };
    f.history = Totals {
        cpu: curve(f.cpu, 0.2, 11),
        ram: curve(used, 0.015, 1),
        gpu: curve(0.74, 0.16, 12),
        vram: curve(vram as f32 / (16 * GIB) as f32, 0.02, 4),
    };
    f.memory = Some(Arc::new(Snapshot {
        history: history.publish(),
        detail: now,
    }));
    f
}

/// A variation of up to `size`, always positive.
fn swing(size: u64, i: usize, seed: usize) -> u64 {
    (size as f32 * (wave(i, seed) + 1.) / 2.) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_invented_frame_is_consistent_and_names_nothing_real() {
        let f = frame(1);
        for (gi, g) in f.groups.iter().enumerate() {
            assert!(!g.members.is_empty() && g.members.iter().all(|&m| f.procs[m].group == gi));
        }
        let mut pids: Vec<u32> = f.procs.iter().map(|p| p.pid).collect();
        pids.sort_unstable();
        pids.dedup();
        assert_eq!(pids.len(), f.procs.len(), "PIDs repeat");
        for p in &f.procs {
            assert!(p.tree_parent.is_none_or(|t| f.procs[t].group == p.group));
            assert!(p.exe.as_deref().unwrap().starts_with("C:\\Example\\"));
        }
        assert!((0.0..1.0).contains(&f.cpu) && f.per_core.len() == CORES as usize);
        assert_eq!(f.alerts[0].severity, Severity::Critical);
        assert!((0..500).all(|i| wave(i, i % 13).abs() <= 1.));
    }

    #[test]
    fn invented_sensors_and_io_fill_every_tile() {
        let d = crate::sensors::Dashboard::demo();
        let layout = crate::dashboard::Layout::default();
        assert!(layout.sensor_gap(&d, true).is_none());
        assert!(layout.sensors(&d).len() >= 6);
        let io = crate::iostats::Dashboard::demo();
        assert!(io.totals.net_rx_bps > Some(0.) && io.totals.disk_read_bps > Some(0.));
        assert!(io.tcp.is_some() && io.probes.len() == 2);
    }
}
