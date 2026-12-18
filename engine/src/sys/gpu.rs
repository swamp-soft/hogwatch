//! Per-process GPU engine use and VRAM via the documented PDH "GPU Engine" / "GPU Process Memory"
//! counter sets (the same data Task Manager shows), plus adapter totals from DXGI.
//!
//! Driver quirk handled here: some GPU drivers report impossible per-process `Dedicated Usage` values
//! (hundreds of GB while the adapter holds only a few GB in use). A process cannot hold more dedicated
//! memory than its adapter has in use (plus a small intra-collection slack), so any such value is reported
//! as `None` (unknown) while keeping the raw value for inspection.

use std::collections::HashMap;

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use windows::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::core::{PCWSTR, w};

use super::utf16z_within;

const PDH_FMT_NOCAP100: u32 = 0x0000_8000;
const PDH_CSTATUS_VALID_DATA: u32 = 0;
const PDH_CSTATUS_NEW_DATA: u32 = 1;
/// Hard ceiling on the reusable PDH array buffer (64 MiB).
const MAX_PDH_BYTES: usize = 64 << 20;

pub use crate::model::{EngineType, GpuProc, GpuTotals};

/// Owns the PDH query. Not `Send` (PDH handles are raw pointers): create it on the sampler thread.
#[derive(Debug)]
pub struct GpuSampler {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    proc_dedicated: PDH_HCOUNTER,
    adapter_dedicated: PDH_HCOUNTER,
    buf: Vec<u64>,
    primary_luid: u64,
    primary_name: String,
    primary_total: u64,
    engine_sums: HashMap<(u64, u32), f32>,
    adapter_used: HashMap<u64, u64>,
    name_buf: String,
    pub per_pid: HashMap<u32, GpuProc>,
    pub totals: GpuTotals,
    primed: bool,
}

impl GpuSampler {
    pub fn new() -> Option<Self> {
        let (primary_luid, primary_name, primary_total) = primary_adapter().unwrap_or_default();
        let mut query = PDH_HQUERY::default();
        // SAFETY: FFI; out-pointer is a live local.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: PCWSTR| -> Option<PDH_HCOUNTER> {
            let mut c = PDH_HCOUNTER::default();
            // SAFETY: valid open query; path is a static wide string; out-pointer is a live local.
            (unsafe { PdhAddEnglishCounterW(query, path, 0, &mut c) } == 0).then_some(c)
        };
        let engine = add(w!("\\GPU Engine(*)\\Utilization Percentage"));
        let proc_dedicated = add(w!("\\GPU Process Memory(*)\\Dedicated Usage"));
        let adapter_dedicated = add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage"));
        let (Some(engine), Some(proc_dedicated), Some(adapter_dedicated)) =
            (engine, proc_dedicated, adapter_dedicated)
        else {
            // SAFETY: closing the query we opened.
            unsafe { PdhCloseQuery(query) };
            return None;
        };
        Some(Self {
            query,
            engine,
            proc_dedicated,
            adapter_dedicated,
            buf: Vec::new(),
            primary_luid,
            primary_name,
            primary_total,
            engine_sums: HashMap::with_capacity(64),
            adapter_used: HashMap::with_capacity(4),
            name_buf: String::with_capacity(96),
            per_pid: HashMap::with_capacity(256),
            totals: GpuTotals::default(),
            primed: false,
        })
    }

    /// Collect one sample. Utilisation is a rate, so the first call only primes it.
    pub fn sample(&mut self) {
        // SAFETY: valid query handle owned by self.
        let st = unsafe { PdhCollectQueryData(self.query) };
        self.per_pid.clear();
        self.engine_sums.clear();
        if st != 0 {
            self.totals = GpuTotals::default();
            self.primed = false;
            return;
        }
        let primed = std::mem::replace(&mut self.primed, true);

        // Adapter dedicated usage first: it bounds the per-process values.
        let mut adapter_used = std::mem::take(&mut self.adapter_used);
        adapter_used.clear();
        let primary = self.primary_luid;
        let mut buf = std::mem::take(&mut self.buf);
        let mut name_buf = std::mem::take(&mut self.name_buf);
        let mut peak_bytes = 0usize;

        peak_bytes = peak_bytes.max(for_each_item(
            self.adapter_dedicated,
            PDH_FMT_LARGE,
            &mut buf,
            &mut name_buf,
            |name, v| {
                if let Some(luid) = parse_luid(name)
                    && v.is_finite()
                    && v >= 0.0
                {
                    adapter_used.insert(luid, v as u64);
                }
            },
        ));
        let primary = if primary == 0 {
            adapter_used.keys().copied().max().unwrap_or(0)
        } else {
            primary
        };
        let per_pid = &mut self.per_pid;
        let primary_total = self.primary_total;
        // Absorbs allocation between the adapter and per-process reads of one collection while still rejecting
        // the multi-x driver errors this bound exists for.
        const SLACK: u64 = 64 << 20;

        peak_bytes = peak_bytes.max(for_each_item(
            self.proc_dedicated,
            PDH_FMT_LARGE,
            &mut buf,
            &mut name_buf,
            |name, v| {
                let (Some(pid), Some(luid)) = (parse_pid(name), parse_luid(name)) else {
                    return;
                };
                let raw = if v.is_finite() { v.max(0.0) as u64 } else { 0 };
                // Fail closed: without a known adapter total a nonzero value cannot be checked.
                let bound = match adapter_used.get(&luid) {
                    Some(&used) => Some(used.saturating_add(SLACK)),
                    None if luid == primary && primary_total > 0 => Some(primary_total),
                    None => None,
                };
                let e = per_pid.entry(pid).or_default();
                e.vram_raw = e.vram_raw.saturating_add(raw);
                // Once any adapter's value is impossible, the process total is unknown.
                e.vram_impossible |= bound.map_or(raw > 0, |b| raw > b);
            },
        ));
        for e in per_pid.values_mut() {
            e.vram = (!e.vram_impossible).then_some(e.vram_raw);
        }

        if primed {
            let sums = &mut self.engine_sums;
            peak_bytes = peak_bytes.max(for_each_item(
                self.engine,
                PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100),
                &mut buf,
                &mut name_buf,
                |name, v| {
                    let (Some(pid), Some(luid), Some(eng)) =
                        (parse_pid(name), parse_luid(name), parse_eng(name))
                    else {
                        return;
                    };
                    if !v.is_finite() || v < 0.0 {
                        return; // Non-finite or negative: never let a bad sample poison the per-engine sums
                    }
                    let u = v.min(100.0) as f32;
                    *sums.entry((luid, eng)).or_insert(0.0) += u;
                    let e = per_pid.entry(pid).or_default();
                    if e.util.is_none_or(|peak| u > peak) {
                        e.util = Some(u);
                        e.engine = name
                            .rsplit_once("engtype_")
                            .map(|(_, t)| EngineType::parse(t))
                            .unwrap_or_default();
                    }
                },
            ));
        }

        // Release excess buffer memory after rare transient process storms.
        let cur_bytes = buf.capacity() * 8;
        if cur_bytes > (2 << 20) && peak_bytes > 0 && cur_bytes > peak_bytes.saturating_mul(4) {
            let target_u64s = (peak_bytes.saturating_mul(2)).div_ceil(8) + 512;
            buf.truncate(target_u64s);
            buf.shrink_to_fit();
        }
        self.buf = buf;
        self.name_buf = name_buf;

        let util = self
            .engine_sums
            .iter()
            .filter(|((luid, _), _)| *luid == primary)
            .map(|(_, v)| *v)
            .fold(0.0f32, f32::max)
            .min(100.0);
        self.totals.available = primed
            && adapter_used.contains_key(&primary)
            && self.engine_sums.keys().any(|(luid, _)| *luid == primary);
        if self.totals.adapter_name.is_empty() {
            self.totals.adapter_name.clone_from(&self.primary_name);
        }
        self.totals.util = util;
        self.totals.vram_used = adapter_used.get(&primary).copied().unwrap_or(0);
        self.totals.vram_total = self.primary_total;
        self.adapter_used = adapter_used;
    }
}

impl Drop for GpuSampler {
    fn drop(&mut self) {
        // SAFETY: closing the query we opened; counters are freed with it.
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// Calls `f(instance_name, value)` for every valid item of a wildcard counter. Returns bytes used.
pub(crate) fn for_each_item(
    counter: PDH_HCOUNTER,
    fmt: PDH_FMT,
    buf: &mut Vec<u64>,
    name_buf: &mut String,
    mut f: impl FnMut(&str, f64),
) -> usize {
    const ITEM: usize = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    for _ in 0..3 {
        let cap = buf.len() * 8;
        let mut bytes = cap as u32;
        let mut count = 0u32;
        let ptr = if buf.is_empty() {
            None
        } else {
            Some(buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>())
        };
        // SAFETY: `buf` is valid for `bytes` bytes and 8-aligned; PDH writes items followed by their names.
        let st = unsafe { PdhGetFormattedCounterArrayW(counter, fmt, &mut bytes, &mut count, ptr) };
        if st == PDH_MORE_DATA {
            // Grow monotonically up to `MAX_PDH_BYTES`.
            let want_bytes = (bytes as usize).saturating_add(4096).min(MAX_PDH_BYTES);
            let want = want_bytes.div_ceil(8);
            if want <= buf.len() {
                return 0;
            }
            buf.resize(want, 0);
            continue;
        }
        if st != 0 {
            return 0;
        }
        // Trust nothing PDH reports beyond our buffer: the item array must fit, and every name must start and
        // terminate inside it (the buffer is reused, so a stale string could otherwise run past the end).
        let valid = if bytes == 0 {
            cap
        } else {
            (bytes as usize).min(cap)
        };
        let n = count as usize;
        if n.checked_mul(ITEM).is_none_or(|need| need > valid) {
            return 0;
        }
        let items = buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        for i in 0..n {
            // SAFETY: `i < n` and n items fit inside the initialised, 8-aligned buffer (checked above).
            let item = unsafe { &*items.add(i) };
            if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA
                && item.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA
            {
                continue;
            }
            let Some(wide) = utf16z_within(buf, valid, item.szName.0 as usize) else {
                continue;
            };
            name_buf.clear();
            name_buf.extend(char::decode_utf16(wide.iter().copied()).map(|c| c.unwrap_or('?')));
            // SAFETY: the union member matches the requested format.
            let v = unsafe {
                if fmt.0 & PDH_FMT_LARGE.0 != 0 {
                    item.FmtValue.Anonymous.largeValue as f64
                } else {
                    item.FmtValue.Anonymous.doubleValue
                }
            };
            f(name_buf, v);
        }
        return valid;
    }
    0
}

fn parse_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("pid_")?;
    let end = rest.find('_').unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// "…luid_0x00000000_0x000127C6…" -> 0x00000000_000127C6
pub(crate) fn parse_luid(name: &str) -> Option<u64> {
    let i = name.find("luid_0x")?;
    let rest = &name[i + 7..];
    let hi = u32::from_str_radix(rest.get(..8)?, 16).ok()?;
    let rest = rest.get(8..)?.strip_prefix("_0x")?;
    let lo = u32::from_str_radix(rest.get(..8)?, 16).ok()?;
    Some(((hi as u64) << 32) | lo as u64)
}

fn parse_eng(name: &str) -> Option<u32> {
    let i = name.find("_eng_")?;
    let rest = &name[i + 5..];
    let end = rest.find('_').unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// DXGI reports byte counts at pointer width, including cards with >4 GiB.
pub(crate) fn adapters() -> impl Iterator<Item = DXGI_ADAPTER_DESC1> {
    // SAFETY: DXGI supplies an owned interface, no COM apartment required.
    let factory: Option<IDXGIFactory1> = unsafe { CreateDXGIFactory1() }.ok();
    (0..32)
        .map_while(move |index| {
            // SAFETY: factory stays alive and iteration stops on the first error.
            unsafe { factory.as_ref()?.EnumAdapters1(index) }.ok()
        })
        .filter_map(|adapter| {
            // SAFETY: adapter owns a valid DXGI interface.
            let d = unsafe { adapter.GetDesc1() }.ok()?;
            (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0).then_some(d)
        })
}

pub(crate) fn description(d: &DXGI_ADAPTER_DESC1) -> String {
    let end = d
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(d.Description.len());
    String::from_utf16_lossy(&d.Description[..end])
        .trim()
        .to_string()
}

/// (luid, description, dedicated bytes) of the hardware adapter with the most dedicated VRAM.
fn primary_adapter() -> Option<(u64, String, u64)> {
    let mut best: Option<(u64, String, u64)> = None;
    for d in adapters() {
        let ded = d.DedicatedVideoMemory as u64;
        if best.as_ref().is_none_or(|b| ded > b.2) {
            let luid =
                ((d.AdapterLuid.HighPart as u32 as u64) << 32) | d.AdapterLuid.LowPart as u64;
            best = Some((luid, description(&d), ded));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_engine_instance_names() {
        let n = "pid_61728_luid_0x00000000_0x000127C6_phys_0_eng_3_engtype_VideoDecode";
        assert_eq!(parse_pid(n), Some(61728));
        assert_eq!(parse_luid(n), Some(0x127C6));
        assert_eq!(parse_eng(n), Some(3));
        assert_eq!(
            parse_luid("luid_0x00000001_0x0000ABCD_phys_0"),
            Some((1 << 32) | 0xABCD)
        );
        assert_eq!(parse_pid("luid_0x00000000_0x000127C6_phys_0"), None);
        assert_eq!(parse_eng("pid_1_luid_0x00000000_0x000127C6_phys_0"), None);
        assert_eq!(parse_luid("pid_1_luid_0xZZ"), None);
    }

    #[test]
    fn engine_type_names() {
        assert_eq!(EngineType::parse("3D"), EngineType::ThreeD);
        assert_eq!(EngineType::parse("Compute_1"), EngineType::Compute);
        assert_eq!(EngineType::parse("Security"), EngineType::Other);
    }

    #[test]
    fn live_sample_bounds_every_per_process_vram_by_adapter_usage() {
        let Some(mut g) = GpuSampler::new() else {
            return;
        }; // no GPU counters on this host
        g.sample();
        std::thread::sleep(std::time::Duration::from_millis(200));
        g.sample();
        if !g.totals.available {
            // Headless / GPU-less VM runners (e.g. GitHub Actions) may lack GPU engine counters.
            // A partial sample can provide per-process memory without a primary rate.
            return;
        }
        assert!((0.0..=100.0).contains(&g.totals.util));
        for (pid, p) in &g.per_pid {
            if let Some(v) = p.vram {
                assert!(!p.vram_impossible && v == p.vram_raw, "pid {pid} vram {v}");
            }
            assert!(p.util.is_none_or(|u| (0.0..=100.0).contains(&u)));
        }
    }
}
