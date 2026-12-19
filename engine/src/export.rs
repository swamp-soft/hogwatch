//! Zero-dependency NDJSON (`--jsonl`) telemetry stream writer for downstream DuckDB / Polars /
//! Apache Parquet flight recorders.
//!
//! Emits one flat, RFC-8259-escaped JSON object per process per sample so external tools can
//! convert traces directly to Zstd-compressed columnar Parquet without bloating the live monitor.

use crate::clock::Instant;
use std::io::{self, BufWriter, Write};
use std::time::Duration;

use hogwatch_core::{FlagCode, OwnerKind, Role, Severity, ToolKind};

use crate::model::{Frame, Proc};
use crate::sampler::Sampler;

/// Stream `samples` live process snapshots (at `interval`) as newline-delimited JSON to `out`.
/// Stops cleanly if the downstream pipe closes (`BrokenPipe`).
pub fn stream_jsonl(samples: usize, interval: Duration, out: impl Write) -> io::Result<()> {
    if samples == 0 {
        return Ok(());
    }
    let mut w = BufWriter::with_capacity(64 * 1024, out);
    let mut s = Sampler::new();
    let _ = s.sample();
    std::thread::sleep(Duration::from_millis(350));

    for seq in 1..=samples {
        let t0 = Instant::now();
        if let Some(frame) = s.sample() {
            if let Err(e) = write_frame_jsonl(&frame, seq as u64, &mut w) {
                if e.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(e);
            }
            if let Err(e) = w.flush() {
                if e.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(e);
            }
        }
        if seq < samples {
            std::thread::sleep(interval.saturating_sub(t0.elapsed()));
        }
    }
    Ok(())
}

/// Serialize every process in `frame` as one compact NDJSON line into `w`.
pub fn write_frame_jsonl(frame: &Frame, seq: u64, w: &mut impl Write) -> io::Result<()> {
    for p in &frame.procs {
        let g = &frame.groups[p.group];
        write_proc_line(frame.ts_unix_ms, seq, p, &g.title, g.kind, w)?;
    }
    Ok(())
}

fn write_proc_line(
    ts_unix_ms: i64,
    seq: u64,
    p: &Proc,
    group_title: &str,
    owner: OwnerKind,
    w: &mut impl Write,
) -> io::Result<()> {
    write!(
        w,
        "{{\"ts_unix_ms\":{ts_unix_ms},\"seq\":{seq},\"pid\":{},\"ppid\":{},\"create_time\":{},\"image\":",
        p.pid, p.ppid, p.create_time
    )?;
    write_json_str(w, &p.image)?;
    w.write_all(b",\"group\":")?;
    write_json_str(w, group_title)?;
    write!(
        w,
        ",\"owner\":\"{}\",\"role\":\"{}\",\"tool\":\"{}\",\"label\":",
        owner_str(owner),
        role_str(p.role),
        tool_str(p.tool),
    )?;
    write_json_str(w, &p.label)?;
    write!(
        w,
        ",\"cpu\":{:.4},\"cpu_10m\":{:.4},\"mem\":{},\"commit\":{},\"ws\":{},\"gpu\":{},\"vram\":",
        finite_or_zero(p.cpu),
        finite_or_zero(p.cpu_avg_10m),
        p.mem,
        Nullable((!cfg!(target_os = "macos")).then_some(p.commit)),
        p.working_set,
        Nullable(p.gpu.filter(|v| v.is_finite())),
    )?;
    match p.vram {
        Some(v) => write!(w, "{v}")?,
        None => w.write_all(b"null")?,
    }
    write!(
        w,
        ",\"threads\":{},\"handles\":{},\"handle_delta_10m\":{},\"thread_delta_10m\":{},\"io_read\":{},\"io_write\":{},\"age_secs\":{},\"orphaned\":{},\"hung_secs\":{},\"severity\":",
        p.threads,
        Nullable(p.handles_available.then_some(p.handles)),
        Nullable(p.handles_available.then_some(p.handle_delta_10m)),
        p.thread_delta_10m,
        Nullable(p.io_available.then_some(p.io_read)),
        Nullable(p.io_available.then_some(p.io_write)),
        p.age_secs,
        p.orphaned,
        Nullable(cfg!(windows).then_some(p.hung_secs)),
    )?;
    match p.worst {
        Some(sev) => write!(w, "\"{}\"", severity_str(sev))?,
        None => w.write_all(b"null")?,
    }
    w.write_all(b",\"flags\":[")?;
    for (i, fl) in p.flags.iter().enumerate() {
        if i > 0 {
            w.write_all(b",")?;
        }
        write!(w, "\"{}\"", flag_code_str(fl.code))?;
    }
    w.write_all(b"]}\n")
}

/// Write missing counters as JSON null without allocating a temporary string.
struct Nullable<T>(Option<T>);
impl<T: std::fmt::Display> std::fmt::Display for Nullable<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(value) => value.fmt(f),
            None => f.write_str("null"),
        }
    }
}

#[inline]
fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Write an RFC-8259 pure-ASCII JSON-escaped quoted string directly to `w`.
/// Escaping code points >= `0x7F` as `\uXXXX` (with UTF-16 surrogate pairs above the BMP) ensures
/// PowerShell pipelines and non-UTF-8 console code pages can never corrupt non-ASCII labels (e.g. `·`).
fn write_json_str(w: &mut impl Write, s: &str) -> io::Result<()> {
    w.write_all(b"\"")?;
    for ch in s.chars() {
        match ch {
            '"' => w.write_all(b"\\\"")?,
            '\\' => w.write_all(b"\\\\")?,
            '\u{08}' => w.write_all(b"\\b")?,
            '\u{0C}' => w.write_all(b"\\f")?,
            '\n' => w.write_all(b"\\n")?,
            '\r' => w.write_all(b"\\r")?,
            '\t' => w.write_all(b"\\t")?,
            c if (c as u32) < 0x20 || c == '\x7f' => write!(w, "\\u{:04x}", c as u32)?,
            c if c.is_ascii() => w.write_all(&[c as u8])?,
            c => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    write!(w, "\\u{:04x}", *u)?;
                }
            }
        }
    }
    w.write_all(b"\"")
}

pub(crate) fn owner_str(k: OwnerKind) -> &'static str {
    match k {
        OwnerKind::Agent => "Agent",
        OwnerKind::Game => "Game",
        OwnerKind::App => "App",
        OwnerKind::Background => "Background",
        OwnerKind::System => "System",
    }
}

fn role_str(r: Role) -> &'static str {
    match r {
        Role::Agent(_) => "Agent",
        Role::Game => "Game",
        Role::Launcher => "Launcher",
        Role::System => "System",
        Role::Plain => "Plain",
    }
}

pub(crate) fn tool_str(t: ToolKind) -> &'static str {
    match t {
        ToolKind::Shell => "Shell",
        ToolKind::Runtime => "Runtime",
        ToolKind::Build => "Build",
        ToolKind::Search => "Search",
        ToolKind::Vcs => "Vcs",
        ToolKind::Watcher => "Watcher",
        ToolKind::Network => "Network",
        ToolKind::Content => "Content",
        ToolKind::Backup => "Backup",
        ToolKind::Browser => "Browser",
        ToolKind::Editor => "Editor",
        ToolKind::Other => "Other",
    }
}

pub(crate) fn severity_str(s: Severity) -> &'static str {
    match s {
        Severity::Info => "Info",
        Severity::Warn => "Warn",
        Severity::Critical => "Critical",
    }
}

pub(crate) fn flag_code_str(c: FlagCode) -> &'static str {
    match c {
        FlagCode::Runaway => "Runaway",
        FlagCode::MemoryHog => "MemoryHog",
        FlagCode::MemoryGrowth => "MemoryGrowth",
        FlagCode::Orphan => "Orphan",
        FlagCode::LeakedWatcher => "LeakedWatcher",
        FlagCode::TempDirExe => "TempDirExe",
        FlagCode::KnownBadName => "KnownBadName",
        FlagCode::UnexpectedGpu => "UnexpectedGpu",
        FlagCode::Swarm => "Swarm",
        FlagCode::HandleLeak => "HandleLeak",
        FlagCode::ThreadLeak => "ThreadLeak",
        FlagCode::Hung => "Hung",
        FlagCode::SuspiciousSpawn => "SuspiciousSpawn",
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hogwatch_core::{Flag, FlagCode, OwnerKind, Role, Severity, ToolKind};

    use super::*;
    use crate::model::Group;

    #[test]
    fn jsonl_escapes_strings_and_handles_nulls_and_nans() {
        let mut frame = Frame {
            ts_unix_ms: 1_700_000_000_000,
            ..Default::default()
        };
        frame.groups.push(Group {
            key: 1,
            kind: OwnerKind::Agent,
            agent: None,
            title: Arc::from("Agent \"A\"\\1"),
            subtitle: Arc::from(""),
            members: vec![0],
            cpu: 0.5,
            cpu_avg_10m: 0.5,
            mem: 1024,
            commit: 2048,
            gpu: None,
            vram: 0,
            vram_unknown: false,
            spark: Arc::from([]),
            flags: Vec::new(),
            worst: Some(Severity::Warn),
        });
        frame.procs.push(Proc {
            pid: 42,
            ppid: 10,
            create_time: 99,
            group: 0,
            tree_parent: None,
            image: Arc::from("pwsh.exe"),
            label: Arc::from("pwsh · line\n1"),
            exe: None,
            cmdline: None,
            role: Role::Plain,
            tool: ToolKind::Shell,
            cpu: f32::NAN,
            cpu_avg_10m: 0.75,
            mem: 1024,
            commit: 2048,
            working_set: 1500,
            gpu: None,
            gpu_engine: Default::default(),
            vram: None,
            vram_raw: 0,
            age_secs: 3600,
            threads: 12,
            handles: 400,
            handle_delta_10m: 50,
            thread_delta_10m: 2,
            io_available: true,
            handles_available: true,
            io_read: 100,
            io_write: 200,
            orphaned: false,
            hung_secs: 15,
            flags: vec![Flag {
                severity: Severity::Warn,
                code: FlagCode::Hung,
                reason: "window unresponsive for 15 s".into(),
            }],
            worst: Some(Severity::Warn),
        });

        let mut buf = Vec::new();
        write_frame_jsonl(&frame, 7, &mut buf).unwrap();
        let line = String::from_utf8(buf).unwrap();
        assert!(line.ends_with('\n'));
        assert!(line.is_ascii(), "JSONL output must be pure ASCII: {line}");
        assert!(line.contains(r#""ts_unix_ms":1700000000000"#));
        assert!(line.contains(r#""group":"Agent \"A\"\\1""#));
        assert!(line.contains(r#""label":"pwsh \u00b7 line\n1""#));
        assert!(line.contains(r#""cpu":0.0000"#));
        assert!(line.contains(r#""vram":null"#));
        assert!(line.contains(r#""gpu":null"#));
        let row: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(row["label"], "pwsh · line\n1");
        assert_eq!(row["hung_secs"].as_u64(), cfg!(windows).then_some(15));
        assert_eq!(
            row["commit"].as_u64(),
            (!cfg!(target_os = "macos")).then_some(2048)
        );
        assert!(line.contains(r#""flags":["Hung"]"#));
    }
}
