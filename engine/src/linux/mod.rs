//! Linux monitoring backend. Reads procfs and GPU driver counters. Never sends process signals.
use crate::model::MemStats;
use hogwatch_core::{Class, Role};
use std::fs;

pub(crate) mod gpu;
pub mod ntproc;
#[path = "../sys/sessions.rs"]
pub mod sessions;

pub const SYSTEM_NAME: &str = "Linux";

pub fn logical_cpus() -> u32 {
    // SAFETY: sysconf reads a documented scalar system property.
    let count = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    count.max(1) as u32
}

pub fn platform_role(p: &ntproc::RawProc, mut class: Class) -> Class {
    // Break the ownership chain at init, kernel threads and the user service manager.
    if p.pid == 1 || p.kernel_thread || p.name == "systemd" {
        class.role = Role::System;
        class.app_name = SYSTEM_NAME.into();
    }
    class
}

pub mod details {
    use super::ntproc::RawProc;
    use std::{fs, io::Read, sync::Arc};

    #[derive(Debug)]
    pub struct Details {
        pub exe_path: Option<Arc<str>>,
        pub cmdline: Option<Arc<str>>,
    }

    pub fn query(p: &RawProc) -> Details {
        let dir = format!("/proc/{}", p.pid);
        let exe_path = fs::read_link(format!("{dir}/exe"))
            .ok()
            .and_then(|path| path.to_str().map(Arc::from));
        let mut bytes = Vec::new();
        let cmdline = fs::File::open(format!("{dir}/cmdline"))
            .ok()
            .and_then(|file| file.take(64 * 1024).read_to_end(&mut bytes).ok())
            .filter(|&len| len > 0)
            .map(|_| Arc::from(command_line(&bytes)));
        if !p.still_current() {
            return Details {
                exe_path: None,
                cmdline: None,
            };
        }
        Details { exe_path, cmdline }
    }

    /// The kernel ends every argument with a NUL. A program that rewrote its title, such as a
    /// Chromium helper, leaves one string whose arguments are already joined with spaces.
    fn command_line(bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_end_matches('\0');
        let line = if text.contains('\0') {
            hogwatch_core::join_cmdline(text.split('\0'))
        } else {
            text.to_owned()
        };
        crate::fmt::sanitize_meta(&line, 65536)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use hogwatch_core::{AgentKind, Class, ProcFacts, Role, classify};

        fn read(image: &str, exe_path: &str, cmdline: &[u8]) -> Class {
            classify(&ProcFacts {
                pid: 2,
                parent_pid: 1,
                image,
                exe_path: Some(exe_path),
                cmdline: Some(&command_line(cmdline)),
                session_id: 1,
                system_root: None,
                windows: false,
            })
        }

        #[test]
        fn an_argument_with_spaces_stays_one_argument() {
            let claude = "/home/user/.local/bin/claude";
            let class = read("claude", claude, b"claude\0-p\0Explain --type=renderer\0");
            assert_eq!(class.role, Role::Agent(AgentKind::ClaudeCode));
            assert_eq!(class.agent_detail.as_deref(), Some("headless"));
        }

        #[test]
        fn electron_helpers_are_recognized_in_every_form_they_report() {
            let slack = "/usr/lib/slack/slack";
            for cmdline in [
                b"/usr/lib/slack/slack\0--type=renderer\0--lang=en\0".as_slice(),
                b"/proc/self/exe\0--type=renderer\0--lang=en\0",
                // Forked from the zygote, with a rewritten title and its padding.
                b"/usr/lib/slack/slack --type=renderer --lang=en\0\0\0\0",
            ] {
                let class = read("slack", slack, cmdline);
                assert_eq!(class.role, Role::Plain);
                assert_eq!(class.label, "slack \u{b7} renderer");
            }
        }

        #[test]
        fn a_long_program_name_in_a_folder_with_spaces_is_not_an_argument() {
            // The kernel cuts the image name to 15 bytes.
            let exe = "/opt/My Tools/solver-with-a-long-name";
            let alone = read("solver-with-a-l", exe, exe.as_bytes());
            let class = read(
                "solver-with-a-l",
                exe,
                format!("{exe}\0--quiet\0").as_bytes(),
            );
            assert_eq!((class.role, class.label), (alone.role, alone.label));
        }

        #[test]
        fn control_characters_never_reach_the_screen() {
            assert_eq!(
                command_line(b"tool\0one\ntwo\0\x1b[31mred\0"),
                r#"tool "onetwo" [31mred"#
            );
            assert_eq!(command_line(b"\0\0\0"), "");
        }
    }
}

pub fn mem_stats() -> MemStats {
    let mut m = MemStats::default();
    if let Ok(text) = fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            let mut fields = line.split_ascii_whitespace();
            let key = fields.next();
            let bytes = fields
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                .saturating_mul(1024);
            match key {
                Some("MemTotal:") => m.phys_total = bytes,
                Some("MemAvailable:") => m.phys_avail = bytes,
                Some("Committed_AS:") => m.commit_total = bytes,
                Some("CommitLimit:") => m.commit_limit = bytes,
                Some("Cached:") => m.system_cache = bytes,
                _ => {}
            }
        }
    }
    m
}

pub fn with_process_counts(
    mut m: MemStats,
    count: usize,
    threads: impl Iterator<Item = u32>,
    fds: impl Iterator<Item = u32>,
) -> MemStats {
    m.processes = count as u32;
    m.threads = threads.fold(0, u32::saturating_add);
    m.handles = fds.fold(0, u32::saturating_add);
    m
}

#[derive(Debug, Default, Clone, Copy)]
struct CpuTimes {
    busy: u64,
    total: u64,
}

impl CpuTimes {
    fn parse(line: &str) -> Option<Self> {
        // Guest time is already included in user/nice. Count iowait with idle.
        let mut total = 0u64;
        let mut busy = 0u64;
        for (i, field) in line.split_ascii_whitespace().skip(1).take(8).enumerate() {
            let ticks = field.parse::<u64>().ok()?;
            total = total.saturating_add(ticks);
            if !matches!(i, 3 | 4) {
                busy = busy.saturating_add(ticks);
            }
        }
        (total != 0).then_some(Self { busy, total })
    }

    fn since(self, old: Self) -> f32 {
        let elapsed = self.total.saturating_sub(old.total).max(1);
        (self.busy.saturating_sub(old.busy) as f32 / elapsed as f32).min(1.0)
    }
}

#[derive(Debug, Default)]
pub struct CpuTotal(Option<CpuTimes>);

impl CpuTotal {
    pub fn sample(&mut self) -> f32 {
        let now = fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| CpuTimes::parse(s.lines().next()?));
        let Some(now) = now else { return 0.0 };
        self.0.replace(now).map_or(0.0, |prev| now.since(prev))
    }
}

#[test]
fn cpu_excludes_guest_double_counting_and_handles_counter_reset() {
    let t = CpuTimes::parse("cpu 10 10 20 45 5 5 5 0 7 8").unwrap();
    assert_eq!(t.since(CpuTimes::default()), 0.5);
    assert_eq!(CpuTimes::default().since(t), 0.0);
}
