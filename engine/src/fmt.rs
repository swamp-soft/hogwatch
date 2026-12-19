//! Shared formatting, label naming, and zero-allocation ASCII text utilities.

use std::cmp::Ordering;

use hogwatch_core::{FlagCode, OwnerKind, Role, ToolKind};

use crate::model::{MemStats, Proc};
use crate::sampler::agent_name;

pub const HANDLE_UNIT: &str = if crate::WINDOWS {
    "handles"
} else {
    "visible FDs"
};
/// Describe the counters actually sampled on this platform. In particular
/// macOS has no process or system commit reading in this provider.
pub fn memory_detail(mem: u64, commit: u64) -> String {
    if cfg!(target_os = "macos") {
        format!("{} footprint/RSS", bytes(mem))
    } else if crate::WINDOWS {
        format!("{} private · {} commit", bytes(mem), bytes(commit))
    } else {
        format!("{} anon · {} anon + swap", bytes(mem), bytes(commit))
    }
}

pub fn memory_capacity(m: &MemStats) -> String {
    if m.commit_limit > 0 {
        format!(
            "of {} · commit {}/{}",
            bytes(m.phys_total),
            bytes(m.commit_total),
            bytes(m.commit_limit)
        )
    } else if m.phys_total > 0 {
        format!(
            "of {} · {} available",
            bytes(m.phys_total),
            bytes(m.phys_avail)
        )
    } else {
        "Capacity unavailable".into()
    }
}

pub const UNATTRIBUTED: &str = if crate::WINDOWS {
    "Interrupts, DPCs and sampling skew (not charged to a process)"
} else {
    "Kernel time and sampling skew outside process totals"
};

/// Format a byte count with three significant digits (`MB`, `GB`, `TB`).
pub fn bytes(b: u64) -> String {
    const K: f64 = 1024.0;
    let v = b as f64;
    let mb = v / (K * K);
    if mb < 0.05 {
        "0 MB".into()
    } else if mb < 10.0 {
        format!("{mb:.1} MB")
    } else if mb < K {
        format!("{mb:.0} MB")
    } else {
        let gb = v / (K * K * K);
        if gb < 10.0 {
            format!("{gb:.2} GB")
        } else if gb < 100.0 {
            format!("{gb:.1} GB")
        } else if gb < K {
            format!("{gb:.0} GB")
        } else {
            let tb = v / (K * K * K * K);
            if tb < 10.0 {
                format!("{tb:.2} TB")
            } else if tb < 100.0 {
                format!("{tb:.1} TB")
            } else {
                format!("{tb:.0} TB")
            }
        }
    }
}

/// CPU as a percent of the whole machine, from cores.
pub fn cpu_pct(cores: f32, logical: u32) -> String {
    let p = cores / logical.max(1) as f32 * 100.0;
    if p < 0.05 {
        "0%".into()
    } else if p < 10.0 {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
}

pub fn handles(p: &Proc) -> String {
    if !p.handles_available {
        return "—".into();
    }
    let count = thousands(p.handles.into());
    if p.handle_delta_10m >= 200 {
        format!("{count} (+{})", thousands(p.handle_delta_10m as u64))
    } else {
        count
    }
}

pub fn io_bytes(available: bool, n: u64) -> String {
    if available { bytes(n) } else { "—".into() }
}

pub fn pct(value: Option<f32>) -> String {
    let Some(p) = value else { return "—".into() };
    if p < 0.5 {
        "0%".into()
    } else {
        format!("{p:.0}%")
    }
}

pub fn age(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d {}h", secs / 86_400, secs % 86_400 / 3600),
    }
}

/// Human label for a sparkline window covering `samples` ticks at `interval_secs` each.
pub fn spark_window(samples: usize, interval_secs: f32) -> String {
    let mins = (samples as f32 * interval_secs) / 60.0;
    if mins < 1.0 {
        format!("{}s", (samples as f32 * interval_secs).round() as u32)
    } else if (mins - mins.round()).abs() < 0.05 {
        format!("{} min", mins.round() as u32)
    } else {
        format!("{mins:.1} min")
    }
}

pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// ASCII case-insensitive ordering without allocating.
pub fn cmp_ci(a: &str, b: &str) -> Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

/// ASCII case-insensitive substring test without allocating.
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

pub fn kind_name(k: OwnerKind) -> &'static str {
    match k {
        OwnerKind::Agent => "AGENT",
        OwnerKind::Game => "GAME",
        OwnerKind::App => "APP",
        OwnerKind::Background => "BACKGROUND",
        OwnerKind::System => {
            if crate::WINDOWS {
                "WINDOWS"
            } else {
                "LINUX"
            }
        }
    }
}

pub fn code_name(c: FlagCode) -> &'static str {
    match c {
        FlagCode::Runaway => "RUNAWAY",
        FlagCode::MemoryHog => "MEMORY",
        FlagCode::MemoryGrowth => "GROWING",
        FlagCode::Orphan => "ORPHAN",
        FlagCode::LeakedWatcher => "LEAKED",
        FlagCode::TempDirExe => "TEMP DIR",
        FlagCode::KnownBadName => "KNOWN BAD",
        FlagCode::UnexpectedGpu => "GPU",
        FlagCode::Swarm => "SWARM",
        FlagCode::HandleLeak => "HANDLES",
        FlagCode::ThreadLeak => "THREADS",
        FlagCode::Hung => "HUNG",
        FlagCode::SuspiciousSpawn => "SECURITY",
    }
}

pub fn tool_name(t: ToolKind) -> &'static str {
    match t {
        ToolKind::Shell => "shell",
        ToolKind::Runtime => "runtime",
        ToolKind::Build => "build",
        ToolKind::Search => "search",
        ToolKind::Vcs => "vcs",
        ToolKind::Watcher => "watcher",
        ToolKind::Network => "network",
        ToolKind::Content => "content",
        ToolKind::Backup => "backup",
        ToolKind::Browser => "browser",
        ToolKind::Editor => "editor",
        ToolKind::Other => "process",
    }
}

/// Descriptive subtitle for a process's kind (`"Antigravity agent"`, `"game"`, `"system"`, `"shell"`, ...).
pub fn proc_kind_label(p: &Proc) -> String {
    match p.role {
        Role::Agent(k) => format!("{} agent", agent_name(k)),
        Role::Game => "game".into(),
        Role::System => "system".into(),
        Role::Launcher => "launcher".into(),
        Role::Plain => tool_name(p.tool).into(),
    }
}

/// Open Windows Explorer selecting `exe`, resolving `explorer.exe` under `%SystemRoot%`.
#[cfg(windows)]
pub fn open_location(exe: &str) -> std::io::Result<()> {
    let explorer = std::path::PathBuf::from(crate::sys::system_root()).join("explorer.exe");
    let mut cmd = std::process::Command::new(explorer);
    if exe.contains(',') {
        // Explorer treats unquoted commas inside `/select,` as argument separators; fall back to parent dir.
        let parent = std::path::Path::new(exe)
            .parent()
            .unwrap_or_else(|| std::path::Path::new(exe));
        cmd.arg(parent);
    } else {
        cmd.arg(format!("/select,{exe}"));
    }
    cmd.spawn().map(|_| ())
}

/// Format current local wall-clock time as `HH:MM:SS` using Win32 `GetLocalTime` (zero extra deps).
#[cfg(windows)]
pub fn local_hms() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: plain FFI call returning a value by copy.
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

#[cfg(target_arch = "wasm32")]
pub fn open_location(_: &str) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "This demo has no files. The app opens the folder.",
    ))
}

#[cfg(target_arch = "wasm32")]
pub fn local_hms() -> String {
    let now = js_sys::Date::new_0();
    format!(
        "{:02}:{:02}:{:02}",
        now.get_hours(),
        now.get_minutes(),
        now.get_seconds()
    )
}

#[cfg(unix)]
pub fn open_location(exe: &str) -> std::io::Result<()> {
    let parent = std::path::Path::new(exe)
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    #[cfg(target_os = "linux")]
    let program = "/usr/bin/xdg-open";
    #[cfg(target_os = "macos")]
    let program = "/usr/bin/open";
    let mut child = std::process::Command::new(program)
        .arg(parent)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(unix)]
pub fn local_hms() -> String {
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: time accepts a null output and localtime_r writes a tm on success.
    let t = unsafe {
        let now = libc::time(std::ptr::null_mut());
        if libc::localtime_r(&now, tm.as_mut_ptr()).is_null() {
            return "--:--:--".into();
        }
        tm.assume_init()
    };
    format!("{:02}:{:02}:{:02}", t.tm_hour, t.tm_min, t.tm_sec)
}

/// Strip terminal control codes (including ANSI ESC/OSC) and bidi/zero-width spoofing code points
/// from theme and session metadata so `--list-themes` and UI headers stay safe for shared `.ini` files.
pub(crate) fn sanitize_meta(s: &str, max_chars: usize) -> String {
    s.chars()
        .filter(|&c| {
            if c.is_control() {
                return false;
            }
            let cp = c as u32;
            !matches!(
                cp,
                0x061C | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF
            )
        })
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_commit_limit_never_renders_as_zero_capacity() {
        let m = MemStats {
            phys_total: 4 << 30,
            phys_avail: 1 << 30,
            ..MemStats::default()
        };
        let text = memory_capacity(&m);
        assert!(text.contains("available") && !text.contains("commit"));
        assert!(memory_capacity(&MemStats::default()).contains("unavailable"));
        if cfg!(target_os = "macos") {
            assert_eq!(memory_detail(4 << 20, 0), "4.0 MB footprint/RSS");
        }
    }

    #[test]
    fn bytes_use_three_significant_digits_including_tb() {
        assert_eq!(bytes(0), "0 MB");
        assert_eq!(bytes(512 * 1024), "0.5 MB");
        assert_eq!(bytes(24 * 1024 * 1024), "24 MB");
        assert_eq!(bytes(5 * 1024 * 1024 + 300 * 1024), "5.3 MB");
        assert_eq!(bytes(7_850_000_000), "7.31 GB");
        assert_eq!(bytes(47_900_000_000), "44.6 GB");
        assert_eq!(bytes(494_731_272_192), "461 GB");
        assert_eq!(bytes(1_486_000_000_000), "1.35 TB");
        assert_eq!(bytes(15_000_000_000_000), "13.6 TB");
    }

    #[test]
    fn cpu_is_percent_of_machine() {
        assert_eq!(cpu_pct(1.6, 16), "10%");
        assert_eq!(cpu_pct(0.5, 16), "3.1%");
        assert_eq!(cpu_pct(0.0, 16), "0%");
        assert_eq!(cpu_pct(16.0, 16), "100%");
    }

    #[test]
    fn ages_and_spark_windows_are_compact() {
        assert_eq!(age(42), "42s");
        assert_eq!(age(30 * 3600 + 5 * 60), "1d 6h");
        assert_eq!(age(2 * 3600 + 30 * 60), "2h 30m");
        assert_eq!(spark_window(300, 0.5), "2.5 min");
        assert_eq!(spark_window(300, 1.0), "5 min");
        assert_eq!(spark_window(300, 2.0), "10 min");
        assert_eq!(spark_window(300, 5.0), "25 min");
    }

    #[test]
    fn contains_ci_and_thousands_work() {
        assert!(contains_ci("pwsh · diff.ps1", "DIFF"));
        assert!(!contains_ci("abc", "abcd"));
        assert!(contains_ci("anything", ""));
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(98_345_120), "98,345,120");
    }
}
