//! Pure conversions of Darwin memory statistics, kept apart from the FFI in `macos.rs` so the
//! arithmetic is tested on every platform.

use super::{Detail, GpuMemory, Rates, Swap, rate, rate_scaled};

/// The `vm_statistics64` fields this module uses, in pages or events. A field is `None` when the
/// kernel's reported revision does not include it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VmCounts {
    /// Wired (non-pageable) pages: kernel and locked memory.
    pub wired: Option<u64>,
    /// Pages the owner marked purgeable.
    pub purgeable: Option<u64>,
    /// File-backed (external) pages: the file cache.
    pub file_backed: Option<u64>,
    /// Pages the compressor occupies.
    pub compressor: Option<u64>,
    /// Cumulative page faults.
    pub faults: Option<u64>,
    /// Cumulative pages read in from a pager (files).
    pub pageins: Option<u64>,
    /// Cumulative pages written out to a pager.
    pub pageouts: Option<u64>,
    /// Cumulative compressed pages read back from swap.
    pub swapins: Option<u64>,
    /// Cumulative compressed pages written to swap.
    pub swapouts: Option<u64>,
    /// Cumulative pages compressed.
    pub compressions: Option<u64>,
    /// Cumulative pages decompressed.
    pub decompressions: Option<u64>,
    /// Cumulative object cache lookups.
    pub lookups: Option<u64>,
    /// Cumulative object cache hits.
    pub hits: Option<u64>,
}

fn bytes(pages: Option<u64>, page: u64) -> Option<u64> {
    pages.map(|p| p.saturating_mul(page))
}

/// Fill the size fields Darwin reports: the file cache, purgeable memory, wired kernel memory and
/// the compressor.
pub(crate) fn apply(v: &VmCounts, page: u64, d: &mut Detail) {
    if let Some(b) = bytes(v.file_backed, page) {
        d.cache.insert("file_backed", b);
    }
    if let Some(b) = bytes(v.purgeable, page) {
        d.cache.insert("purgeable", b);
    }
    // Activity Monitor's "Cached Files" is file-backed plus purgeable memory.
    if let (Some(f), Some(p)) = (bytes(v.file_backed, page), bytes(v.purgeable, page)) {
        d.cache.insert("cached", f.saturating_add(p));
    }
    if let Some(b) = bytes(v.wired, page) {
        d.kernel.insert("wired", b);
    }
    d.compressed = bytes(v.compressor, page);
}

/// Rates between two readings `secs` apart. Swap traffic is compressed pages moving to and from
/// the swap files; file page-ins fill the cache and page-outs write it back.
pub(crate) fn rates(old: &VmCounts, new: &VmCounts, secs: f64, page: u64) -> Rates {
    let lookups = rate(old.lookups, new.lookups, secs);
    let hits = rate(old.hits, new.hits, secs);
    Rates {
        faults: rate(old.faults, new.faults, secs),
        hard_faults: rate(old.pageins, new.pageins, secs),
        page_in_bytes: rate_scaled(old.swapins, new.swapins, secs, page),
        page_out_bytes: rate_scaled(old.swapouts, new.swapouts, secs, page),
        cache_fill_bytes: rate_scaled(old.pageins, new.pageins, secs, page),
        writeback_bytes: rate_scaled(old.pageouts, new.pageouts, secs, page),
        cache_hit_ratio: match (lookups, hits) {
            (Some(l), Some(h)) if l > 0. => Some((h / l).clamp(0., 1.)),
            _ => None,
        },
        compressions: rate(old.compressions, new.compressions, secs),
        decompressions: rate(old.decompressions, new.decompressions, secs),
        ..Rates::default()
    }
}

/// `struct xsw_usage` from `sysctl vm.swapusage`: total, available and used bytes as native
/// `u64`, then the page size and an encryption flag. Darwin manages swap as one pool of files.
pub(crate) fn parse_swapusage(raw: &[u8]) -> Option<Swap> {
    let word = |i: usize| -> Option<u64> {
        Some(u64::from_ne_bytes(
            raw.get(i * 8..i * 8 + 8)?.try_into().ok()?,
        ))
    };
    let (total, used) = (word(0)?, word(2)?);
    (total > 0).then(|| Swap {
        label: "swap".into(),
        size: total,
        used: used.min(total),
        peak: None,
    })
}

/// GPU memory from an `IOAccelerator` service's `PerformanceStatistics`, looked up by key.
/// Apple silicon reports the unified memory the GPU uses (`In use system memory`); Macs with
/// AMD graphics report dedicated memory (`vramUsedBytes`, `vramFreeBytes`). `shared_total` is
/// the Metal working-set limit of a unified-memory device.
pub(crate) fn accelerator(
    name: String,
    shared_total: Option<u64>,
    stat: impl Fn(&str) -> Option<u64>,
) -> Option<GpuMemory> {
    let shared_used = stat("In use system memory");
    let used = stat("vramUsedBytes");
    let free = stat("vramFreeBytes");
    let dedicated_total = used
        .zip(free)
        .and_then(|(u, f)| u.checked_add(f))
        .filter(|&t| t > 0);
    (shared_used.is_some() || used.is_some()).then(|| GpuMemory {
        name,
        dedicated_used: used,
        dedicated_total,
        shared_used,
        shared_total: shared_used.and(shared_total),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(scale: u64) -> VmCounts {
        VmCounts {
            wired: Some(1000),
            purgeable: Some(10),
            file_backed: Some(500),
            compressor: Some(200),
            faults: Some(10_000 * scale),
            pageins: Some(100 * scale),
            pageouts: Some(10 * scale),
            swapins: Some(scale),
            swapouts: Some(2 * scale),
            compressions: Some(50 * scale),
            decompressions: Some(40 * scale),
            lookups: Some(1_000 * scale),
            hits: Some(900 * scale),
        }
    }

    #[test]
    fn sizes_cover_cache_wired_and_the_compressor() {
        let mut d = Detail::default();
        apply(&counts(1), 16384, &mut d);
        assert_eq!(d.cache["cached"], 510 * 16384);
        assert_eq!(d.kernel["wired"], 1000 * 16384);
        assert_eq!(d.compressed, Some(200 * 16384));
        let mut empty = Detail::default();
        apply(&VmCounts::default(), 16384, &mut empty);
        assert!(
            empty.cache.is_empty() && empty.compressed.is_none(),
            "older revision"
        );
    }

    #[test]
    fn rates_follow_counters_and_skip_resets() {
        let r = rates(&counts(1), &counts(3), 2., 16384);
        assert_eq!(r.faults, Some(10_000.));
        assert_eq!(r.hard_faults, Some(100.));
        assert_eq!(r.page_in_bytes, Some(16384.));
        assert_eq!(r.page_out_bytes, Some(2. * 16384.));
        assert_eq!(r.writeback_bytes, Some(10. * 16384.));
        assert_eq!(r.cache_hit_ratio, Some(0.9));
        assert_eq!(r.compressions, Some(50.));
        let back = rates(&counts(3), &counts(1), 2., 16384);
        assert_eq!((back.faults, back.cache_hit_ratio), (None, None));
        let idle = rates(&counts(1), &counts(1), 2., 16384);
        assert_eq!(idle.cache_hit_ratio, None, "no lookups, no ratio");
    }

    #[test]
    fn swapusage_reads_the_struct_and_rejects_short_input() {
        let mut raw = Vec::new();
        for v in [8u64 << 30, 6 << 30, 2 << 30] {
            raw.extend_from_slice(&v.to_ne_bytes());
        }
        raw.extend_from_slice(&[0; 8]);
        let s = parse_swapusage(&raw).unwrap();
        assert_eq!((s.size, s.used), (8 << 30, 2 << 30));
        assert!(parse_swapusage(&raw[..20]).is_none(), "truncated");
        assert!(parse_swapusage(&[0; 32]).is_none(), "no swap yet");
    }

    #[test]
    fn accelerators_report_unified_or_dedicated_memory() {
        let apple = accelerator("Apple M3 Pro".into(), Some(24 << 30), |k| {
            (k == "In use system memory").then_some(3 << 30)
        })
        .unwrap();
        assert_eq!(apple.shared_used, Some(3 << 30));
        assert_eq!(apple.shared_total, Some(24 << 30));
        assert_eq!(apple.dedicated_total, None);
        let amd = accelerator("AMD Radeon Pro".into(), None, |k| match k {
            "vramUsedBytes" => Some(1 << 30),
            "vramFreeBytes" => Some(7 << 30),
            _ => None,
        })
        .unwrap();
        assert_eq!(amd.dedicated_total, Some(8 << 30));
        assert_eq!(amd.shared_total, None);
        let empty =
            accelerator("idle".into(), None, |k| k.starts_with("vram").then_some(0)).unwrap();
        assert_eq!(empty.dedicated_total, None, "a zero-sized pool is no pool");
        assert!(accelerator("none".into(), Some(1), |_| None).is_none());
    }
}
