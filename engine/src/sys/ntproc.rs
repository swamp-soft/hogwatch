//! One-syscall process snapshot via `NtQuerySystemInformation(SystemProcessInformation)`.
//!
//! Why this and not Toolhelp / `sysinfo`: a single kernel call returns every process (including
//! protected and other-user ones we can never open) with CPU times, memory counters, handle/thread counts
//! and I/O counters. No per-process handle is opened per tick, so the cost is one copy of a ~1 MB buffer.
//!
//! Safety contract: the kernel fills `buf` with a chain of `SystemProcessInformation` records linked by
//! `next_entry_offset` (0 terminates). Records are 8-byte aligned because the buffer is a `Vec<u64>`.
//! Every offset is bounds-checked against the bytes the kernel reported before it is dereferenced, and
//! `ImageName.Buffer` is only read when it points inside the same buffer.

use std::sync::Arc;

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};

use super::{UnicodeString, utf16_within};
use windows::Win32::System::Threading::GetActiveProcessorCount;

const SYSTEM_PROCESS_INFORMATION_CLASS: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(5);
const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS: SYSTEM_INFORMATION_CLASS =
    SYSTEM_INFORMATION_CLASS(8);
const SYSTEM_PROCESS_ID_INFORMATION_CLASS: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(88);
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32 as i32;

/// x64 layout of `SYSTEM_PROCESS_ID_INFORMATION` (class 88), 24 bytes.
#[repr(C)]
struct SystemProcessIdInformation {
    process_id: usize,
    image_name_len: u16,
    image_name_max_len: u16,
    image_name_buf: *mut u16,
}
const _: () = assert!(std::mem::size_of::<SystemProcessIdInformation>() == 24);

/// Query a process's executable path without opening a process handle, via
/// `NtQuerySystemInformation(SystemProcessIdInformation)`. Used as a fallback when `OpenProcess`
/// fails (e.g. a process with a restrictive self-DACL), and translated from `\Device\HarddiskVolumeN\`
/// to its Win32 drive letter using `dos_map`.
pub fn image_path_by_pid(pid: u32, dos_map: &[(String, char)]) -> Option<Arc<str>> {
    if pid <= 4 {
        return None;
    }
    let mut buf = vec![0u16; 512];
    for _ in 0..2 {
        let cap_bytes = (buf.len() * 2).min(u16::MAX as usize - 2) as u16;
        let mut info = SystemProcessIdInformation {
            process_id: pid as usize,
            image_name_len: 0,
            image_name_max_len: cap_bytes,
            image_name_buf: buf.as_mut_ptr(),
        };
        let mut ret = 0u32;
        // SAFETY: `info` matches x64 `SYSTEM_PROCESS_ID_INFORMATION` (24 bytes), and `image_name_buf`
        // points to `buf` with capacity >= `image_name_max_len` bytes.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_ID_INFORMATION_CLASS,
                (&raw mut info).cast(),
                std::mem::size_of::<SystemProcessIdInformation>() as u32,
                &mut ret,
            )
        };
        if status.is_ok() {
            let units = (info.image_name_len as usize / 2).min(buf.len());
            if units == 0 {
                return None;
            }
            let nt_path = String::from_utf16_lossy(&buf[..units]);
            return Some(Arc::from(translate_nt_device_path(&nt_path, dos_map)));
        }
        if status.0 == STATUS_INFO_LENGTH_MISMATCH && info.image_name_max_len > cap_bytes {
            let need_u16 = (info.image_name_max_len as usize).div_ceil(2).min(32_767);
            buf.resize(need_u16, 0);
            continue;
        }
        return None;
    }
    None
}

/// Windows can return a bare accounting label instead of an executable path
/// for these two kernel processes. Match the entire lookup result and the
/// corresponding snapshot entry. A path with the same basename is still a path.
pub(crate) fn is_kernel_image_label(
    parent_pid: u32,
    session_id: u32,
    image: &str,
    lookup: &str,
) -> bool {
    matches!(
        (parent_pid, session_id, image, lookup),
        (4, 0, "Registry", "Registry") | (4, 0, "Memory Compression", "MemCompression")
    )
}

fn translate_nt_device_path(nt_path: &str, dos_map: &[(String, char)]) -> String {
    for (dev, drive) in dos_map {
        if nt_path.len() > dev.len()
            && nt_path.is_char_boundary(dev.len())
            && nt_path[..dev.len()].eq_ignore_ascii_case(dev)
            && nt_path.as_bytes()[dev.len()] == b'\\'
        {
            return format!("{drive}:{}", &nt_path[dev.len()..]);
        }
    }
    nt_path.to_string()
}

/// x64 layout of SYSTEM_PROCESS_INFORMATION (phnt / ntexapi.h), 0x100 bytes.
#[repr(C)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

const _: () = {
    assert!(std::mem::size_of::<SystemProcessInformation>() == 0x100);
    assert!(std::mem::offset_of!(SystemProcessInformation, image_name) == 0x38);
    assert!(std::mem::offset_of!(SystemProcessInformation, unique_process_id) == 0x50);
    assert!(std::mem::offset_of!(SystemProcessInformation, working_set_size) == 0x90);
    assert!(std::mem::offset_of!(SystemProcessInformation, pagefile_usage) == 0xB8);
};

/// One process as seen in a snapshot. `name` borrows the snapshot buffer.
#[derive(Debug, Clone, Copy)]
pub struct RawProc<'a> {
    pub pid: u32,
    pub ppid: u32,
    /// FILETIME (100 ns since 1601) of creation. Together with `pid` it identifies a process lifetime.
    pub create_time: i64,
    /// User + kernel CPU time, 100 ns units.
    pub cpu_time_100ns: u64,
    pub working_set: u64,
    pub private_working_set: u64,
    /// Private committed bytes ("Commit size" in Task Manager).
    pub private_bytes: u64,
    pub handles: u32,
    pub threads: u32,
    pub session_id: u32,
    pub io_available: bool,
    pub handles_available: bool,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub name_utf16: &'a [u16],
}

/// Reusable snapshot buffer. Grows to fit and never shrinks, so steady-state ticks do not allocate.
#[derive(Debug, Default)]
pub struct Snapshotter {
    buf: Vec<u64>,
    len_bytes: usize,
}

impl Snapshotter {
    /// Take a fresh snapshot. On success `iter()` walks it.
    pub fn refresh(&mut self) -> windows::core::Result<()> {
        // 128 MiB is ~100x a busy desktop (1.4 MB for 620 processes / 12k threads); beyond it, give up.
        const MAX_BYTES: usize = 128 << 20;
        // A failed refresh must never leave a stale or half-written buffer walkable.
        self.len_bytes = 0;
        if self.buf.is_empty() {
            self.buf.resize(256 * 1024 / 8, 0);
        }
        for _ in 0..8 {
            let cap_bytes = (self.buf.len() * 8) as u32;
            let mut needed = 0u32;
            // SAFETY: the buffer is valid for `cap_bytes` writable bytes and outlives the call.
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION_CLASS,
                    self.buf.as_mut_ptr().cast(),
                    cap_bytes,
                    &mut needed,
                )
            };
            if status.0 == STATUS_INFO_LENGTH_MISMATCH || status.0 == STATUS_BUFFER_TOO_SMALL {
                // Processes may appear between calls: add 25% headroom.
                let want = (needed as usize).max(cap_bytes as usize * 2);
                let want = (want + want / 4).min(MAX_BYTES);
                if want <= cap_bytes as usize {
                    break; // already at the cap
                }
                self.buf.resize(want.div_ceil(8), 0);
                continue;
            }
            status.ok()?;
            self.len_bytes = (needed as usize).min(cap_bytes as usize);
            return Ok(());
        }
        Err(windows::core::Error::from(
            windows::Win32::Foundation::E_OUTOFMEMORY,
        ))
    }

    pub fn iter(&self) -> SnapshotIter<'_> {
        SnapshotIter {
            snap: self,
            offset: Some(0),
        }
    }
}

#[derive(Debug)]
pub struct SnapshotIter<'a> {
    snap: &'a Snapshotter,
    offset: Option<usize>,
}

impl<'a> Iterator for SnapshotIter<'a> {
    type Item = RawProc<'a>;

    fn next(&mut self) -> Option<RawProc<'a>> {
        let off = self.offset?;
        let total = self.snap.len_bytes.min(self.snap.buf.len() * 8);
        let fits = off
            .checked_add(std::mem::size_of::<SystemProcessInformation>())
            .is_some_and(|end| end <= total);
        if !fits || !off.is_multiple_of(8) {
            self.offset = None;
            return None;
        }
        let base = self.snap.buf.as_ptr().cast::<u8>();
        // SAFETY: `off` is 8-aligned and a full record fits inside the bytes the kernel wrote (checked above).
        let rec = unsafe { &*base.add(off).cast::<SystemProcessInformation>() };
        // A link cannot overlap this fixed header. The next call checks alignment and bounds.
        let next = rec.next_entry_offset as usize;
        self.offset = off
            .checked_add(next)
            .filter(|_| next >= std::mem::size_of::<SystemProcessInformation>());
        let name_utf16: &[u16] = utf16_within(
            &self.snap.buf,
            total,
            rec.image_name.buffer as usize,
            rec.image_name.length as usize,
        )
        .unwrap_or(&[]);

        Some(RawProc {
            pid: rec.unique_process_id as u32,
            ppid: rec.inherited_from_unique_process_id as u32,
            create_time: rec.create_time,
            cpu_time_100ns: rec.user_time.max(0) as u64 + rec.kernel_time.max(0) as u64,
            working_set: rec.working_set_size as u64,
            private_working_set: rec.working_set_private_size.max(0) as u64,
            private_bytes: rec.pagefile_usage as u64,
            handles: rec.handle_count,
            threads: rec.number_of_threads,
            session_id: rec.session_id,
            io_available: true,
            handles_available: true,
            io_read_bytes: rec.read_transfer_count.max(0) as u64,
            io_write_bytes: rec.write_transfer_count.max(0) as u64,
            name_utf16,
        })
    }
}

/// Per-logical-CPU busy times (`SystemProcessorPerformanceInformation`). Covers processor group 0
/// (up to 64 logical CPUs).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct ProcessorPerf {
    idle_time: i64,
    kernel_time: i64, // includes idle
    user_time: i64,
    dpc_time: i64,
    interrupt_time: i64,
    interrupt_count: u32,
}
const _: () = assert!(std::mem::size_of::<ProcessorPerf>() == 0x30);

#[derive(Debug, Default)]
pub struct CoreSampler {
    prev: Vec<ProcessorPerf>,
    cur: Vec<ProcessorPerf>,
}

impl CoreSampler {
    /// Returns busy fraction per logical CPU since the previous call (empty on the first call).
    pub fn sample(&mut self, out: &mut Vec<f32>) {
        out.clear();
        // SAFETY: plain FFI call. Group 0 is what SystemProcessorPerformanceInformation reports.
        let n = (unsafe { GetActiveProcessorCount(0) } as usize).clamp(1, 64);
        self.cur.resize(n, ProcessorPerf::default());
        let mut ret = 0u32;
        // SAFETY: `cur` holds `n` records of the exact kernel layout; the length passed matches.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
                self.cur.as_mut_ptr().cast(),
                (n * std::mem::size_of::<ProcessorPerf>()) as u32,
                &mut ret,
            )
        };
        if status.is_err() {
            return;
        }
        let got = (ret as usize / std::mem::size_of::<ProcessorPerf>()).min(n);
        if self.prev.len() == got {
            for (c, p) in self.cur[..got].iter().zip(&self.prev) {
                let total = (c.kernel_time - p.kernel_time) + (c.user_time - p.user_time);
                let idle = c.idle_time - p.idle_time;
                let busy = if total > 0 {
                    (total - idle) as f32 / total as f32
                } else {
                    0.0
                };
                out.push(busy.clamp(0.0, 1.0));
            }
        }
        self.prev.clear();
        self.prev.extend_from_slice(&self.cur[..got]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_walk_stops_at_overlapping_misaligned_or_truncated_headers() {
        let mut snap = Snapshotter {
            buf: vec![0; 65],
            len_bytes: 520,
        };
        for offset in [8, 255, 257, 272, u32::MAX] {
            snap.buf[0] = u64::from(offset);
            assert_eq!(snap.iter().count(), 1);
        }
        snap.buf[0] = 256;
        assert_eq!(snap.iter().count(), 2);
        snap.len_bytes = 511;
        assert_eq!(snap.iter().count(), 1);
        snap.len_bytes = 255;
        assert_eq!(snap.iter().count(), 0);
    }

    #[test]
    fn snapshot_contains_this_process_with_its_real_parent_and_name() {
        let mut s = Snapshotter::default();
        s.refresh().expect("snapshot");
        let me = std::process::id();
        let rec = s.iter().find(|p| p.pid == me).expect("own pid present");
        let name = String::from_utf16_lossy(rec.name_utf16).to_ascii_lowercase();
        assert!(name.ends_with(".exe"), "image name {name}");
        assert!(rec.ppid != 0, "test runner has a parent");
        assert!(rec.threads >= 1);
        assert!(rec.working_set > 1 << 20, "working set {}", rec.working_set);
        assert!(rec.private_bytes > 0);
        assert!(rec.create_time > 0);
    }

    #[test]
    fn snapshot_sees_system_processes_we_cannot_open() {
        let mut s = Snapshotter::default();
        s.refresh().expect("snapshot");
        let names: Vec<String> = s
            .iter()
            .map(|p| String::from_utf16_lossy(p.name_utf16))
            .collect();
        assert!(s.iter().any(|p| p.pid == 4), "System (pid 4) present");
        assert!(names.iter().any(|n| n.eq_ignore_ascii_case("csrss.exe")));
        assert!(names.len() > 50, "only {} processes", names.len());
    }

    #[test]
    #[ignore = "timing-sensitive busy-loop test; run on demand"]
    fn cpu_time_of_a_busy_thread_increases_between_snapshots() {
        let mut s = Snapshotter::default();
        s.refresh().unwrap();
        let me = std::process::id();
        let t0 = s.iter().find(|p| p.pid == me).unwrap().cpu_time_100ns;
        let start = std::time::Instant::now();
        let mut x = 0u64;
        while start.elapsed().as_millis() < 120 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
        }
        std::hint::black_box(x);
        s.refresh().unwrap();
        let t1 = s.iter().find(|p| p.pid == me).unwrap().cpu_time_100ns;
        // 120 ms of spinning is >= 60 ms of CPU even with a coarse 15.6 ms clock tick.
        assert!(t1 - t0 >= 600_000, "cpu delta {} x100ns", t1 - t0);
    }

    #[test]
    fn grows_buffer_when_initial_capacity_is_too_small() {
        let mut s = Snapshotter {
            buf: vec![0; 8],
            len_bytes: 0,
        };
        s.refresh().expect("grows and succeeds");
        assert!(s.iter().count() > 50);
    }

    #[test]
    fn core_sampler_reports_one_value_per_logical_cpu_after_two_samples() {
        let mut c = CoreSampler::default();
        let mut out = Vec::new();
        c.sample(&mut out);
        assert!(out.is_empty());
        std::thread::sleep(std::time::Duration::from_millis(50));
        c.sample(&mut out);
        let n = std::thread::available_parallelism().unwrap().get().min(64);
        assert_eq!(out.len(), n);
        assert!(out.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn kernel_accounting_labels_require_exact_snapshot_and_lookup_pairs() {
        for (image, label) in [
            ("Registry", "Registry"),
            ("Memory Compression", "MemCompression"),
        ] {
            assert!(is_kernel_image_label(4, 0, image, label));
            for (parent, session, name) in [(44, 0, image), (4, 1, image), (4, 0, "Other")] {
                assert!(!is_kernel_image_label(parent, session, name, label));
            }
            for lookup in [
                format!(r"C:\Apps\{label}"),
                format!(r"\Device\Volume\{label}"),
                format!("{label}.exe"),
                format!("{label} "),
            ] {
                assert!(!is_kernel_image_label(4, 0, image, &lookup));
            }
        }
        assert!(!is_kernel_image_label(4, 0, "Registry", "MemCompression"));
        assert!(!is_kernel_image_label(4, 0, "Registry.exe", "Registry"));
    }

    #[test]
    fn image_path_by_pid_resolves_own_exe_without_handle() {
        let map = crate::sys::dos_device_map();
        let path = image_path_by_pid(std::process::id(), &map).expect("own image path");
        assert!(
            path.len() >= 4 && path.as_bytes()[1] == b':',
            "expected translated drive path, got {path}"
        );
        assert!(path.to_ascii_lowercase().ends_with(".exe"), "{path}");
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// `cargo test --release -p hogwatch-engine snapshot_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "timing measurement, run on demand"]
    fn snapshot_cost() {
        let mut s = Snapshotter::default();
        s.refresh().unwrap();
        let mut times = Vec::new();
        for _ in 0..40 {
            let t = std::time::Instant::now();
            s.refresh().unwrap();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        let procs = s.iter().count();
        let threads: u32 = s.iter().map(|p| p.threads).sum();
        let t = std::time::Instant::now();
        let mut n = 0;
        for _ in 0..40 {
            n += s.iter().filter(|p| p.cpu_time_100ns > 0).count();
        }
        let walk = t.elapsed().as_secs_f64() * 1000.0 / 40.0;
        println!(
            "procs {procs} threads {threads} bytes {}  syscall ms: min {:.2} p50 {:.2} max {:.2}  walk ms {:.3} ({n})",
            s.len_bytes,
            times[0],
            times[times.len() / 2],
            times[times.len() - 1],
            walk
        );
    }
}
