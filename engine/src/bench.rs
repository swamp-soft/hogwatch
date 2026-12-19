//! Headless sampler benchmark (`--bench N [--dump]`).

use crate::clock::Instant;
use std::io::{self, Write};
use std::time::Duration;

use crate::model::Group;
use crate::sampler::Sampler;

const GIB: f64 = 1_073_741_824.0;
const MIB: f64 = 1_048_576.0;

pub fn run(n: usize, dump: bool, out: &mut dyn Write) -> io::Result<()> {
    if n == 0 {
        return writeln!(out, "samples 0 (pass a count >= 1)");
    }
    let mut s = Sampler::new().with_memory();
    let _ = s.sample();
    std::thread::sleep(Duration::from_millis(500));
    let mut costs = Vec::with_capacity(n);
    let mut last = None;
    let start = Instant::now();
    for i in 0..n {
        let t = Instant::now();
        if let Some(f) = s.sample() {
            costs.push(t.elapsed());
            last = Some(f);
        }
        if i + 1 < n {
            std::thread::sleep(Duration::from_secs(1).saturating_sub(t.elapsed()));
        }
    }
    let wall = start.elapsed();
    costs.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let Some(f) = last else {
        return writeln!(out, "no frames");
    };
    writeln!(
        out,
        "samples {}  wall {:.1}s",
        costs.len(),
        wall.as_secs_f64()
    )?;
    let p99_idx = (costs.len() * 99 / 100).min(costs.len() - 1);
    let other_ms = (ms(f.sample_cost)
        - ms(f.gpu_cost)
        - ms(f.snap_cost)
        - ms(f.hung_cost)
        - ms(f.memory_cost))
    .max(0.0);
    writeln!(
        out,
        "sample cost ms: min {:.2}  p50 {:.2}  p95 {:.2}  p99 {:.2}  max {:.2}   (last: snap {:.2}, gpu {:.2}, hung {:.2}, memory {:.2}, proc {:.2})",
        ms(costs[0]),
        ms(costs[costs.len() / 2]),
        ms(costs[(costs.len() * 95 / 100).min(costs.len() - 1)]),
        ms(costs[p99_idx]),
        ms(costs[costs.len() - 1]),
        ms(f.snap_cost),
        ms(f.gpu_cost),
        ms(f.hung_cost),
        ms(f.memory_cost),
        other_ms
    )?;
    writeln!(
        out,
        "self: cpu {:.3} cores  memory {:.1} MB",
        f.self_cpu,
        f.self_mem as f64 / MIB
    )?;
    writeln!(
        out,
        "machine: cpu {:.1}%  procs {}  groups {}  alerts {}  gpu {}  unattributed {:.2} cores",
        f.cpu * 100.0,
        f.procs.len(),
        f.groups.len(),
        f.alerts.len(),
        if f.gpu.available {
            format!(
                "{:.0}%  vram {:.2}/{:.2} GB",
                f.gpu.util,
                f.gpu.vram_used as f64 / GIB,
                f.gpu.vram_total as f64 / GIB
            )
        } else {
            "unavailable".into()
        },
        f.unattributed
    )?;
    let mut g: Vec<&Group> = f.groups.iter().collect();
    g.sort_by(|a, b| b.cpu_avg_10m.total_cmp(&a.cpu_avg_10m));
    writeln!(out, "top groups by CPU (avg over the run):")?;
    for x in g.iter().take(12) {
        writeln!(
            out,
            "  {:<44} {:>10?} {:>6.2} cores  {:>8.0} MB  gpu {:>4}  n={}",
            truncate(&x.title, 44),
            x.kind,
            x.cpu_avg_10m,
            x.mem as f64 / MIB,
            crate::fmt::pct(x.gpu),
            x.members.len()
        )?;
    }
    if dump || std::env::var_os("HOGWATCH_DUMP").is_some() {
        writeln!(out, "all groups:")?;
        for x in &g {
            let labels: Vec<String> = x
                .members
                .iter()
                .take(4)
                .map(|&m| {
                    format!(
                        "{} [{:?}]",
                        crate::fmt::sanitize_meta(&f.procs[m].label, 128),
                        f.procs[m].tool
                    )
                })
                .collect();
            writeln!(
                out,
                "  {:<40} {:>10?} n={:<3} {}",
                truncate(&x.title, 40),
                x.kind,
                x.members.len(),
                labels.join(" | ")
            )?;
        }
    }
    writeln!(out, "alerts:")?;
    for a in f.alerts.iter().take(20) {
        let base = a.proc_.map_or_else(
            || f.groups[a.group].title.to_string(),
            |i| format!("{} ({})", f.procs[i].label, f.procs[i].pid),
        );
        let who = if a.count > 1 {
            format!("{}× {base}", a.count)
        } else {
            base
        };
        writeln!(
            out,
            "  {:?} {:?} {} — {}",
            a.severity,
            a.flag.code,
            crate::fmt::sanitize_meta(&who, 160),
            crate::fmt::sanitize_meta(&a.flag.reason, 256)
        )?;
    }
    Ok(())
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        crate::fmt::sanitize_meta(s, n)
    } else {
        crate::fmt::sanitize_meta(s, n - 1) + "…"
    }
}
