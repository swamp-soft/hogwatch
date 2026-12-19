use super::*;
use crate::clock::Instant;
use crate::sampler::Sampler;
use crate::settings::is_valid_interval;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Duration;

pub const HELP: &str = "\
Cooperative local queue. Hogwatch never executes a task.
  --queue status [cost] [--jsonl N] [--interval S]   Estimates and current tasks
  --queue add TASK [cost]                           Enqueue a short task ID
  --queue edit TASK [--id N] [--name NEW] [cost]    Change a waiting task in place
  --queue claim [TASK [--id N]] --worker ID [--ttl SECS]
                                                    Claim a revision or first fitting task
  --queue renew TASK --lease N [--progress 0..100] [--ttl SECS]
  --queue release TASK --lease N                    Return the task to the tail
  --queue finish TASK --lease N                     Remove completed work
  --queue cancel TASK [--id N]                      Remove pending work only (alias: delete)
Costs: --cores 1 --memory-mib 1024 --vram-mib 0 --gpu-pct 0 (defaults, up to 3 decimal places for cores).
Task and worker IDs: 1..48 ASCII letters, digits, dots, dashes or underscores.
Start with a letter or digit. Use opaque IDs. Avoid personal data.
Lease TTL: 10..86400 seconds (default 300). Renew before it expires.
Returns 0 OK, 1 I/O error, 2 usage, 3 busy or empty, 4 unknown, 5 conflict.
Status is read-only. Estimates are conservative. Claims coordinate participants only.
Use --agent-guide to print the worker instructions (AGENTS.md).
";

enum Request {
    Status {
        cost: Demand,
        count: usize,
        interval: Duration,
    },
    Change(Action),
}

const USAGE: &str = "Invalid queue arguments. See --queue --help.";

fn parse(args: &[String]) -> Option<Request> {
    let mut it = args.iter().map(String::as_str).peekable();
    if it.next()? != "--queue" {
        return None;
    }
    let cmd = it.next().unwrap_or("status");
    let task = it.next_if(|s| !s.starts_with("--"));
    if task.is_some_and(|id| !valid_id(id)) {
        return None;
    }
    let mut flags = BTreeMap::new();
    while let Some(flag) = it.next() {
        if !flag.starts_with("--") || flags.insert(flag, it.next()?).is_some() {
            return None;
        }
    }
    let mut update = DemandUpdate::default();
    if matches!(cmd, "add" | "status" | "edit") {
        if let Some(s) = flags.remove("--cores") {
            update.millicores = Some(capacity::parse_cores(s)?);
        }
        if let Some(s) = flags.remove("--memory-mib") {
            update.memory_mib = Some(s.parse().ok()?);
        }
        if let Some(s) = flags.remove("--gpu-pct") {
            update.gpu_pct = Some(s.parse().ok()?);
        }
        if let Some(s) = flags.remove("--vram-mib") {
            update.vram_mib = Some(s.parse().ok()?);
        }
    }
    let cost = update.apply(Demand::default())?;
    let mut ttl = None;
    if matches!(cmd, "claim" | "renew")
        && let Some(s) = flags.remove("--ttl")
    {
        ttl = Some(s.parse().ok()?);
        if !valid_ttl(ttl?) {
            return None;
        }
    }
    let number = |value: &str| {
        value
            .parse::<u64>()
            .ok()
            .filter(|n| (1..MAX_SEQUENCE).contains(n))
    };
    let id = if task.is_some()
        && matches!(cmd, "claim" | "cancel" | "delete" | "edit")
        && let Some(s) = flags.remove("--id")
    {
        Some(number(s)?)
    } else {
        None
    };
    let request = match cmd {
        "status" if task.is_none() => {
            let count = flags.remove("--jsonl").unwrap_or("1").parse().ok()?;
            let secs = flags.remove("--interval").unwrap_or("1").parse().ok()?;
            if !(1..=86400).contains(&count) || !is_valid_interval(secs) {
                return None;
            }
            Request::Status {
                cost,
                count,
                interval: Duration::from_secs_f32(secs),
            }
        }
        "add" => Request::Change(Action::Add {
            task: task?.into(),
            demand: cost,
        }),
        "claim" => {
            let worker = flags.remove("--worker")?;
            if !valid_id(worker) {
                return None;
            }
            Request::Change(Action::Claim {
                task: task.map(str::to_string),
                id,
                worker: worker.into(),
                ttl: ttl.unwrap_or(DEFAULT_TTL),
            })
        }
        "renew" | "release" | "finish" => {
            let task = task?.to_owned();
            let lease = number(flags.remove("--lease")?)?;
            Request::Change(match cmd {
                "renew" => {
                    let progress = if let Some(s) = flags.remove("--progress") {
                        Some(s.parse::<u8>().ok().filter(|n| *n <= 100)?)
                    } else {
                        None
                    };
                    Action::Renew {
                        task,
                        lease,
                        progress,
                        ttl,
                    }
                }
                "release" => Action::Release { task, lease },
                _ => Action::Finish { task, lease },
            })
        }
        "cancel" | "delete" | "edit" => {
            let task = task?.into();
            if cmd == "edit" {
                let name = flags.remove("--name");
                if name.is_some_and(|s| !valid_id(s))
                    || (name.is_none() && update == DemandUpdate::default())
                {
                    return None;
                }
                Request::Change(Action::Edit {
                    task,
                    id,
                    name: name.map(str::to_owned),
                    cost: update,
                })
            } else {
                Request::Change(Action::Cancel { task, id })
            }
        }
        _ => return None,
    };
    flags.is_empty().then_some(request)
}

const SCHEMA: &str = "hogwatch.queue.v1";

pub(super) fn status(snapshot: &Snapshot, f: &Frame, cost: Demand, seq: usize) -> Value {
    let q = &snapshot.queue;
    let cap = Capacity::from_frame(f, q);
    let jobs = q
        .jobs()
        .iter()
        .map(|j| {
            let l = j.lease.as_ref();
            json!({"task":j.task, "id":j.id, "demand":j.demand,
            "state": if l.is_some() {"claimed"} else {"waiting"},
            "worker":l.map(|l|&l.worker),"expires_unix_ms":l.map(|l|l.expires_unix_ms),
            "progress":l.map(|l|l.progress),
            "estimate":l.is_none().then(||cap.estimate(j.demand))})
        })
        .collect::<Vec<_>>();
    let next = q
        .candidate(None, None, &cap)
        .ok()
        .map(|i| &q.jobs()[i].task);
    json!({"schema":SCHEMA,"status":"ok","seq":seq,"ts_unix_ms":snapshot.at,
        "capacity":cap,"estimate":cap.estimate(cost),"slots":cap.compare(cost),"next":next,
        "waiting":jobs.len()-q.active(),"claimed":q.active(),"tasks":jobs})
}

fn response(result: Result<Job, Rejection>, operation: &str) -> (Value, u8) {
    match result {
        Ok(job) => {
            let l = job.lease.as_ref();
            let receipt = matches!(operation, "claim" | "renew")
                .then_some(l)
                .flatten();
            (
                json!({"schema":SCHEMA,"status":"ok","operation":operation,
                "task":job.task,"id":job.id,"demand":job.demand,
                "lease":receipt.map(|l|l.number), "worker":receipt.map(|l|&l.worker),
                "expires_unix_ms":receipt.map(|l|l.expires_unix_ms),
                "progress":receipt.map(|l|l.progress)}),
                0,
            )
        }
        Err(reason) => {
            let (state, code) = match reason {
                Rejection::Busy(_) | Rejection::Empty => ("busy", 3),
                Rejection::Unknown(_) => ("unknown", 4),
                Rejection::Invalid => ("invalid", 2),
                _ => ("conflict", 5),
            };
            (
                json!({"schema":SCHEMA,"status":state,"operation":operation,"reason":reason.reason()}),
                code,
            )
        }
    }
}

fn write_line(out: &mut impl Write, v: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &v)?;
    writeln!(out)?;
    out.flush()
}

fn prime() -> Sampler {
    let mut sampler = Sampler::new();
    let _ = sampler.sample();
    std::thread::sleep(Duration::from_millis(350));
    sampler
}

fn execute(request: Request, operation: &str, mut out: impl Write) -> io::Result<u8> {
    let store = Store::local()?;
    match request {
        Request::Change(action) => {
            let frame = if matches!(action, Action::Claim { .. }) {
                prime().sample()
            } else {
                None
            };
            let (row, code) = response(store.change(action, frame.as_ref())?, operation);
            write_line(&mut out, row)?;
            Ok(code)
        }
        Request::Status {
            cost,
            count,
            interval,
        } => {
            let mut sampler = prime();
            for seq in 1..=count {
                let at = Instant::now();
                let frame = sampler
                    .sample()
                    .ok_or_else(|| io::Error::other("Capacity sample failed"))?;
                write_line(&mut out, status(&store.snapshot()?, &frame, cost, seq))?;
                if seq < count {
                    std::thread::sleep(interval.saturating_sub(at.elapsed()));
                }
            }
            Ok(0)
        }
    }
}

pub fn run(args: &[String]) -> u8 {
    if args.iter().any(|s| matches!(s.as_str(), "--help" | "-h")) {
        return crate::cli::output(|out| out.write_all(HELP.as_bytes()));
    }
    let Some(request) = parse(args) else {
        eprintln!("error: {USAGE}");
        return 2;
    };
    let operation = args.get(1).map_or("status", String::as_str);
    crate::cli::status(execute(request, operation, io::stdout().lock()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn valid(s: &str) -> bool {
        parse(
            &format!("--queue {s}")
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>(),
        )
        .is_some()
    }
    #[test]
    fn rejects_mixed_operations_ambiguous_costs_and_payloads() {
        assert_eq!(capacity::parse_cores("1.01"), Some(1010));
        assert_eq!(capacity::parse_cores("0.125"), Some(125));
        for cmd in [
            "status",
            "status --jsonl 3 --cores 1.5",
            "add lint --memory-mib 128",
            "claim --worker w",
            "claim build --worker w --ttl 60",
            "claim build --id 7 --worker w",
            "renew build --lease 2 --progress 65",
            "release build --lease 2",
            "finish build --lease 2",
            "cancel lint --id 1",
            "delete lint",
            "edit lint --name vet --id 1",
            "edit lint --cores 0.25 --vram-mib 0",
        ] {
            assert!(valid(cmd), "{cmd}");
        }
        for cmd in [
            "status --cores NaN",
            "status --cores 0.0001",
            "add build --cores 0",
            "add build --cores 1000000000",
            "add ../bad",
            "add ;run",
            "add x --command do",
            "claim --worker abc --ttl 9",
            "claim --id 7 --worker abc",
            "claim x --id 0 --worker abc",
            "claim x --id 9007199254740991 --worker abc",
            "claim x --id 7 --id 8 --worker abc",
            "add x --id 7",
            "add x --memory-mib 0",
            "status --jsonl 0",
            "status --interval 0.3",
            "renew build --lease 2 --progress 101",
            "finish build",
            "add x --cores 1 --cores 2",
            "claim x --worker abc --worker def",
            "claim --worker x --jsonl 2",
            "release x --lease 0",
            "status --top 1",
            "cancel x --lease 1",
            "edit x",
            "edit x --name ../bad",
            "edit x --memory-mib 0",
            "status --gpu-pct 101",
            "edit x --id 2",
            "finish y --lease 1 --ttl 20",
        ] {
            assert!(!valid(cmd), "{cmd}");
        }
    }
}
