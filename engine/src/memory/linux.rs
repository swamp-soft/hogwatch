//! Linux memory detail from world-readable kernel files:
//!
//! - `/proc/meminfo` for the page cache, dirty and writeback pages, shared memory, slab, kernel
//!   stacks, page tables and the zswap pool.
//! - `/proc/vmstat` for cumulative counters: page faults, major faults, swap-ins and swap-outs
//!   (pages), block reads into memory (`pgpgin`, KiB), pages written back and dirtied, and zswap
//!   stores and loads.
//! - `/proc/swaps` for each swap area's size and use. Only the kind and an index are kept, never
//!   the path.
//! - AMDGPU sysfs (`mem_info_vram_*`, `mem_info_gtt_*`) and NVIDIA NVML for GPU memory.
//!
//! Linux counts swap traffic in pages, not I/O operations, so the paging operation rates stay
//! `None` here. Every read is bounded and every parser is a pure function of the file's text.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{Detail, GpuMemory, Previous, Rates, Swap, rate, rate_scaled};
use crate::model::MemStats;
use crate::sensors::nvml::Nvml;

/// The kernel reports these counters in pages of this size on every architecture Hogwatch
/// supports for swap and writeback accounting.
const DEFAULT_PAGE: u64 = 4096;
/// At most this many swap areas or GPUs are reported.
const MAX_ITEMS: usize = 32;

/// Cumulative `/proc/vmstat` counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Counters {
    faults: Option<u64>,
    major: Option<u64>,
    swap_in: Option<u64>,
    swap_out: Option<u64>,
    block_in_kib: Option<u64>,
    written: Option<u64>,
    dirtied: Option<u64>,
    zswap_out: Option<u64>,
    zswap_in: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Collector {
    previous: Option<Previous<Counters>>,
    page: u64,
    proc_root: PathBuf,
    drm: PathBuf,
    /// Opened on first use, only where the NVIDIA driver is present.
    nvml: Option<Option<Nvml>>,
}

impl Collector {
    pub(super) fn new() -> Self {
        Self::at(Path::new("/proc"), Path::new("/sys/class/drm"))
    }

    fn at(proc_root: &Path, drm: &Path) -> Self {
        Self {
            previous: None,
            page: page_size(),
            proc_root: proc_root.to_owned(),
            drm: drm.to_owned(),
            nvml: None,
        }
    }

    pub(super) fn collect(&mut self, _mem: &MemStats) -> Detail {
        let mut d = Detail::default();
        if let Some(text) = read(&self.proc_root.join("meminfo")) {
            apply_meminfo(&parse_meminfo(&text), &mut d);
        }
        if let Some(text) = read(&self.proc_root.join("swaps")) {
            d.swap = parse_swaps(&text);
        }
        let counters = read(&self.proc_root.join("vmstat"))
            .map(|t| parse_vmstat(&t))
            .unwrap_or_default();
        if let Some((old, secs)) = Previous::swap(&mut self.previous, counters) {
            d.rates = rates(&old, &counters, secs, self.page);
        }
        d.gpus = amd_cards(&self.drm);
        if Path::new("/dev/nvidiactl").exists() {
            let nvml = self.nvml.get_or_insert_with(Nvml::open);
            if let Some(nvml) = nvml {
                d.gpus.extend(
                    nvml.memories()
                        .into_iter()
                        .map(|(name, used, total)| GpuMemory {
                            name,
                            dedicated_used: Some(used),
                            dedicated_total: (total > 0).then_some(total),
                            ..GpuMemory::default()
                        }),
                );
            }
        }
        d.gpus.truncate(MAX_ITEMS);
        d
    }
}

fn page_size() -> u64 {
    // SAFETY: sysconf has no preconditions and only reads a system constant.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    u64::try_from(n)
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_PAGE)
}

/// Read a small kernel text file. Every file here is far below the cap.
fn read(path: &Path) -> Option<String> {
    crate::read_small_text(std::fs::File::open(path).ok()?)
}

/// `/proc/meminfo` as bytes by field name. Fields without a `kB` unit (page counts such as
/// `HugePages_Total`) are skipped, as are malformed lines.
pub(super) fn parse_meminfo(text: &str) -> BTreeMap<&str, u64> {
    text.lines()
        .filter_map(|line| {
            let (key, rest) = line.split_once(':')?;
            let mut fields = rest.split_ascii_whitespace();
            let value = fields.next()?.parse::<u64>().ok()?;
            (fields.next() == Some("kB") && fields.next().is_none())
                .then(|| (key.trim(), value.saturating_mul(1024)))
        })
        .collect()
}

fn apply_meminfo(m: &BTreeMap<&str, u64>, d: &mut Detail) {
    let get = |k: &str| m.get(k).copied();
    for (key, field) in [
        ("buffers", "Buffers"),
        ("page_cache", "Cached"),
        ("dirty", "Dirty"),
        ("writeback", "Writeback"),
        ("shared", "Shmem"),
    ] {
        if let Some(v) = get(field) {
            d.cache.insert(key, v);
        }
    }
    // `free` shows buffers and the page cache together; tmpfs pages are part of Cached.
    if let (Some(b), Some(c)) = (get("Buffers"), get("Cached")) {
        d.cache.insert("cached", b.saturating_add(c));
    }
    for (key, field) in [
        ("slab", "Slab"),
        ("kernel_stack", "KernelStack"),
        ("page_tables", "PageTables"),
    ] {
        if let Some(v) = get(field) {
            d.kernel.insert(key, v);
        }
    }
    // Zswap is the compressed pool's size; Zswapped is what it holds uncompressed.
    d.compressed = get("Zswap");
}

/// The counters this collector uses from `/proc/vmstat`.
pub(super) fn parse_vmstat(text: &str) -> Counters {
    let mut c = Counters::default();
    for line in text.lines() {
        let mut f = line.split_ascii_whitespace();
        let (Some(key), Some(value)) = (f.next(), f.next().and_then(|v| v.parse::<u64>().ok()))
        else {
            continue;
        };
        let slot = match key {
            "pgfault" => &mut c.faults,
            "pgmajfault" => &mut c.major,
            "pswpin" => &mut c.swap_in,
            "pswpout" => &mut c.swap_out,
            "pgpgin" => &mut c.block_in_kib,
            "nr_written" => &mut c.written,
            "nr_dirtied" => &mut c.dirtied,
            "zswpout" => &mut c.zswap_out,
            "zswpin" => &mut c.zswap_in,
            _ => continue,
        };
        *slot = Some(value);
    }
    c
}

/// Rates between two `/proc/vmstat` readings `secs` apart.
pub(super) fn rates(old: &Counters, new: &Counters, secs: f64, page: u64) -> Rates {
    Rates {
        faults: rate(old.faults, new.faults, secs),
        hard_faults: rate(old.major, new.major, secs),
        page_in_bytes: rate_scaled(old.swap_in, new.swap_in, secs, page),
        page_out_bytes: rate_scaled(old.swap_out, new.swap_out, secs, page),
        cache_fill_bytes: rate_scaled(old.block_in_kib, new.block_in_kib, secs, 1024),
        writeback_bytes: rate_scaled(old.written, new.written, secs, page),
        dirtied_bytes: rate_scaled(old.dirtied, new.dirtied, secs, page),
        compressions: rate(old.zswap_out, new.zswap_out, secs),
        decompressions: rate(old.zswap_in, new.zswap_in, secs),
        ..Rates::default()
    }
}

/// `/proc/swaps`: `Filename Type Size Used Priority`, sizes in KiB. The filename is dropped;
/// each area is labelled by its type and position, such as `partition 1`.
pub(super) fn parse_swaps(text: &str) -> Vec<Swap> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            // The filename may contain escaped spaces; the last four fields are fixed.
            let fields: Vec<&str> = line.split_ascii_whitespace().collect();
            let n = fields.len();
            if n < 5 {
                return None;
            }
            let kind = fields[n - 4];
            let size = fields[n - 3].parse::<u64>().ok()?.saturating_mul(1024);
            let used = fields[n - 2].parse::<u64>().ok()?.saturating_mul(1024);
            let kind = match kind {
                "partition" | "file" => kind,
                _ => "swap",
            };
            Some((kind, size, used))
        })
        .take(MAX_ITEMS)
        .enumerate()
        .map(|(i, (kind, size, used))| Swap {
            label: format!("{kind} {}", i + 1),
            size,
            used: used.min(size),
            peak: None,
        })
        .collect()
}

/// AMDGPU cards: dedicated VRAM and GTT (system memory the GPU has mapped).
fn amd_cards(drm: &Path) -> Vec<GpuMemory> {
    let Ok(entries) = std::fs::read_dir(drm) else {
        return Vec::new();
    };
    let mut cards: Vec<(u32, PathBuf)> = entries
        .flatten()
        .take(512)
        .filter_map(|e| {
            let n = e
                .file_name()
                .to_str()?
                .strip_prefix("card")?
                .parse::<u32>()
                .ok()?;
            Some((n, e.path().join("device")))
        })
        .collect();
    cards.sort_unstable_by_key(|(n, _)| *n);
    cards
        .into_iter()
        .take(MAX_ITEMS)
        .filter_map(|(n, dir)| amd_card(&dir, n))
        .collect()
}

fn amd_card(dir: &Path, index: u32) -> Option<GpuMemory> {
    let text = |file: &str| read(&dir.join(file));
    if text("vendor")?.trim() != "0x1002" {
        return None;
    }
    let number = |file: &str| text(file)?.trim().parse::<u64>().ok();
    let pair = |used: &str, total: &str| match (number(used), number(total)) {
        (Some(u), Some(t)) if t > 0 && u <= t => (Some(u), Some(t)),
        _ => (None, None),
    };
    let (dedicated_used, dedicated_total) = pair("mem_info_vram_used", "mem_info_vram_total");
    let (shared_used, shared_total) = pair("mem_info_gtt_used", "mem_info_gtt_total");
    if dedicated_total.is_none() && shared_total.is_none() {
        return None;
    }
    let name = text("product_name")
        .map(|s| crate::fmt::sanitize_meta(s.trim(), 96))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("AMD GPU · card{index}"));
    Some(GpuMemory {
        name,
        dedicated_used,
        dedicated_total,
        shared_used,
        shared_total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       32768000 kB\n\
        MemFree:         1000000 kB\n\
        MemAvailable:   20000000 kB\n\
        Buffers:          500000 kB\n\
        Cached:          8000000 kB\n\
        SwapCached:          100 kB\n\
        Dirty:              2048 kB\n\
        Writeback:             0 kB\n\
        Shmem:            300000 kB\n\
        Slab:             900000 kB\n\
        KernelStack:       20000 kB\n\
        PageTables:        60000 kB\n\
        Zswap:             12345 kB\n\
        HugePages_Total:       0\n\
        garbage line\n\
        Broken:          12x kB\n";

    #[test]
    fn meminfo_reads_bytes_and_skips_counts_and_garbage() {
        let m = parse_meminfo(MEMINFO);
        assert_eq!(m["MemTotal"], 32_768_000 * 1024);
        assert!(!m.contains_key("HugePages_Total"), "a count, not bytes");
        assert!(!m.contains_key("Broken"));
        let mut d = Detail::default();
        apply_meminfo(&m, &mut d);
        assert_eq!(d.cache["cached"], (500_000 + 8_000_000) * 1024);
        assert_eq!(d.cache["dirty"], 2048 * 1024);
        assert_eq!(d.cache["writeback"], 0);
        assert_eq!(d.kernel["slab"], 900_000 * 1024);
        assert_eq!(d.kernel_total(), Some((900_000 + 20_000 + 60_000) * 1024));
        assert_eq!(d.compressed, Some(12_345 * 1024));
    }

    #[test]
    fn empty_or_truncated_meminfo_reports_nothing() {
        let mut d = Detail::default();
        apply_meminfo(&parse_meminfo(""), &mut d);
        assert!(d.cache.is_empty() && d.kernel.is_empty() && d.compressed.is_none());
        apply_meminfo(&parse_meminfo("Buffers: 1"), &mut d);
        assert!(d.cache.is_empty(), "no unit, no value");
    }

    const VMSTAT_A: &str = "nr_dirtied 1000\nnr_written 900\npgpgin 4000\npswpin 10\n\
        pswpout 20\npgfault 100000\npgmajfault 50\nzswpout 7\nzswpin 3\nunrelated 9\n";
    const VMSTAT_B: &str = "nr_dirtied 1100\nnr_written 950\npgpgin 6048\npswpin 12\n\
        pswpout 20\npgfault 102000\npgmajfault 54\nzswpout 9\nzswpin 3\n";

    #[test]
    fn vmstat_rates_cover_swap_faults_cache_and_zswap() {
        let (a, b) = (parse_vmstat(VMSTAT_A), parse_vmstat(VMSTAT_B));
        let r = rates(&a, &b, 2., 4096);
        assert_eq!(r.faults, Some(1000.));
        assert_eq!(r.hard_faults, Some(2.));
        assert_eq!(r.page_in_bytes, Some(4096.));
        assert_eq!(r.page_out_bytes, Some(0.));
        assert_eq!(r.cache_fill_bytes, Some(1024. * 1024.));
        assert_eq!(r.writeback_bytes, Some(25. * 4096.));
        assert_eq!(r.dirtied_bytes, Some(50. * 4096.));
        assert_eq!(r.compressions, Some(1.));
        assert_eq!(r.decompressions, Some(0.));
        assert_eq!(r.page_in_ops, None, "Linux counts pages, not I/Os");
    }

    #[test]
    fn a_vmstat_counter_that_resets_or_disappears_is_no_rate() {
        let a = parse_vmstat(VMSTAT_B);
        let b = parse_vmstat(VMSTAT_A);
        let r = rates(&a, &b, 1., 4096);
        assert_eq!(r.faults, None, "went backwards");
        assert_eq!(r.page_out_bytes, Some(0.), "unchanged is zero, not a gap");
        let missing = parse_vmstat("pgfault 5\n");
        assert_eq!(rates(&a, &missing, 1., 4096).hard_faults, None);
        assert_eq!(parse_vmstat(""), Counters::default());
        assert_eq!(parse_vmstat("pgfault notanumber\npgmajfault").faults, None);
    }

    #[test]
    fn swap_areas_lose_their_paths() {
        let text = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n\
            /dev/nvme0n1p3                          partition\t16777212\t1024\t\t-2\n\
            /home/someone/swap\\040file             file\t\t1048572\t\t2097152\t\t-3\n\
            /dev/zram0                              zram\t\t4194300\t\t0\t\t100\n\
            short line\n";
        let s = parse_swaps(text);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].label, "partition 1");
        assert_eq!(s[0].size, 16_777_212 * 1024);
        assert_eq!(s[0].used, 1024 * 1024);
        assert_eq!(s[1].label, "file 2");
        assert_eq!(s[1].used, s[1].size, "use never exceeds size");
        assert_eq!(s[2].label, "swap 3");
        let all: String = s.iter().map(|x| x.label.clone()).collect();
        assert!(!all.contains('/'), "{all}");
        assert!(parse_swaps("").is_empty());
        assert!(parse_swaps("Filename Type Size Used Priority\n").is_empty());
    }

    /// A disposable directory, removed when the test ends.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("hogwatch-memory-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn file(&self, rel: &str, text: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn amd_cards_report_vram_and_gtt_and_skip_other_vendors() {
        let fx = Fixture::new("drm");
        for (card, vendor) in [
            ("card0", "0x1002"),
            ("card1", "0x10de"),
            ("card0-DP-1", "0x1002"),
        ] {
            fx.file(&format!("{card}/device/vendor"), vendor);
        }
        fx.file("card0/device/mem_info_vram_used", "1073741824\n");
        fx.file("card0/device/mem_info_vram_total", "25753026560\n");
        fx.file("card0/device/mem_info_gtt_used", "999\n");
        fx.file("card0/device/mem_info_gtt_total", "100\n");
        fx.file("card0/device/product_name", "Radeon\u{202e} Test\n");
        fx.file("card1/device/mem_info_vram_total", "1\n");
        let gpus = amd_cards(&fx.0);
        assert_eq!(gpus.len(), 1);
        let g = &gpus[0];
        assert_eq!(g.dedicated_used, Some(1 << 30));
        assert_eq!(g.dedicated_total, Some(25_753_026_560));
        assert_eq!(
            (g.shared_used, g.shared_total),
            (None, None),
            "used > total is invalid"
        );
        assert!(!g.name.contains('\u{202e}'), "{}", g.name);
        assert!(amd_cards(&fx.0.join("missing")).is_empty());
    }

    #[test]
    fn a_fixture_system_collects_and_rates_follow() {
        let fx = Fixture::new("proc");
        fx.file("proc/meminfo", MEMINFO);
        fx.file("proc/vmstat", VMSTAT_A);
        fx.file(
            "proc/swaps",
            "Filename Type Size Used Priority\n/x partition 8 4 -2\n",
        );
        let mut c = Collector::at(&fx.0.join("proc"), &fx.0.join("drm"));
        let first = c.collect(&MemStats::default());
        assert_eq!(first.rates, Rates::default(), "no rates from one sample");
        assert_eq!(first.swap[0].used, 4096);
        fx.file("proc/vmstat", VMSTAT_B);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let second = c.collect(&MemStats::default());
        assert!(second.rates.hard_faults.is_some_and(|r| r > 0.));
    }
}
