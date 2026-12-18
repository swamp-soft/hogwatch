//! Windows memory detail from documented, unprivileged sources:
//!
//! - PDH, with English counter paths so localized systems work, for the standby and modified lists,
//!   the system cache working set, driver memory, and every rate: paging, cache, lazy writes and
//!   logical file I/O. PDH computes each rate between two collections of the same query.
//! - `GetPerformanceInfo` (through [`MemStats`]) for the pools and the commit charge.
//! - `NtQuerySystemInformation(SystemPageFileInformation)` for each pagefile's size, use and peak.
//!   The record carries a path; only the drive letter is kept.
//! - DXGI for adapter names and memory sizes, and the PDH `GPU Adapter Memory` set for what every
//!   process together has in use on each adapter.
//!
//! The compression store is the working set of the kernel's `Memory Compression` process, which
//! the sampler's process snapshot already holds ([`compressed_bytes`]).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
use windows::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW,
};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::core::{PCWSTR, w};

use super::{Detail, GpuMemory, Rates, Swap};
use crate::model::MemStats;
use crate::sys::gpu::{adapters, description, for_each_item, parse_luid};
use crate::sys::ntproc::Snapshotter;
use crate::sys::{UnicodeString, utf16_within};

const PDH_FMT_NOCAP100: u32 = 0x0000_8000;
const PDH_CSTATUS_VALID_DATA: u32 = 0;
const PDH_CSTATUS_NEW_DATA: u32 = 1;

/// An open PDH query, closed on drop. Not `Send`: PDH handles belong to the creating thread.
#[derive(Debug)]
struct Query(PDH_HQUERY);

impl Query {
    fn open() -> Option<Self> {
        let mut handle = PDH_HQUERY::default();
        // SAFETY: a null data source selects live data; the out-pointer is a live local.
        (unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) } == 0).then_some(Self(handle))
    }

    /// Add a counter by its English path. `None` when this system lacks it.
    fn add(&self, path: PCWSTR) -> Option<PDH_HCOUNTER> {
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: the query is open; `path` is a NUL-terminated static string; the out-pointer is
        // a live local. The counter is owned by the query and freed with it.
        (unsafe { PdhAddEnglishCounterW(self.0, path, 0, &mut counter) } == 0).then_some(counter)
    }

    /// Take one collection. Rate counters need two.
    fn collect(&self) -> bool {
        // SAFETY: the query handle is open and owned by `self`.
        unsafe { PdhCollectQueryData(self.0) == 0 }
    }

    /// The formatted value of a single-instance counter of this query from the last collection,
    /// or `None` when PDH has no valid value yet (a rate before its second collection) or the
    /// value is not a finite, non-negative number. Borrowing the query keeps its counters alive.
    fn value(&self, counter: PDH_HCOUNTER) -> Option<f64> {
        let mut v = PDH_FMT_COUNTERVALUE::default();
        let fmt = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
        // SAFETY: the counter was added to this live query; `v` is a live, correctly sized
        // out-struct.
        if unsafe { PdhGetFormattedCounterValue(counter, fmt, None, &mut v) } != 0 {
            return None;
        }
        if v.CStatus != PDH_CSTATUS_VALID_DATA && v.CStatus != PDH_CSTATUS_NEW_DATA {
            return None;
        }
        // SAFETY: PDH_FMT_DOUBLE was requested, so the double member is the one PDH wrote.
        let x = unsafe { v.Anonymous.doubleValue };
        (x.is_finite() && x >= 0.).then_some(x)
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: closes the query this value opened; its counters are freed with it.
        unsafe { PdhCloseQuery(self.0) };
    }
}

/// Where a counter's value goes.
#[derive(Clone, Copy, Debug)]
enum Sink {
    /// Added into a `cache` part, in bytes.
    Cache(&'static str),
    /// Added into a `kernel` part, in bytes.
    Kernel(&'static str),
    /// A rate. The function receives the value and the page size.
    Rate(fn(&mut Rates, f64, f64)),
}

/// Counters this collector asks PDH for, by English path.
const COUNTERS: &[(PCWSTR, Sink)] = &[
    (
        w!("\\Memory\\Standby Cache Reserve Bytes"),
        Sink::Cache("standby"),
    ),
    (
        w!("\\Memory\\Standby Cache Normal Priority Bytes"),
        Sink::Cache("standby"),
    ),
    (
        w!("\\Memory\\Standby Cache Core Bytes"),
        Sink::Cache("standby"),
    ),
    (
        w!("\\Memory\\Modified Page List Bytes"),
        Sink::Cache("modified"),
    ),
    (
        w!("\\Memory\\Cache Bytes"),
        Sink::Cache("system_working_set"),
    ),
    (
        w!("\\Memory\\System Driver Total Bytes"),
        Sink::Kernel("drivers"),
    ),
    (
        w!("\\Memory\\Page Faults/sec"),
        Sink::Rate(|r, v, _| r.faults = Some(v)),
    ),
    // Page Reads/sec counts the disk reads that resolve hard faults: on Windows the hard-fault
    // rate and the paging read operations are the same counter.
    (
        w!("\\Memory\\Page Reads/sec"),
        Sink::Rate(|r, v, _| {
            r.hard_faults = Some(v);
            r.page_in_ops = Some(v);
        }),
    ),
    (
        w!("\\Memory\\Pages Input/sec"),
        Sink::Rate(|r, v, page| r.page_in_bytes = Some(v * page)),
    ),
    (
        w!("\\Memory\\Page Writes/sec"),
        Sink::Rate(|r, v, _| r.page_out_ops = Some(v)),
    ),
    (
        w!("\\Memory\\Pages Output/sec"),
        Sink::Rate(|r, v, page| r.page_out_bytes = Some(v * page)),
    ),
    (
        w!("\\Memory\\Cache Faults/sec"),
        Sink::Rate(|r, v, _| r.cache_faults = Some(v)),
    ),
    (
        w!("\\Cache\\Copy Read Hits %"),
        Sink::Rate(|r, v, _| r.cache_hit_ratio = Some((v / 100.).clamp(0., 1.))),
    ),
    (
        w!("\\Cache\\Lazy Write Pages/sec"),
        Sink::Rate(|r, v, page| r.writeback_bytes = Some(v * page)),
    ),
    (
        w!("\\System\\File Read Bytes/sec"),
        Sink::Rate(|r, v, _| r.file_read_bytes = Some(v)),
    ),
    (
        w!("\\System\\File Write Bytes/sec"),
        Sink::Rate(|r, v, _| r.file_write_bytes = Some(v)),
    ),
    (
        w!("\\System\\File Read Operations/sec"),
        Sink::Rate(|r, v, _| r.file_read_ops = Some(v)),
    ),
    (
        w!("\\System\\File Write Operations/sec"),
        Sink::Rate(|r, v, _| r.file_write_ops = Some(v)),
    ),
];

/// One adapter as DXGI describes it.
#[derive(Debug, Clone)]
struct Adapter {
    luid: u64,
    name: String,
    dedicated: u64,
    shared: u64,
}

/// Adapters change only on hot-plug or a driver update; re-enumerate at most this often.
const ADAPTER_REFRESH: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(super) struct Collector {
    query: Option<Query>,
    counters: Vec<(PDH_HCOUNTER, Sink)>,
    gpu_dedicated: Option<PDH_HCOUNTER>,
    gpu_shared: Option<PDH_HCOUNTER>,
    adapters: Vec<Adapter>,
    adapters_at: Instant,
    page: u64,
    pdh_buf: Vec<u64>,
    name_buf: String,
    pagefile_buf: Vec<u64>,
}

impl Collector {
    pub(super) fn new() -> Self {
        let query = Query::open();
        let (counters, gpu_dedicated, gpu_shared) = match &query {
            Some(q) => (
                COUNTERS
                    .iter()
                    .filter_map(|&(path, sink)| Some((q.add(path)?, sink)))
                    .collect(),
                q.add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage")),
                q.add(w!("\\GPU Adapter Memory(*)\\Shared Usage")),
            ),
            None => (Vec::new(), None, None),
        };
        // No priming collection here: the first `collect` primes the rate counters and reports
        // sizes only, as on Linux and macOS, so no rate over a near-zero interval reaches history.
        Self {
            query,
            counters,
            gpu_dedicated,
            gpu_shared,
            adapters: enumerate_adapters(),
            adapters_at: Instant::now(),
            page: page_size(),
            pdh_buf: Vec::new(),
            name_buf: String::with_capacity(96),
            pagefile_buf: Vec::new(),
        }
    }

    pub(super) fn collect(&mut self, mem: &MemStats) -> Detail {
        let mut d = Detail::default();
        let mut gpu_used: BTreeMap<u64, (Option<u64>, Option<u64>)> = BTreeMap::new();
        if let Some(q) = &self.query
            && q.collect()
        {
            let page = self.page as f64;
            for &(counter, sink) in &self.counters {
                let Some(v) = q.value(counter) else {
                    continue;
                };
                match sink {
                    Sink::Cache(key) => add(&mut d.cache, key, v as u64),
                    Sink::Kernel(key) => add(&mut d.kernel, key, v as u64),
                    Sink::Rate(set) => set(&mut d.rates, v, page),
                }
            }
            for (counter, shared) in [(self.gpu_dedicated, false), (self.gpu_shared, true)] {
                let Some(counter) = counter else {
                    continue;
                };
                for_each_item(
                    counter,
                    PDH_FMT_LARGE,
                    &mut self.pdh_buf,
                    &mut self.name_buf,
                    |name, v| {
                        if let Some(luid) = parse_luid(name)
                            && v.is_finite()
                            && v >= 0.
                        {
                            let e = gpu_used.entry(luid).or_default();
                            let slot = if shared { &mut e.1 } else { &mut e.0 };
                            // Adapters with several physical parts report one instance each.
                            *slot = Some(slot.unwrap_or(0).saturating_add(v as u64));
                        }
                    },
                );
            }
        }
        // Task Manager's "Cached" is the standby list plus the modified list.
        let cached = ["standby", "modified"]
            .iter()
            .filter_map(|k| d.cache.get(k))
            .fold(None, |a: Option<u64>, &b| {
                Some(a.unwrap_or(0).saturating_add(b))
            });
        if let Some(c) = cached {
            d.cache.insert("cached", c);
        }
        if mem.kernel_paged > 0 {
            d.kernel.insert("paged_pool", mem.kernel_paged);
        }
        if mem.kernel_nonpaged > 0 {
            d.kernel.insert("nonpaged_pool", mem.kernel_nonpaged);
        }
        d.swap = self.pagefiles();
        d.gpus = self.gpus(&gpu_used);
        d
    }

    fn pagefiles(&mut self) -> Vec<Swap> {
        const SYSTEM_PAGE_FILE_INFORMATION: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(18);
        const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
        const MAX_BYTES: usize = 64 << 10;
        if self.pagefile_buf.is_empty() {
            self.pagefile_buf.resize(4096 / 8, 0);
        }
        for _ in 0..4 {
            let cap = self.pagefile_buf.len() * 8;
            let mut needed = 0u32;
            // SAFETY: the buffer is valid for `cap` writable bytes, 8-aligned, and outlives the call.
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PAGE_FILE_INFORMATION,
                    self.pagefile_buf.as_mut_ptr().cast(),
                    cap as u32,
                    &mut needed,
                )
            };
            if status.0 == STATUS_INFO_LENGTH_MISMATCH {
                if needed as usize > MAX_BYTES || cap >= MAX_BYTES {
                    return Vec::new();
                }
                let want = (needed as usize).max(cap * 2).min(MAX_BYTES);
                self.pagefile_buf.resize(want.div_ceil(8), 0);
                continue;
            }
            if status.0 < 0 {
                return Vec::new();
            }
            let valid = if needed == 0 {
                0
            } else {
                (needed as usize).min(cap)
            };
            return parse_pagefiles(&self.pagefile_buf, valid, self.page);
        }
        Vec::new()
    }

    fn gpus(&mut self, used: &BTreeMap<u64, (Option<u64>, Option<u64>)>) -> Vec<GpuMemory> {
        // Re-enumerate when the counters name an adapter DXGI did not list (hot-plug, driver
        // update) or stop naming one it did (an unplugged external GPU).
        let unknown = used
            .keys()
            .any(|l| self.adapters.iter().all(|a| a.luid != *l));
        let gone = !used.is_empty() && self.adapters.iter().any(|a| !used.contains_key(&a.luid));
        if (unknown || gone) && self.adapters_at.elapsed() >= ADAPTER_REFRESH {
            self.adapters = enumerate_adapters();
            self.adapters_at = Instant::now();
        }
        self.adapters
            .iter()
            .map(|a| {
                let (dedicated, shared) = used.get(&a.luid).copied().unwrap_or_default();
                GpuMemory {
                    name: a.name.clone(),
                    dedicated_used: dedicated,
                    dedicated_total: (a.dedicated > 0).then_some(a.dedicated),
                    shared_used: shared,
                    shared_total: (a.shared > 0).then_some(a.shared),
                }
            })
            .collect()
    }
}

fn add(map: &mut BTreeMap<&'static str, u64>, key: &'static str, v: u64) {
    let e = map.entry(key).or_insert(0);
    *e = e.saturating_add(v);
}

fn page_size() -> u64 {
    let mut info = SYSTEM_INFO::default();
    // SAFETY: `info` is a live, correctly sized out-struct.
    unsafe { GetSystemInfo(&mut info) };
    match info.dwPageSize {
        0 => 4096,
        n => u64::from(n),
    }
}

fn enumerate_adapters() -> Vec<Adapter> {
    adapters()
        .take(16)
        .map(|d| Adapter {
            luid: ((d.AdapterLuid.HighPart as u32 as u64) << 32) | u64::from(d.AdapterLuid.LowPart),
            name: crate::fmt::sanitize_meta(&description(&d), 96),
            dedicated: d.DedicatedVideoMemory as u64,
            shared: d.SharedSystemMemory as u64,
        })
        .collect()
}

/// x64 `SYSTEM_PAGEFILE_INFORMATION`. Sizes are in pages.
#[repr(C)]
struct PageFileRecord {
    next_entry_offset: u32,
    total_size: u32,
    total_in_use: u32,
    peak_usage: u32,
    name: UnicodeString,
}

const _: () = {
    assert!(size_of::<PageFileRecord>() == 32);
    assert!(std::mem::offset_of!(PageFileRecord, name) == 16);
};

/// At most this many pagefiles are reported. Windows allows 16.
const MAX_PAGEFILES: usize = 16;

/// Walk the kernel's pagefile records in the first `valid` bytes of `buf`. Every record must lie
/// inside those bytes, the chain must move forward and stay 8-aligned, and the name is used only
/// to find the drive letter.
fn parse_pagefiles(buf: &[u64], valid: usize, page: u64) -> Vec<Swap> {
    let valid = valid.min(buf.len() * 8);
    let base = buf.as_ptr().cast::<u8>();
    let mut out = Vec::new();
    let mut off = 0usize;
    while out.len() < MAX_PAGEFILES {
        let Some(end) = off.checked_add(size_of::<PageFileRecord>()) else {
            break;
        };
        if end > valid || !off.is_multiple_of(8) {
            break;
        }
        // SAFETY: [off, off + 32) lies inside the initialised bytes of `buf` and `off` is
        // 8-aligned in 8-aligned storage, so the read is in bounds and aligned. Every field is a
        // plain integer or pointer, so any bit pattern is a valid value.
        let rec = unsafe { &*base.add(off).cast::<PageFileRecord>() };
        let index = out.len() + 1;
        let label = utf16_within(
            buf,
            valid,
            rec.name.buffer as usize,
            usize::from(rec.name.length),
        )
        .and_then(drive_letter)
        .map_or_else(|| format!("pagefile {index}"), |d| format!("{d}:"));
        out.push(Swap {
            label,
            size: u64::from(rec.total_size).saturating_mul(page),
            used: u64::from(rec.total_in_use.min(rec.total_size)).saturating_mul(page),
            peak: Some(u64::from(rec.peak_usage).saturating_mul(page)),
        });
        match rec.next_entry_offset as usize {
            0 => break,
            next => match off.checked_add(next) {
                Some(n) if n > off => off = n,
                _ => break,
            },
        }
    }
    out
}

/// The drive letter of an NT path such as `\??\C:\pagefile.sys`. Nothing else of the path leaves.
fn drive_letter(path: &[u16]) -> Option<char> {
    let text = String::from_utf16_lossy(path);
    let rest = text.strip_prefix(r"\??\").unwrap_or(&text);
    let mut chars = rest.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    (chars.next() == Some(':')).then(|| letter.to_ascii_uppercase())
}

/// The compression store's size: the working set of the kernel-created `Memory Compression`
/// process. Only a process whose parent is System (PID 4) in session 0 counts, which a user
/// process cannot arrange, so a program that names itself the same is never mistaken for it.
pub(crate) fn compressed_bytes(snap: &Snapshotter) -> Option<u64> {
    const NAME: &[u16] = &[
        b'M' as u16,
        b'e' as u16,
        b'm' as u16,
        b'o' as u16,
        b'r' as u16,
        b'y' as u16,
        b' ' as u16,
        b'C' as u16,
        b'o' as u16,
        b'm' as u16,
        b'p' as u16,
        b'r' as u16,
        b'e' as u16,
        b's' as u16,
        b's' as u16,
        b'i' as u16,
        b'o' as u16,
        b'n' as u16,
    ];
    snap.iter()
        .find(|p| p.ppid == 4 && p.session_id == 0 && p.name_utf16 == NAME)
        .map(|p| p.working_set)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lay out pagefile records the way the kernel does: fixed headers, then each name's UTF-16
    /// characters, with `name.buffer` pointing into the same buffer.
    fn records(names: &[(&str, u32, u32, u32)], buf: &mut Vec<u64>) -> usize {
        buf.clear();
        buf.resize(256, 0);
        let base = buf.as_mut_ptr().cast::<u8>();
        let mut off = 0usize;
        for (i, &(name, size, used, peak)) in names.iter().enumerate() {
            let units: Vec<u16> = name.encode_utf16().collect();
            let name_off = off + 32;
            let next = (name_off + units.len() * 2).next_multiple_of(8);
            let rec = PageFileRecord {
                next_entry_offset: if i + 1 == names.len() {
                    0
                } else {
                    (next - off) as u32
                },
                total_size: size,
                total_in_use: used,
                peak_usage: peak,
                name: UnicodeString {
                    length: (units.len() * 2) as u16,
                    maximum_length: (units.len() * 2) as u16,
                    // SAFETY: test-only pointer into the same live buffer.
                    buffer: unsafe { base.add(name_off) }.cast::<u16>().cast_const(),
                },
            };
            // SAFETY: test-only writes inside the 2 KiB buffer at 8-aligned offsets.
            unsafe {
                base.add(off).cast::<PageFileRecord>().write(rec);
                std::ptr::copy_nonoverlapping(
                    units.as_ptr(),
                    base.add(name_off).cast::<u16>(),
                    units.len(),
                );
            }
            off = next;
        }
        off
    }

    #[test]
    fn pagefiles_keep_only_the_drive_letter() {
        let mut buf = Vec::new();
        let valid = records(
            &[
                (r"\??\C:\pagefile.sys", 4096, 1024, 2048),
                (r"\??\d:\swap\pagefile.sys", 256, 0, 0),
                (r"\Device\HarddiskVolume9\pagefile.sys", 1, 3, 9),
            ],
            &mut buf,
        );
        let files = parse_pagefiles(&buf, valid, 4096);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].label, "C:");
        assert_eq!(files[0].size, 16 << 20);
        assert_eq!(files[0].used, 4 << 20);
        assert_eq!(files[0].peak, Some(8 << 20));
        assert_eq!(files[1].label, "D:");
        assert_eq!(files[2].label, "pagefile 3", "no drive letter, no path");
        assert_eq!(files[2].used, 4096, "use never exceeds the size");
        assert_eq!(files[2].peak, Some(9 * 4096), "a peak can outlive a shrink");
    }

    #[test]
    fn pagefile_records_outside_the_valid_bytes_are_never_read() {
        let mut buf = Vec::new();
        let valid = records(&[(r"\??\C:\pagefile.sys", 8, 4, 4)], &mut buf);
        assert!(
            parse_pagefiles(&buf, 31, 4096).is_empty(),
            "truncated header"
        );
        assert!(parse_pagefiles(&buf, 0, 4096).is_empty(), "empty");
        // The name runs past the valid bytes: the record still counts, its name does not.
        let short = parse_pagefiles(&buf, 40, 4096);
        assert_eq!(short.len(), 1);
        assert_eq!(short[0].label, "pagefile 1");
        assert_eq!(parse_pagefiles(&buf, valid, 4096)[0].label, "C:");
    }

    #[test]
    fn a_pagefile_chain_that_loops_or_misaligns_stops() {
        let mut buf = Vec::new();
        let valid = records(
            &[
                (r"\??\C:\pagefile.sys", 1, 1, 1),
                (r"\??\E:\pagefile.sys", 1, 1, 1),
            ],
            &mut buf,
        );
        // Point the first record's next offset at a misaligned position.
        buf[0] = (buf[0] & !0xffff_ffff) | 12;
        assert_eq!(parse_pagefiles(&buf, valid, 4096).len(), 1);
        // A huge offset that would wrap.
        buf[0] = (buf[0] & !0xffff_ffff) | 0xffff_fff8;
        assert_eq!(parse_pagefiles(&buf, valid, 4096).len(), 1);
    }

    #[test]
    fn drive_letters_only() {
        let utf16 = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert_eq!(drive_letter(&utf16(r"\??\c:\pagefile.sys")), Some('C'));
        assert_eq!(drive_letter(&utf16(r"Z:\x")), Some('Z'));
        assert_eq!(drive_letter(&utf16(r"\??\1:\x")), None);
        assert_eq!(drive_letter(&utf16(r"\??\UNC\server")), None);
        assert_eq!(drive_letter(&[]), None);
    }

    #[test]
    fn live_counters_and_pagefiles_are_sane() {
        let mut c = Collector::new();
        let mem = crate::sys::mem_stats();
        let first = c.collect(&mem);
        assert_eq!(
            first.rates.faults, None,
            "the first collection only primes the rates"
        );
        std::thread::sleep(Duration::from_millis(250));
        let d = c.collect(&mem);
        // Every desktop has a standby list; it may legitimately be zero only on a tiny VM.
        assert!(d.cache.contains_key("standby"), "{:?}", d.cache);
        assert!(d.rates.faults.is_some(), "{:?}", d.rates);
        for s in &d.swap {
            assert!(s.used <= s.size, "{s:?}");
            assert!(s.label.len() <= 12, "{s:?}");
        }
        let mut snap = Snapshotter::default();
        snap.refresh().unwrap();
        if let Some(bytes) = compressed_bytes(&snap) {
            assert!(bytes < mem.phys_total, "{bytes}");
        }
    }
}
