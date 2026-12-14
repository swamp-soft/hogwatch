//! Linux process records in the same time and byte units used by the shared sampler.
use super::CpuTimes;
use std::{fs, io, os::fd::AsRawFd, path::Path};

const TICKS_PER_SECOND: u64 = 10_000_000;
const FILETIME_EPOCH: u64 = 11_644_473_600;

#[derive(Default, Debug)]
pub struct CoreSampler(Vec<CpuTimes>);

impl CoreSampler {
    pub fn sample(&mut self, out: &mut Vec<f32>) {
        out.clear();
        let Ok(text) = fs::read_to_string("/proc/stat") else {
            return;
        };
        let now: Vec<_> = text
            .lines()
            .skip(1)
            .take_while(|line| line.starts_with("cpu"))
            .filter_map(CpuTimes::parse)
            .collect();
        if now.len() == self.0.len() {
            out.extend(now.iter().zip(&self.0).map(|(n, p)| n.since(*p)));
        }
        self.0 = now;
    }
}

#[derive(Debug, Default)]
pub struct RawProc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub create_time: i64,
    pub cpu_time_100ns: u64,
    pub session_id: u32,
    pub threads: u32,
    pub working_set: u64,
    pub private_working_set: u64,
    pub private_bytes: u64,
    pub handles: u32,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub io_available: bool,
    pub handles_available: bool,
    pub kernel_thread: bool,
    start_ticks: u64,
}

fn parse_stat(text: &str, boot: u64, hz: u64) -> Option<RawProc> {
    // comm can contain spaces, newlines and ')' characters. All later fields are numeric
    // except state. Index 0 below is proc_pid_stat(5) field 3.
    let (pid, tail) = text.split_once(" (")?;
    let (name, rest) = tail.rsplit_once(')')?;
    let mut values = rest.split_ascii_whitespace();
    let fields: [Option<&str>; 20] = std::array::from_fn(|_| values.next());
    let number = |i: usize| fields[i]?.parse::<u64>().ok();
    let ticks = number(11)?.checked_add(number(12)?)?;
    let start_ticks = number(19)?;
    let units =
        |n: u64| u64::try_from(u128::from(n) * u128::from(TICKS_PER_SECOND) / u128::from(hz)).ok();
    let epoch = boot
        .checked_add(FILETIME_EPOCH)?
        .checked_mul(TICKS_PER_SECOND)?;
    Some(RawProc {
        pid: pid.parse().ok()?,
        ppid: number(1)?.try_into().ok()?,
        session_id: number(3)?.try_into().ok()?,
        name: crate::fmt::sanitize_meta(name, 256),
        kernel_thread: number(6)? & 0x0020_0000 != 0,
        threads: number(17)?.try_into().ok()?,
        create_time: epoch.checked_add(units(start_ticks)?)?.try_into().ok()?,
        cpu_time_100ns: units(ticks)?,
        start_ticks,
        ..Default::default()
    })
}

impl RawProc {
    pub(super) fn still_current(&self) -> bool {
        fs::read(format!("/proc/{}/stat", self.pid))
            .ok()
            .and_then(|data| parse_stat(&String::from_utf8_lossy(&data), 0, 100))
            .is_some_and(|next| next.pid == self.pid && next.start_ticks == self.start_ticks)
    }

    fn read(path: &Path, boot: u64, hz: u64) -> Option<Self> {
        // Pin this procfs directory for the whole record. If the process exits between
        // reads, remaining lookups fail rather than reading a replacement PID's counters.
        let dir = fs::File::open(path).ok()?;
        let path = std::path::PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let data = fs::read(path.join("stat")).ok()?;
        let mut p = parse_stat(&String::from_utf8_lossy(&data), boot, hz)?;
        let status = fs::read(path.join("status")).ok()?;
        let mut swap = 0;
        for line in String::from_utf8_lossy(&status).lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let field = match key {
                "VmRSS" => &mut p.working_set,
                "RssAnon" => &mut p.private_working_set,
                "VmSwap" => &mut swap,
                _ => continue,
            };
            *field = value
                .split_ascii_whitespace()
                .next()?
                .parse::<u64>()
                .ok()?
                .saturating_mul(1024);
        }
        p.private_bytes = p.private_working_set.saturating_add(swap);
        if let Ok(text) = fs::read_to_string(path.join("io")) {
            let counter = |key| {
                text.lines()
                    .find_map(|line| line.strip_prefix(key)?.trim().parse::<u64>().ok())
            };
            if let (Some(r), Some(w)) = (counter("rchar:"), counter("wchar:")) {
                p.io_read_bytes = r;
                p.io_write_bytes = w;
                p.io_available = true;
            }
        }
        if let Ok(entries) = fs::read_dir(path.join("fd")) {
            p.handles = entries.flatten().count() as u32;
            p.handles_available = true;
        }
        Some(p)
    }
}

#[derive(Debug)]
pub struct Snapshotter {
    rows: Vec<RawProc>,
    hz: u64,
    boot: Option<u64>,
}

impl Default for Snapshotter {
    fn default() -> Self {
        // SAFETY: sysconf takes a constant selector and no pointers.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        Self {
            rows: Vec::new(),
            hz: hz.try_into().unwrap_or(0),
            boot: None,
        }
    }
}

impl Snapshotter {
    pub fn refresh(&mut self) -> io::Result<()> {
        self.rows.clear();
        if self.boot.is_none() {
            self.boot = fs::read_to_string("/proc/stat")?
                .lines()
                .find_map(|s| s.strip_prefix("btime ")?.parse().ok());
        }
        let boot = self
            .boot
            .filter(|_| self.hz > 0)
            .ok_or_else(|| io::Error::other("Missing Linux clock data"))?;
        for dir in fs::read_dir("/proc")?.flatten() {
            if dir
                .file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
                && let Some(row) = RawProc::read(&dir.path(), boot, self.hz)
            {
                self.rows.push(row);
            }
        }
        Ok(())
    }

    pub fn iter(&self) -> std::slice::Iter<'_, RawProc> {
        self.rows.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comm_delimiters_do_not_shift_fields() {
        let row = parse_stat(
            "42 (a ) b) S 11 2 7 0 0 0 0 0 0 0 100 50 0 0 20 0 3 0 1234",
            10,
            100,
        )
        .unwrap();
        assert_eq!(row.name, "a ) b");
        assert_eq!((row.pid, row.ppid, row.threads), (42, 11, 3));
        assert_eq!(row.cpu_time_100ns, 15_000_000);
        assert_eq!(
            row.create_time as u64,
            (FILETIME_EPOCH + 10) * TICKS_PER_SECOND + 123_400_000
        );
        assert!(parse_stat("42 (partial) S 1", 10, 100).is_none());
    }

    #[test]
    fn procfs_reads_this_process_and_checks_its_start_time() {
        let mut snap = Snapshotter::default();
        snap.refresh().unwrap();
        let me = snap
            .rows
            .iter_mut()
            .find(|p| p.pid == std::process::id())
            .unwrap();
        assert!(me.still_current() && me.threads > 0 && me.working_set > 0);
        me.start_ticks += 1;
        assert!(!me.still_current());
    }
}
