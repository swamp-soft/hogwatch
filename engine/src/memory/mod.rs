//! System-wide memory detail: RAM, file cache, kernel memory, commit, pagefiles or swap, GPU
//! memory per adapter, and paging, cache and compression rates.
//!
//! Every value is machine-wide and read without elevated rights. Nothing here names a process, a
//! file or a user: pagefiles and swap areas are labelled by drive letter or kind and index, and GPU
//! adapters by the model name `--specs` already shows. Sizes are bytes. Rates are per second over
//! the interval since the previous collection and stay `None` until two samples exist, when the OS
//! does not expose the counter, or when a counter went backwards (a reset), so a gap never turns
//! into a spike.
//!
//! The sampler thread owns one [`Collector`] and publishes a [`Snapshot`] with each frame. The
//! `--memory --jsonl` export owns its own collector and reports [`Detail`] objects.

use crate::clock::{Instant, SystemTime, UNIX_EPOCH};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use crate::model::{HISTORY, MemStats};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod mach;
#[cfg(target_os = "macos")]
mod macos;
pub mod view;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;
#[cfg(target_arch = "wasm32")]
mod platform {
    #[derive(Debug)]
    pub struct Collector;

    impl Collector {
        pub fn new() -> Self {
            Self
        }
        pub fn collect(&mut self, _: &super::MemStats) -> super::Detail {
            super::Detail::default()
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use mach::VmCounts;
#[cfg(windows)]
pub(crate) use windows::compressed_bytes;

/// Physical memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Ram {
    /// Installed memory the OS manages.
    pub total: u64,
    /// Memory that can be given to programs without paging anything out.
    pub available: u64,
    /// `total - available`.
    pub used: u64,
}

/// Committed virtual memory against the limit the pagefile or swap allows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Commit {
    /// Memory programs and the kernel have committed.
    pub used: u64,
    /// The most that can be committed: RAM plus pagefiles or swap.
    pub limit: u64,
}

/// One pagefile (Windows) or swap area (Linux, macOS).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Swap {
    /// A drive letter such as `C:`, or a kind and index such as `partition 1`. Never a path.
    pub label: String,
    /// Current size in bytes.
    pub size: u64,
    /// Bytes in use.
    pub used: u64,
    /// Highest use since boot, where the OS records it.
    pub peak: Option<u64>,
}

/// Memory of one graphics adapter, machine-wide.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GpuMemory {
    /// Adapter model, as in `--specs`.
    pub name: String,
    /// Dedicated (on-board) memory in use by every process.
    pub dedicated_used: Option<u64>,
    /// Dedicated memory the adapter has.
    pub dedicated_total: Option<u64>,
    /// System memory the adapter has mapped for its use (Windows shared, AMDGPU GTT, Apple
    /// unified memory the GPU allocated).
    pub shared_used: Option<u64>,
    /// The most system memory the adapter may map.
    pub shared_total: Option<u64>,
}

/// Rates over the last interval. `None` where the OS has no such counter, before the second
/// sample, and after a counter reset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Rates {
    /// All page faults per second, soft and hard.
    pub faults: Option<f64>,
    /// Faults that had to read from disk, per second.
    pub hard_faults: Option<f64>,
    /// Paging read operations per second (pagefile, swap and memory-mapped files on Windows).
    pub page_in_ops: Option<f64>,
    /// Bytes per second read by paging.
    pub page_in_bytes: Option<f64>,
    /// Paging write operations per second.
    pub page_out_ops: Option<f64>,
    /// Bytes per second written by paging.
    pub page_out_bytes: Option<f64>,
    /// Faults the file cache resolved, per second (Windows).
    pub cache_faults: Option<f64>,
    /// Share of cached reads served without waiting for the disk, 0 to 1.
    pub cache_hit_ratio: Option<f64>,
    /// Bytes per second read from disk into the file cache.
    pub cache_fill_bytes: Option<f64>,
    /// Bytes per second the cache wrote back to disk (lazy writer, writeback).
    pub writeback_bytes: Option<f64>,
    /// Bytes per second of file data that became dirty in the cache (Linux).
    pub dirtied_bytes: Option<f64>,
    /// Logical file read bytes per second, through the cache or not (Windows).
    pub file_read_bytes: Option<f64>,
    /// Logical file write bytes per second (Windows).
    pub file_write_bytes: Option<f64>,
    /// Logical file read operations per second (Windows).
    pub file_read_ops: Option<f64>,
    /// Logical file write operations per second (Windows).
    pub file_write_ops: Option<f64>,
    /// Pages compressed per second (macOS compressor, Linux zswap stores).
    pub compressions: Option<f64>,
    /// Pages decompressed per second.
    pub decompressions: Option<f64>,
}

/// One collection.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Detail {
    /// Physical memory.
    pub ram: Ram,
    /// File cache by part. Keys are stable snake_case names that differ by platform. See
    /// [`CACHE_LABELS`].
    pub cache: BTreeMap<&'static str, u64>,
    /// Memory held compressed in RAM (Windows compression store, macOS compressor, Linux zswap).
    pub compressed: Option<u64>,
    /// Kernel memory by part. See [`KERNEL_LABELS`].
    pub kernel: BTreeMap<&'static str, u64>,
    /// Commit charge, where the OS has one.
    pub commit: Option<Commit>,
    /// Pagefiles or swap areas.
    pub swap: Vec<Swap>,
    /// Graphics adapters.
    pub gpus: Vec<GpuMemory>,
    /// Rates over the last interval.
    pub rates: Rates,
}

/// Display names for the `cache` keys, in display order.
pub const CACHE_LABELS: &[(&str, &str)] = &[
    ("cached", "Cached"),
    ("standby", "Standby"),
    ("modified", "Modified"),
    ("system_working_set", "System cache working set"),
    ("buffers", "Buffers"),
    ("page_cache", "Page cache"),
    ("dirty", "Dirty"),
    ("writeback", "Writeback"),
    ("shared", "Shared memory"),
    ("file_backed", "File-backed"),
    ("purgeable", "Purgeable"),
];

/// Display names for the `kernel` keys, in display order.
pub const KERNEL_LABELS: &[(&str, &str)] = &[
    ("total", "Kernel total"),
    ("paged_pool", "Paged pool"),
    ("nonpaged_pool", "Non-paged pool"),
    ("drivers", "Drivers"),
    ("slab", "Slab"),
    ("kernel_stack", "Kernel stacks"),
    ("page_tables", "Page tables"),
    ("wired", "Wired"),
];

/// The display name of a `cache` or `kernel` key.
pub fn label(key: &str) -> &str {
    CACHE_LABELS
        .iter()
        .chain(KERNEL_LABELS)
        .find(|(k, _)| *k == key)
        .map_or(key, |(_, name)| name)
}

impl Detail {
    /// The headline cache size, the `cached` entry. Never a sum of the parts, which overlap on
    /// some platforms (Linux dirty and writeback pages are also page cache).
    pub fn cached(&self) -> Option<u64> {
        self.cache.get("cached").copied()
    }

    /// The headline kernel size: `total`, else the sum of its parts.
    pub fn kernel_total(&self) -> Option<u64> {
        if let Some(&t) = self.kernel.get("total") {
            return Some(t);
        }
        (!self.kernel.is_empty())
            .then(|| self.kernel.values().fold(0u64, |a, &b| a.saturating_add(b)))
    }

    /// Size and use of every pagefile or swap area together.
    pub fn swap_totals(&self) -> Option<(u64, u64)> {
        (!self.swap.is_empty()).then(|| {
            self.swap.iter().fold((0u64, 0u64), |(s, u), x| {
                (s.saturating_add(x.size), u.saturating_add(x.used))
            })
        })
    }

    /// Paging traffic in both directions, bytes per second.
    pub fn paging_bytes(&self) -> Option<f64> {
        sum(self.rates.page_in_bytes, self.rates.page_out_bytes)
    }
}

fn sum(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.) + b.unwrap_or(0.)),
    }
}

/// Per-second rate of a cumulative counter between two readings `secs` apart. `None` when either
/// reading is missing, the interval is not positive, or the counter went backwards (a reset or a
/// wrap the OS did not report): a reset must never read as a burst.
pub fn rate(previous: Option<u64>, current: Option<u64>, secs: f64) -> Option<f64> {
    let (p, c) = (previous?, current?);
    if !(secs.is_finite() && secs > 0.) {
        return None;
    }
    c.checked_sub(p).map(|d| d as f64 / secs)
}

/// Like [`rate`], scaled by a unit size such as the page size.
pub fn rate_scaled(
    previous: Option<u64>,
    current: Option<u64>,
    secs: f64,
    unit: u64,
) -> Option<f64> {
    rate(previous, current, secs).map(|r| r * unit as f64)
}

/// Cumulative counters from the last collection and when they were taken. Windows needs none:
/// PDH keeps its own previous values.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
#[derive(Debug, Clone)]
pub(crate) struct Previous<T> {
    at: Instant,
    counters: T,
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
impl<T> Previous<T> {
    /// Store `counters` and return the previous ones with the seconds between, if any.
    pub(crate) fn swap(slot: &mut Option<Self>, counters: T) -> Option<(T, f64)> {
        let now = Instant::now();
        let old = slot.replace(Self { at: now, counters })?;
        Some((
            old.counters,
            now.saturating_duration_since(old.at).as_secs_f64(),
        ))
    }
}

/// Collects [`Detail`] for this platform. Not `Send` on Windows (PDH handles): create it on the
/// thread that uses it.
#[derive(Debug)]
pub struct Collector(platform::Collector);

impl Collector {
    /// Open the platform sources. Missing sources leave their fields empty; this never fails.
    pub fn new() -> Self {
        Self(platform::Collector::new())
    }

    /// One collection. `mem` is the sampler's [`MemStats`] for the same instant. `compressed` is
    /// the compression store size the caller already measured, if any (Windows reads it from the
    /// process snapshot the sampler takes anyway).
    pub fn collect(&mut self, mem: &MemStats, compressed: Option<u64>) -> Detail {
        let mut d = self.0.collect(mem);
        let used = mem.phys_total.saturating_sub(mem.phys_avail);
        d.ram = Ram {
            total: mem.phys_total,
            available: mem.phys_avail.min(mem.phys_total),
            used,
        };
        if d.commit.is_none() && mem.commit_limit > 0 {
            d.commit = Some(Commit {
                used: mem.commit_total,
                limit: mem.commit_limit,
            });
        }
        if compressed.is_some() {
            d.compressed = compressed;
        }
        d
    }
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

/// Series kept for the memory page and the paging tile.
pub mod series {
    /// Paging reads, bytes per second.
    pub const PAGE_IN: &str = "page_in";
    /// Paging writes, bytes per second.
    pub const PAGE_OUT: &str = "page_out";
    /// Hard faults per second.
    pub const HARD_FAULTS: &str = "hard_faults";
    /// RAM in use, bytes.
    pub const RAM_USED: &str = "ram_used";
    /// File cache, bytes.
    pub const CACHED: &str = "cached";
    /// Cache writeback, bytes per second.
    pub const WRITEBACK: &str = "writeback";
    /// Logical file reads, bytes per second.
    pub const FILE_READ: &str = "file_read";
    /// Logical file writes, bytes per second.
    pub const FILE_WRITE: &str = "file_write";
    /// Kernel memory, bytes.
    pub const KERNEL: &str = "kernel";
    /// Compressed memory, bytes.
    pub const COMPRESSED: &str = "compressed";
    /// Commit charge, bytes.
    pub const COMMIT: &str = "commit";
    /// Pagefile or swap in use, bytes.
    pub const SWAP_USED: &str = "swap_used";
    /// Dedicated GPU memory in use for adapter `i`, bytes.
    pub fn gpu_dedicated(i: usize) -> String {
        format!("gpu{i}_dedicated")
    }
    /// Shared GPU memory in use for adapter `i`, bytes.
    pub fn gpu_shared(i: usize) -> String {
        format!("gpu{i}_shared")
    }
}

/// Rolling history of the series in [`series`], one point per collection, at most
/// [`HISTORY`] points each. A series that stops reporting is dropped rather than graphed across
/// the gap.
#[derive(Debug, Default)]
pub struct History {
    series: BTreeMap<String, VecDeque<f32>>,
}

/// At most this many GPU adapters get history.
const MAX_GPU_SERIES: usize = 8;

impl History {
    /// Append one collection.
    pub fn record(&mut self, d: &Detail) {
        let r = &d.rates;
        let mut points: Vec<(String, Option<f64>)> = vec![
            (series::PAGE_IN.into(), r.page_in_bytes),
            (series::PAGE_OUT.into(), r.page_out_bytes),
            (series::HARD_FAULTS.into(), r.hard_faults),
            (series::RAM_USED.into(), Some(d.ram.used as f64)),
            (series::CACHED.into(), d.cached().map(|v| v as f64)),
            (series::WRITEBACK.into(), r.writeback_bytes),
            (series::FILE_READ.into(), r.file_read_bytes),
            (series::FILE_WRITE.into(), r.file_write_bytes),
            (series::KERNEL.into(), d.kernel_total().map(|v| v as f64)),
            (series::COMPRESSED.into(), d.compressed.map(|v| v as f64)),
            (series::COMMIT.into(), d.commit.map(|c| c.used as f64)),
            (
                series::SWAP_USED.into(),
                d.swap_totals().map(|(_, u)| u as f64),
            ),
        ];
        for (i, g) in d.gpus.iter().take(MAX_GPU_SERIES).enumerate() {
            points.push((series::gpu_dedicated(i), g.dedicated_used.map(|v| v as f64)));
            points.push((series::gpu_shared(i), g.shared_used.map(|v| v as f64)));
        }
        let mut live = Vec::with_capacity(points.len());
        for (key, value) in points {
            let Some(v) = value.map(|v| v as f32).filter(|v| v.is_finite()) else {
                continue;
            };
            let h = self.series.entry(key.clone()).or_default();
            if h.len() == HISTORY {
                h.pop_front();
            }
            h.push_back(v);
            live.push(key);
        }
        self.series.retain(|k, _| live.contains(k));
    }

    /// Copy every series for publishing.
    pub fn publish(&self) -> BTreeMap<String, Arc<[f32]>> {
        self.series
            .iter()
            .map(|(k, v)| (k.clone(), v.iter().copied().collect()))
            .collect()
    }
}

/// What the sampler publishes with each frame.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// The latest collection.
    pub detail: Detail,
    /// History by [`series`] name, oldest first.
    pub history: BTreeMap<String, Arc<[f32]>>,
}

impl Snapshot {
    /// One series, empty when it has no points.
    pub fn series(&self, name: &str) -> &[f32] {
        self.history.get(name).map_or(&[], |s| s)
    }
}

#[derive(Serialize)]
struct ExportFrame<'a> {
    seq: usize,
    ts_unix_ms: u64,
    interval_ms: u64,
    #[serde(flatten)]
    detail: &'a Detail,
}

/// Stream `n` memory samples as NDJSON, one per `interval`. The collector is primed first, so
/// every object carries rates over a full interval. No process or file names.
pub fn stream_jsonl(n: usize, interval: Duration, mut output: impl Write) -> io::Result<()> {
    if n == 0 {
        return Ok(());
    }
    let interval = interval.max(Duration::from_millis(100));
    let mut collector = Collector::new();
    let mut compression = CompressionStore::default();
    let _ = collector.collect(&crate::sys::mem_stats(), compression.bytes());
    let mut last = Instant::now();
    for i in 0..n {
        std::thread::sleep(interval);
        let detail = collector.collect(&crate::sys::mem_stats(), compression.bytes());
        // The rates cover the time between two collections, so report exactly that.
        let now = Instant::now();
        let interval_ms = now.saturating_duration_since(last).as_millis() as u64;
        last = now;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        serde_json::to_writer(
            &mut output,
            &ExportFrame {
                seq: i + 1,
                ts_unix_ms: ts,
                interval_ms,
                detail: &detail,
            },
        )?;
        writeln!(output)?;
        output.flush()?;
    }
    Ok(())
}

/// The export has no sampler snapshot, so on Windows it keeps one process snapshot, reused across
/// samples, to size the compression store. Other platforms read compressed memory directly.
#[derive(Default)]
struct CompressionStore {
    #[cfg(windows)]
    snap: crate::sys::ntproc::Snapshotter,
}

impl CompressionStore {
    #[cfg(windows)]
    fn bytes(&mut self) -> Option<u64> {
        self.snap.refresh().ok()?;
        compressed_bytes(&self.snap)
    }

    #[cfg(not(windows))]
    fn bytes(&mut self) -> Option<u64> {
        None
    }
}

/// Format a byte rate with the decimal prefixes used for throughput (`kB/s`, `MB/s`, `GB/s`).
pub fn fmt_rate(bytes_per_sec: f64) -> String {
    // One byte-rate format across the app: the I/O page and tiles use the same helper.
    crate::iostats::bytes(bytes_per_sec)
}

/// Format an event rate (`ops/s`, `faults/s`).
pub fn fmt_per_sec(per_sec: f64, unit: &str) -> String {
    let v = per_sec.max(0.);
    if v < 10. {
        format!("{v:.1} {unit}/s")
    } else if v < 10_000. {
        format!("{v:.0} {unit}/s")
    } else {
        format!("{:.1}k {unit}/s", v / 1e3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_need_two_readings_a_positive_interval_and_a_counter_that_never_went_back() {
        assert_eq!(rate(Some(100), Some(300), 2.), Some(100.));
        assert_eq!(rate(None, Some(300), 2.), None, "first sample");
        assert_eq!(rate(Some(100), None, 2.), None, "counter vanished");
        assert_eq!(rate(Some(300), Some(100), 2.), None, "reset is not a burst");
        assert_eq!(rate(Some(1), Some(2), 0.), None, "no interval");
        assert_eq!(rate(Some(1), Some(2), f64::NAN), None);
        assert_eq!(rate(Some(u64::MAX - 1), Some(u64::MAX), 1.), Some(1.));
        assert_eq!(rate_scaled(Some(0), Some(3), 1., 4096), Some(12288.));
    }

    #[test]
    fn previous_returns_the_last_counters_and_the_interval() {
        let mut slot = None;
        assert!(Previous::swap(&mut slot, 1u64).is_none());
        std::thread::sleep(Duration::from_millis(5));
        let (old, secs) = Previous::swap(&mut slot, 2u64).unwrap();
        assert_eq!(old, 1);
        assert!(secs > 0.);
    }

    fn detail() -> Detail {
        Detail {
            ram: Ram {
                total: 32 << 30,
                available: 20 << 30,
                used: 12 << 30,
            },
            cache: [("cached", 6 << 30), ("standby", 5 << 30)].into(),
            kernel: [("paged_pool", 1 << 30), ("nonpaged_pool", 1 << 29)].into(),
            swap: vec![
                Swap {
                    label: "C:".into(),
                    size: 8 << 30,
                    used: 1 << 30,
                    peak: Some(2 << 30),
                },
                Swap {
                    label: "D:".into(),
                    size: 4 << 30,
                    used: 0,
                    peak: None,
                },
            ],
            gpus: vec![GpuMemory {
                name: "GPU".into(),
                dedicated_used: Some(3 << 30),
                dedicated_total: Some(24 << 30),
                ..GpuMemory::default()
            }],
            rates: Rates {
                page_in_bytes: Some(4096.),
                ..Rates::default()
            },
            ..Detail::default()
        }
    }

    #[test]
    fn totals_sum_their_parts() {
        let d = detail();
        assert_eq!(d.cached(), Some(6 << 30));
        assert_eq!(d.kernel_total(), Some((1 << 30) + (1 << 29)));
        assert_eq!(d.swap_totals(), Some((12 << 30, 1 << 30)));
        assert_eq!(d.paging_bytes(), Some(4096.), "one direction is enough");
        assert_eq!(Detail::default().paging_bytes(), None);
        assert_eq!(Detail::default().kernel_total(), None);
        assert_eq!(label("nonpaged_pool"), "Non-paged pool");
        assert_eq!(label("unknown"), "unknown");
    }

    #[test]
    fn history_is_bounded_and_forgets_a_series_that_stops_reporting() {
        let mut h = History::default();
        let mut d = detail();
        for _ in 0..HISTORY + 5 {
            h.record(&d);
        }
        let s = h.publish();
        assert_eq!(s[series::PAGE_IN].len(), HISTORY);
        assert_eq!(s[&series::gpu_dedicated(0)].len(), HISTORY);
        assert!(!s.contains_key(series::PAGE_OUT), "never reported");
        d.rates.page_in_bytes = None;
        h.record(&d);
        assert!(!h.publish().contains_key(series::PAGE_IN), "gap drops it");
        d.rates.page_out_bytes = Some(f64::NAN);
        h.record(&d);
        assert!(
            !h.publish().contains_key(series::PAGE_OUT),
            "NaN is no point"
        );
    }

    #[test]
    fn export_shape_names_no_paths_and_keeps_rates_null_until_known() {
        let d = detail();
        let json = serde_json::to_value(ExportFrame {
            seq: 1,
            ts_unix_ms: 0,
            interval_ms: 1000,
            detail: &d,
        })
        .unwrap();
        for key in [
            "seq",
            "ram",
            "cache",
            "compressed",
            "kernel",
            "commit",
            "swap",
            "gpus",
            "rates",
        ] {
            assert!(json.get(key).is_some(), "{key}");
        }
        assert_eq!(json["ram"]["total"], 32u64 << 30);
        assert_eq!(json["swap"][0]["label"], "C:");
        assert!(json["rates"]["page_out_bytes"].is_null());
        let text = json.to_string();
        assert!(!text.contains('\\') && !text.contains("pagefile"), "{text}");
    }

    #[test]
    fn export_streams_one_object_per_sample_with_rates_over_the_measured_interval() {
        let mut out = Vec::new();
        stream_jsonl(2, Duration::from_millis(100), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let objects: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(objects.len(), 2, "{text}");
        assert_eq!(objects[1]["seq"], 2);
        for o in &objects {
            assert!(o["interval_ms"].as_u64().unwrap() >= 100, "{o}");
            assert!(o["ram"]["total"].as_u64().unwrap() > 0, "{o}");
            assert!(
                o["rates"]["faults"].is_number(),
                "primed, so rates from the first object: {o}"
            );
        }
        let mut none = Vec::new();
        stream_jsonl(0, Duration::from_millis(100), &mut none).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn throughput_and_event_rates_read_like_the_rest_of_hogwatch() {
        assert_eq!(fmt_rate(512.), "512 B/s");
        assert_eq!(fmt_rate(1_500.), "1.50 kB/s");
        assert_eq!(fmt_rate(12_340_000.), "12.3 MB/s");
        assert_eq!(fmt_rate(2.5e9), "2.50 GB/s");
        assert_eq!(fmt_rate(-1.), "0 B/s");
        assert_eq!(fmt_per_sec(3.25, "faults"), "3.2 faults/s");
        assert_eq!(fmt_per_sec(420., "ops"), "420 ops/s");
        assert_eq!(fmt_per_sec(15_200., "ops"), "15.2k ops/s");
    }

    #[test]
    fn live_collection_is_consistent() {
        let mut c = Collector::new();
        let mem = crate::sys::mem_stats();
        let first = c.collect(&mem, None);
        assert_eq!(first.ram.total, mem.phys_total);
        assert!(first.ram.used <= first.ram.total);
        std::thread::sleep(Duration::from_millis(150));
        let second = c.collect(&crate::sys::mem_stats(), None);
        for r in [
            second.rates.faults,
            second.rates.page_in_bytes,
            second.rates.page_out_bytes,
            second.rates.hard_faults,
        ]
        .into_iter()
        .flatten()
        {
            assert!(r.is_finite() && r >= 0., "{r}");
        }
        for s in &second.swap {
            assert!(
                !s.label.contains('\\') && !s.label.contains('/'),
                "{}",
                s.label
            );
        }
        if let Some(c) = second.commit {
            assert!(c.limit > 0);
        }
    }
}
