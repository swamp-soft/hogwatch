//! Bounded, read-only reports for cooperating schedulers and coding agents.
//! Never emit command lines, process labels, paths, window or conversation titles.
use crate::clock::Instant;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::time::Duration;

use hogwatch_core::{OwnerKind, Role, ToolKind};
use serde_json::{Value, json};

use crate::export::{flag_code_str, owner_str, severity_str, tool_str};
use crate::model::{Frame, Group, Proc};
use crate::sampler::{Sampler, agent_name};
use crate::sensors::{Group as Sensor, Monitor};
use crate::settings::is_valid_interval;

mod roots;

pub const HELP: &str = "\
  copy-agent-prompt         Copy a worker onboarding message. Use --print to preview it
  --agent-guide             Print the agent operating guide (AGENTS.md)
  --agents                  One compact JSON report, or stream with --jsonl <N>
    --top <N>               Up to N agents, other groups and alerts each (1..100, default 5)
    --sort <KEY>            cpu, memory, gpu or vram (default cpu)
    --no-sensors            Skip all hardware sensor probes
    --roots <PIDS>          Read totals for up to 64 comma-separated process trees
    --with-queue            Include local queue counts and estimated standard slots, no IDs
    --min-idle-cores <N>    Require at least N idle logical cores (fractional OK)
    --min-free-mib <N>      Require N MiB available physical RAM
    --min-vram-mib <N>      Require N MiB free dedicated video RAM
    --max-builds <N>        Allow at most N visible build processes
    --max-agents <N>        Allow at most N agent groups
    --max-cpu-c <N>         Limit the hottest reported CPU temperature
    --max-gpu-c <N>         Limit the hottest reported GPU temperature
    --max-board-c <N>       Limit the hottest reported motherboard temperature
    --until-ready <N>       Wait up to N probes for 2 ready in a row (2..86400)
                            Emit just the last report. Cannot combine with --jsonl.
  Exit 0 OK, 1 error, 2 usage, 3 busy, 4 unknown capacity (last sample).
  A headroom check observes a snapshot. It does not reserve resources.
";

const MIB: u64 = 1 << 20;
const SCHEMA: &str = "hogwatch.agents.v1";

#[derive(Debug, Default, Clone, Copy)]
enum Rank {
    #[default]
    Cpu,
    Memory,
    Gpu,
    Vram,
}

#[derive(Debug)]
struct Options {
    interval: Duration,
    samples: usize,
    top: usize,
    rank: Rank,
    sensors: bool,
    with_queue: bool,
    roots: Vec<u32>,
    cores: Option<f32>,
    ram: Option<u64>,
    vram: Option<u64>,
    builds: Option<usize>,
    agents: Option<usize>,
    temperature: [Option<f32>; 3],
    wait: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            samples: 1,
            top: 5,
            rank: Rank::Cpu,
            sensors: true,
            with_queue: false,
            roots: Vec::new(),
            cores: None,
            ram: None,
            vram: None,
            builds: None,
            agents: None,
            temperature: [None; 3],
            wait: false,
        }
    }
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut it = args.iter().map(String::as_str);
    let mut seen = BTreeSet::new();
    while let Some(key) = it.next() {
        if !seen.insert(key) {
            return Err(format!("duplicate option {key}"));
        }
        if key == "--agents" {
            continue;
        }
        if key == "--no-sensors" {
            o.sensors = false;
            continue;
        }
        if key == "--with-queue" {
            o.with_queue = true;
            continue;
        }
        let invalid = || format!("invalid value for {key}. See --agents --help");
        match key {
            "--roots" => {
                o.roots = roots::parse(it.next().ok_or_else(invalid)?).ok_or_else(invalid)?
            }
            "--until-ready" => {
                o.samples = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .filter(|n| (2..=86400).contains(n))
                    .ok_or_else(invalid)?;
                o.wait = true;
            }
            "--max-builds" | "--max-agents" => {
                let n = it.next().and_then(|s| s.parse().ok()).ok_or_else(invalid)?;
                if key == "--max-builds" {
                    o.builds = Some(n)
                } else {
                    o.agents = Some(n)
                }
            }
            "--max-cpu-c" | "--max-gpu-c" | "--max-board-c" => {
                let index = match key {
                    "--max-cpu-c" => 0,
                    "--max-gpu-c" => 1,
                    _ => 2,
                };
                o.temperature[index] = Some(
                    it.next()
                        .and_then(|s| s.parse::<f32>().ok())
                        .filter(|v| (-100.0..=250.0).contains(v))
                        .ok_or_else(invalid)?,
                );
            }
            "--top" | "--jsonl" => {
                let max = if key == "--top" { 100 } else { 86400 };
                let n = it
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(invalid)?;
                if key == "--top" {
                    o.top = n;
                } else {
                    o.samples = n;
                }
            }
            "--sort" => {
                o.rank = match it.next() {
                    Some("cpu") => Rank::Cpu,
                    Some("memory") => Rank::Memory,
                    Some("gpu") => Rank::Gpu,
                    Some("vram") => Rank::Vram,
                    _ => return Err(invalid()),
                }
            }
            "--interval" => {
                let secs = it
                    .next()
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|&n| is_valid_interval(n))
                    .ok_or_else(invalid)?;
                o.interval = Duration::from_secs_f32(secs);
            }
            "--min-idle-cores" => {
                o.cores = Some(
                    it.next()
                        .and_then(|s| s.parse::<f32>().ok())
                        .filter(|&n| n.is_finite() && n >= 0.)
                        .ok_or_else(invalid)?,
                )
            }
            "--min-free-mib" | "--min-vram-mib" => {
                let bytes = it
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                    .and_then(|n| n.checked_mul(MIB))
                    .ok_or_else(invalid)?;
                if key == "--min-free-mib" {
                    o.ram = Some(bytes);
                } else {
                    o.vram = Some(bytes);
                }
            }
            other => return Err(format!("option {other} is not supported with --agents")),
        }
    }
    if !o.sensors && o.temperature.iter().any(Option::is_some) {
        return Err("temperature checks require sensors".into());
    }
    if o.wait && (seen.contains("--jsonl") || !o.has_checks()) {
        return Err(
            "--until-ready requires a capacity check and cannot be combined with --jsonl".into(),
        );
    }
    Ok(o)
}

impl Options {
    fn has_checks(&self) -> bool {
        self.cores.is_some()
            || self.ram.is_some()
            || self.vram.is_some()
            || self.builds.is_some()
            || self.agents.is_some()
            || self.temperature.iter().any(Option::is_some)
    }
}

fn rounded(n: f32) -> f64 {
    (f64::from(n) * 100.).round() / 100.
}

fn identity(p: &Proc) -> Value {
    // Birth timestamps can exceed a JavaScript Number's exact integer range.
    json!({"pid": p.pid, "create_time": p.create_time.to_string()})
}

fn rank(group: &Group, order: Rank) -> f64 {
    match order {
        Rank::Cpu => f64::from(group.cpu),
        Rank::Memory => group.mem as f64,
        Rank::Gpu => f64::from(group.gpu.unwrap_or(-1.)),
        Rank::Vram if group.vram_unknown => -1.,
        Rank::Vram => group.vram as f64,
    }
}

fn workload(f: &Frame, g: &Group) -> Value {
    let processes = g.members.iter().map(|&i| &f.procs[i]);
    let mut tools = BTreeMap::new();
    let mut root = None;
    let mut hot: Option<&Proc> = None;
    for p in processes {
        if p.tree_parent.is_none() && matches!(p.role, Role::Agent(_)) {
            root = Some(identity(p));
        }
        if hot.is_none_or(|h| h.cpu < p.cpu || (h.cpu == p.cpu && h.pid > p.pid)) {
            hot = Some(p);
        }
        *tools.entry(tool_str(p.tool)).or_insert(0usize) += 1;
    }
    json!({
        "id":format!("{:016x}",g.key), "owner":owner_str(g.kind), "agent":g.agent.map(agent_name),
        "root":root, "processes":g.members.len(), "tools":tools,
        "cpu_cores":rounded(g.cpu), "memory_bytes":g.mem, "gpu_pct":g.gpu.map(rounded),
        "vram_bytes":(f.gpu.available && !g.vram_unknown).then_some(g.vram),
        "severity":g.worst.map(severity_str),
        "busiest":hot.map(|p|json!({"process":identity(p),"tool":tool_str(p.tool),"cpu_cores":rounded(p.cpu)}))
    })
}

fn hardware(monitor: &Monitor, enabled: bool, fresh: bool) -> Value {
    if !enabled {
        return json!({"status":"disabled"});
    }
    if !fresh {
        return json!({"status":"unavailable"});
    }
    let d = &monitor.dashboard;
    let mut metrics = BTreeMap::new();
    for g in Sensor::ALL {
        if let Some(c) = d.representative(g) {
            let r = &c.reading;
            let key = match g {
                Sensor::Cpu => "cpu_c",
                Sensor::Gpu => "gpu_c",
                Sensor::Board => "board_c",
                Sensor::Fan => "fan_rpm",
                Sensor::Drive => "drive_c",
                Sensor::Other => "other_c",
                Sensor::CpuPower => "cpu_w",
                Sensor::GpuPower => "gpu_w",
                Sensor::Psu => "psu_w",
                Sensor::Power => "other_w",
            };
            metrics.insert(
                key,
                json!({"value":rounded(r.value), "source":r.source, "warning":r.warning()}),
            );
        }
    }
    let mut result = json!({"status": if metrics.is_empty() && d.thermal_state.is_none() {"empty"} else {"live"}, "helper":d.helper, "board":d.board_probe,
        "channels":d.count(None),"warnings":d.rows().filter(|c|c.reading.warning()).count(),"metrics":metrics});
    if let Some(state) = d.thermal_state {
        result["thermal_state"] = json!(state);
    }
    result
}

#[derive(Default)]
struct Changes {
    previous: Option<BTreeSet<u64>>,
    roots: roots::Tracker,
    ready_streak: usize,
}

impl Changes {
    fn observe(&mut self, ids: BTreeSet<u64>) -> Value {
        let changes = self.previous.as_ref().map(|old| {
            json!({
                "appeared":ids.difference(old).count(), "disappeared":old.difference(&ids).count()
            })
        });
        self.previous = Some(ids);
        changes.unwrap_or(Value::Null)
    }
}

struct Capacity {
    idle: Option<f32>,
    free: Option<u64>,
    vram: Option<u64>,
    builds: usize,
    agents: usize,
    temperature: [Option<f32>; 3],
}

impl Capacity {
    fn from_frame(f: &Frame, fresh: Option<&Monitor>) -> Self {
        Self {
            builds: f.procs.iter().filter(|p| p.tool == ToolKind::Build).count(),
            agents: f
                .groups
                .iter()
                .filter(|g| g.kind == OwnerKind::Agent)
                .count(),
            temperature: [Sensor::Cpu, Sensor::Gpu, Sensor::Board].map(|g| {
                fresh
                    .and_then(|m| m.dashboard.peak(g))
                    .map(|c| c.reading.value)
            }),
            idle: (f.logical_cpus > 0 && (0.0..=1.0).contains(&f.cpu))
                .then_some((1. - f.cpu) * f.logical_cpus as f32),
            free: (f.mem.phys_total > 0 && f.mem.phys_avail <= f.mem.phys_total)
                .then_some(f.mem.phys_avail),
            vram: (f.gpu.available && f.gpu.vram_total > 0)
                .then(|| f.gpu.vram_total.checked_sub(f.gpu.vram_used))
                .flatten(),
        }
    }

    fn check(&self, o: &Options, streak: &mut usize) -> (Value, u8) {
        let temperature =
            |i: usize| o.temperature[i].map(|limit| self.temperature[i].map(|v| v <= limit));
        let mut busy = Vec::new();
        let mut unknown = Vec::new();
        for (key, check) in [
            ("idle_cores", o.cores.map(|n| self.idle.map(|v| v >= n))),
            ("available_bytes", o.ram.map(|n| self.free.map(|v| v >= n))),
            ("free_vram_bytes", o.vram.map(|n| self.vram.map(|v| v >= n))),
            ("build_processes", o.builds.map(|n| Some(self.builds <= n))),
            ("agent_groups", o.agents.map(|n| Some(self.agents <= n))),
            ("cpu_c", temperature(0)),
            ("gpu_c", temperature(1)),
            ("board_c", temperature(2)),
        ] {
            match check {
                Some(Some(false)) => busy.push(key),
                Some(None) => unknown.push(key),
                _ => {}
            }
        }
        let required = if o.wait { 2 } else { 1 };
        if busy.is_empty() && unknown.is_empty() && o.has_checks() {
            *streak += 1;
            if *streak < required {
                busy.push("ready_streak");
            }
        } else {
            *streak = 0;
        }
        let (state, code) = if !busy.is_empty() {
            ("busy", 3)
        } else if !unknown.is_empty() {
            ("unknown", 4)
        } else if !o.has_checks() {
            ("unchecked", 0)
        } else {
            ("ready", 0)
        };
        (
            json!({"state":state,"insufficient":busy,"unknown":unknown,"ready_streak":*streak,"required_streak":required}),
            code,
        )
    }
}

fn report(
    f: &Frame,
    seq: usize,
    o: &Options,
    previous: &mut Changes,
    monitor: &Monitor,
    fresh: bool,
) -> (Value, u8) {
    let capacity = Capacity::from_frame(f, fresh.then_some(monitor));
    let (check, code) = capacity.check(o, &mut previous.ready_streak);
    let sensors = hardware(monitor, o.sensors, fresh);
    let (mut agents, mut others): (Vec<_>, Vec<_>) =
        f.groups.iter().partition(|g| g.kind == OwnerKind::Agent);
    let changes = previous.observe(agents.iter().map(|g| g.key).collect());
    let agent_cpu = agents.iter().fold(0.0_f32, |total, g| total + g.cpu);
    let agent_ram: u64 = agents.iter().map(|g| g.mem).sum();
    let top = |groups: &mut Vec<&Group>| {
        groups.sort_unstable_by(|a, b| {
            rank(b, o.rank)
                .total_cmp(&rank(a, o.rank))
                .then_with(|| a.key.cmp(&b.key))
        });
        groups
            .iter()
            .take(o.top)
            .map(|g| workload(f, g))
            .collect::<Vec<_>>()
    };
    let alerts = f
        .alerts
        .iter()
        .take(o.top)
        .map(|a| {
            json!({
                "id":format!("{:016x}",f.groups[a.group].key), "severity":severity_str(a.severity),
                "code":flag_code_str(a.flag.code), "count":a.count,
            })
        })
        .collect::<Vec<_>>();
    let mut row = json!({
        "schema":SCHEMA, "seq":seq, "ts_unix_ms":f.ts_unix_ms,
        "machine":{"logical_cpus":f.logical_cpus,"cpu_pct":rounded(f.cpu*100.),"idle_cores":capacity.idle.map(rounded),
            "memory_bytes":f.mem.phys_total,"available_bytes":capacity.free,
            "gpu_pct":f.gpu.available.then(||rounded(f.gpu.util)),"free_vram_bytes":capacity.vram,
            "processes":f.procs.len(), "build_processes":capacity.builds},
        "check":check, "hardware":sensors,
        "agent_totals":{"groups":agents.len(),"cpu_cores":rounded(agent_cpu),"memory_bytes":agent_ram,
            "processes":agents.iter().map(|g|g.members.len()).sum::<usize>()},
        "changes":changes,"agents":top(&mut agents), "other_count":others.len(), "other":top(&mut others),
        "alert_count":f.alerts.len(), "alerts":alerts,
    });
    if !o.roots.is_empty() {
        row["roots"] = previous.roots.report(&o.roots, f);
    }
    (row, code)
}

fn stream(o: &Options, mut out: impl Write) -> io::Result<u8> {
    let mut monitor = Monitor::default();
    if o.sensors {
        monitor.tick(Duration::MAX, false, true);
    }
    let mut sampler = Sampler::new();
    // First sample primes rate counters and intentionally returns None.
    let _ = sampler.sample();
    std::thread::sleep(Duration::from_millis(350));
    let mut changes = Changes::default();
    let mut code = 0;
    for seq in 1..=o.samples {
        let start = Instant::now();
        let budget = if seq == 1 {
            Duration::from_millis(1200)
        } else {
            o.interval.min(Duration::from_millis(350))
        };
        let fresh = o.sensors && monitor.refresh(budget);
        let frame = sampler
            .sample()
            .ok_or_else(|| io::Error::other("process sample failed"))?;
        let (mut record, status) = report(&frame, seq, o, &mut changes, &monitor, fresh);
        code = status;
        if !o.wait || status == 0 || seq == o.samples {
            if o.with_queue {
                record["queue"] = crate::queue::Store::local()
                    .and_then(|store| store.snapshot())
                    .map(|s| s.summary(&frame))
                    .unwrap_or_else(|_| json!({"status":"unavailable"}));
            }
            serde_json::to_writer(&mut out, &record)?;
            writeln!(out)?;
            out.flush()?;
            if o.wait {
                break;
            }
        }
        if seq < o.samples {
            std::thread::sleep(o.interval.saturating_sub(start.elapsed()));
        }
    }
    Ok(code)
}

/// Both executables share a single strict parser and exit contract. This mode
/// never loads preferences, enters terminal mode or writes a settings file.
pub fn run(args: &[String]) -> u8 {
    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        return crate::cli::output(|out| out.write_all(HELP.as_bytes()));
    }
    let opts = match parse(args) {
        Ok(o) => o,
        Err(message) => {
            eprintln!("error: {message}");
            return 2;
        }
    };
    crate::cli::status(stream(&opts, io::stdout().lock()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &str) -> Result<Options, String> {
        parse(
            &args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn reject_conflicting_modes_invalid_counts_and_overflow() {
        for args in [
            "--agents --sensors",
            "--agents --top 0",
            "--agents --jsonl 86401",
            "--min-idle-cores NaN",
            "--min-idle-cores -1",
            "--min-free-mib 18446744073709551615",
            "--sort io",
            "--no-sensors --no-sensors",
            "--interval 0",
            "--until-ready 3",
            "--until-ready 3 --max-builds 0 --jsonl 3",
            "--max-agents -1",
            "--max-cpu-c 85 --no-sensors",
            "--max-board-c NaN",
            "--max-gpu-c 251",
            "--max-agents 3 --until-ready 1",
        ] {
            assert!(options(args).is_err(), "{args}");
        }
    }

    #[test]
    fn a_missing_counter_cannot_pass_a_requested_budget() {
        let mut f = Frame {
            logical_cpus: 8,
            cpu: 0.75,
            ..Default::default()
        };
        f.mem.phys_total = 8192 * MIB;
        f.mem.phys_avail = 1024 * MIB;
        let capacity = Capacity::from_frame(&f, None);
        for (args, code) in [
            ("--min-idle-cores 2 --min-free-mib 1024", 0),
            ("--min-idle-cores 2.1", 3),
            ("--min-vram-mib 1", 4),
            ("--max-gpu-c 70", 4),
            ("--max-builds 0 --max-agents 0", 0),
            ("--min-free-mib 2048 --min-vram-mib 1", 3),
        ] {
            assert_eq!(capacity.check(&options(args).unwrap(), &mut 0).1, code);
        }
    }

    #[test]
    fn two_ready_observations_must_be_consecutive() {
        let opts = options("--until-ready 8 --max-builds 0 --max-agents 3 --max-cpu-c 65").unwrap();
        let mut c = Capacity::from_frame(&Frame::default(), None);
        let mut streak = 0;
        for (builds, agents, reading, code, expected) in [
            (0, 3, Some(65.), 3, 1),
            (0, 3, None, 4, 0),
            (0, 2, Some(62.), 3, 1),
            (0, 2, Some(65.1), 3, 0),
            (1, 0, Some(60.), 3, 0),
            (0, 4, Some(60.), 3, 0),
            (0, 3, Some(62.), 3, 1),
            (0, 3, Some(65.), 0, 2),
        ] {
            c.builds = builds;
            c.agents = agents;
            c.temperature[0] = reading;
            let (check, actual) = c.check(&opts, &mut streak);
            assert_eq!(actual, code);
            assert_eq!(check["ready_streak"], expected);
        }
    }

    #[test]
    fn changes_compare_all_groups_and_distinguish_the_first_observation() {
        let mut history = Changes::default();
        assert!(history.observe([1, 2].into()).is_null());
        assert_eq!(
            history.observe([2, 3, 4].into()),
            json!({"appeared":2,"disappeared":1})
        );
    }

    #[test]
    fn live_report_primes_rates_and_bounds_private_output() {
        let mut output = Vec::new();
        let opts = options("--agents --no-sensors --top 1").unwrap();
        assert_eq!(stream(&opts, &mut output).unwrap(), 0);
        let row: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(row["schema"], SCHEMA);
        assert!(row.get("queue").is_none());
        assert!(row.get("roots").is_none());
        assert!(row["machine"]["processes"].as_u64().unwrap() > 0);
        for key in ["agents", "other", "alerts"] {
            assert!(row[key].as_array().unwrap().len() <= 1);
        }
        let s = String::from_utf8(output).unwrap();
        assert_eq!(s.lines().count(), 1);
        for key in ["cmdline", "path", "label", "title", "subtitle", "image"] {
            assert!(!s.contains(&format!("\"{key}\":")));
        }
    }

    #[test]
    fn unavailable_hardware_has_no_previous_metrics() {
        assert_eq!(
            hardware(&Monitor::default(), true, false),
            json!({"status":"unavailable"})
        );
        assert_eq!(
            hardware(&Monitor::default(), false, false),
            json!({"status":"disabled"})
        );
    }
}
