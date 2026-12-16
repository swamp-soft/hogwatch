//! Opt-in tree totals. Follow parents across group boundaries, without exposing
//! labels or command lines. A process may contribute to only one requested tree.
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::{Frame, rounded};

pub(super) fn parse(input: &str) -> Option<Vec<u32>> {
    let mut roots = Vec::new();
    for token in input.split(',') {
        if roots.len() == 64 || token.len() > 10 || !token.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let pid = token.parse().ok()?;
        if pid == 0 || roots.contains(&pid) {
            return None;
        }
        roots.push(pid);
    }
    Some(roots)
}

#[derive(Default)]
pub(super) struct Tracker {
    // None is terminal. A transient gap cannot be filled by an unrelated process.
    pinned: HashMap<u32, Option<i64>>,
}

#[derive(Clone, Copy)]
struct Node {
    pid: u32,
    parent: u32,
    born: i64,
}

#[derive(Default)]
struct Usage {
    count: usize,
    cores: f32,
    ram: u64,
    gpu: Option<f32>,
    vram: Option<u64>,
    gpu_count: usize,
    vram_count: usize,
}

impl Tracker {
    fn assign(&mut self, roots: &[u32], nodes: &[Node]) -> (Vec<&'static str>, Vec<Option<usize>>) {
        let index: HashMap<_, _> = nodes.iter().enumerate().map(|(i, n)| (n.pid, i)).collect();
        let boundaries: HashSet<_> = roots.iter().copied().collect();
        // Two flat arrays form sibling lists. No recursion, even on cyclic snapshots.
        let mut first = vec![None; nodes.len()];
        let mut next = vec![None; nodes.len()];
        for (i, child) in nodes.iter().enumerate() {
            if child.born > 0
                && !boundaries.contains(&child.pid)
                && let Some(&p) = index.get(&child.parent)
                && nodes[p].born > 0
                && nodes[p].born <= child.born
            {
                next[i] = first[p].replace(i);
            }
        }
        let mut owners = vec![None; nodes.len()];
        let mut stack = Vec::new();
        let mut states = Vec::with_capacity(roots.len());
        for (slot, &pid) in roots.iter().enumerate() {
            let Some(&i) = index.get(&pid).filter(|&&i| nodes[i].born > 0) else {
                self.pinned.insert(pid, None);
                states.push("missing");
                continue;
            };
            let born = Some(nodes[i].born);
            if *self.pinned.entry(pid).or_insert(born) != born {
                states.push("unverified");
                continue;
            }
            states.push("ok");
            stack.push(i);
            while let Some(pos) = stack.pop() {
                if owners[pos].is_some() {
                    continue;
                }
                owners[pos] = Some(slot);
                let mut child = first[pos];
                while let Some(j) = child {
                    stack.push(j);
                    child = next[j];
                }
            }
        }
        (states, owners)
    }

    pub(super) fn report(&mut self, roots: &[u32], f: &Frame) -> Value {
        let nodes: Vec<_> = f
            .procs
            .iter()
            .map(|p| Node {
                pid: p.pid,
                parent: p.ppid,
                born: p.create_time,
            })
            .collect();
        let (states, owners) = self.assign(roots, &nodes);
        let mut totals: Vec<_> = roots.iter().map(|_| Usage::default()).collect();
        for (p, slot) in f.procs.iter().zip(owners) {
            let Some(i) = slot else { continue };
            let u = &mut totals[i];
            u.count += 1;
            u.cores += p.cpu;
            u.ram = u.ram.saturating_add(p.mem);
            if f.gpu.per_process() {
                if let Some(g) = p.gpu {
                    u.gpu = Some(u.gpu.unwrap_or_default().max(g));
                    u.gpu_count += 1;
                }
                if let Some(v) = p.vram {
                    u.vram = Some(u.vram.unwrap_or_default().saturating_add(v));
                    u.vram_count += 1;
                }
            }
        }
        Value::Array(roots.iter().zip(states).zip(totals).map(|((&pid, state), u)| {
            if state != "ok" {
                return json!({"pid":pid, "state":state});
            }
            json!({"pid":pid, "state":state, "processes":u.count, "cpu_cores":rounded(u.cores), "memory_bytes":u.ram,
                "gpu_pct":u.gpu.map(rounded), "vram_bytes":u.vram, "gpu_partial":u.gpu_count != u.count, "vram_partial":u.vram_count != u.count})
        }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(pid: u32, parent: u32, born: i64) -> Node {
        Node { pid, parent, born }
    }

    #[test]
    fn strict_pid_bounds() {
        for input in ["", "0", "1,2,", "5,5", "-2", "2, 3", "+1", "4294967296"] {
            assert!(parse(input).is_none(), "{input}");
        }
        let ids = (1..=64)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(parse(&ids).unwrap().len(), 64);
        assert!(parse(&format!("{ids},65")).is_none());
    }

    #[test]
    fn nested_roots_are_disjoint_and_never_follow_younger_parents() {
        let nodes = [
            node(2, 1, 9),
            node(1, 0, 5),
            node(3, 2, 10),
            node(4, 1, 1),
            node(5, 6, 9),
            node(6, 5, 9),
            node(7, 1, 6),
        ];
        let mut t = Tracker::default();
        let (states, owners) = t.assign(&[1, 2], &nodes);
        assert_eq!(states, ["ok", "ok"]);
        assert_eq!(
            owners,
            [Some(1), Some(0), Some(1), None, None, None, Some(0)]
        );
    }

    #[test]
    fn gaps_and_pid_reuse_are_terminal() {
        let mut t = Tracker::default();
        let ids = [1, 2];
        assert_eq!(
            t.assign(&ids, &[node(1, 0, 3), node(2, 0, 4)]).0,
            ["ok", "ok"]
        );
        assert_eq!(t.assign(&ids, &[node(1, 0, 3)]).0, ["ok", "missing"]);
        let (states, owners) = t.assign(&ids, &[node(1, 0, 7), node(2, 0, 8), node(3, 1, 9)]);
        assert_eq!(states, ["unverified", "unverified"]);
        assert_eq!(owners, [None; 3]);
    }

    #[test]
    fn live_totals_are_anonymous() {
        let pid = std::process::id();
        let opts = super::super::parse(&[
            "--agents".into(),
            "--roots".into(),
            pid.to_string(),
            "--no-sensors".into(),
        ])
        .unwrap();
        let mut buf = vec![];
        assert_eq!(super::super::stream(&opts, &mut buf).unwrap(), 0);
        let row: Value = serde_json::from_slice(&buf).unwrap();
        let r = &row["roots"][0];
        assert_eq!(r["pid"], pid);
        assert_eq!(r["state"], "ok");
        assert!(r["processes"].as_u64().unwrap() >= 1);
        assert!(r["cpu_cores"].is_number() && r["memory_bytes"].is_number());
        assert!(
            r.as_object()
                .unwrap()
                .values()
                .filter_map(Value::as_str)
                .all(|s| s == "ok")
        );
    }
}
