//! Integer resource accounting. Estimates deliberately count outstanding claims
//! against observed headroom even if their workloads have already started.
use super::Queue;
use crate::model::Frame;
use serde::{Deserialize, Serialize};

pub const MIB: u64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Demand {
    pub millicores: u32,
    pub memory_mib: u32,
    pub vram_mib: u32,
    #[serde(default, skip_serializing_if = "zero")]
    pub gpu_pct: u32,
}

fn zero(n: &u32) -> bool {
    *n == 0
}

impl Default for Demand {
    fn default() -> Self {
        Self {
            millicores: 1000,
            memory_mib: 1024,
            vram_mib: 0,
            gpu_pct: 0,
        }
    }
}

pub(super) fn parse_cores(s: &str) -> Option<u32> {
    let (whole, fraction) = match s.split_once('.') {
        Some((a, b)) if (1..=3).contains(&b.len()) => (a, b),
        Some(_) => return None,
        None => (s, ""),
    };
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let scaled = whole.parse::<u32>().ok()?.checked_mul(1000)?;
    let frac: u32 = format!("{fraction:0<3}").parse().ok()?;
    scaled
        .checked_add(frac)
        .filter(|n| (1..=1_024_000).contains(n))
}

impl Demand {
    pub(super) fn valid(self) -> bool {
        (1..=1_024_000).contains(&self.millicores)
            && (1..=16_777_216).contains(&self.memory_mib)
            && self.vram_mib <= 16_777_216
            && self.gpu_pct <= 100
    }

    pub fn from_fields(
        cores: &str,
        memory: &str,
        vram: &str,
        gpu: &str,
    ) -> Result<Self, &'static str> {
        let millicores = parse_cores(cores).ok_or("Cores must be 0.001 to 1024")?;
        let memory_mib = memory
            .parse()
            .ok()
            .filter(|n| (1..=16_777_216).contains(n))
            .ok_or("RAM must be 1 to 16777216 MiB")?;
        let vram_mib = vram
            .parse()
            .ok()
            .filter(|n: &u32| *n <= 16_777_216)
            .ok_or("VRAM must be 0 to 16777216 MiB")?;
        Ok(Self {
            millicores,
            memory_mib,
            vram_mib,
            gpu_pct: gpu
                .parse()
                .ok()
                .filter(|n: &u32| *n <= 100)
                .ok_or("GPU must be 0 to 100 percent")?,
        })
    }
}

/// Omitted fields retain their current values inside the writer lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DemandUpdate {
    pub millicores: Option<u32>,
    pub memory_mib: Option<u32>,
    pub vram_mib: Option<u32>,
    pub gpu_pct: Option<u32>,
}

impl From<Demand> for DemandUpdate {
    fn from(d: Demand) -> Self {
        Self {
            millicores: Some(d.millicores),
            memory_mib: Some(d.memory_mib),
            vram_mib: Some(d.vram_mib),
            gpu_pct: Some(d.gpu_pct),
        }
    }
}

impl DemandUpdate {
    pub(super) fn apply(self, current: Demand) -> Option<Demand> {
        let d = Demand {
            millicores: self.millicores.unwrap_or(current.millicores),
            memory_mib: self.memory_mib.unwrap_or(current.memory_mib),
            vram_mib: self.vram_mib.unwrap_or(current.vram_mib),
            gpu_pct: self.gpu_pct.unwrap_or(current.gpu_pct),
        };
        d.valid().then_some(d)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Available {
    pub millicores: Option<u64>,
    pub memory_mib: Option<u64>,
    pub vram_mib: Option<u64>,
    pub gpu_pct: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Capacity {
    pub observed: Available,
    pub reserve: Demand,
    pub claimed: Demand,
    pub available: Available,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Estimate {
    pub per_slot: Demand,
    pub slots: Option<u64>,
    pub limiting: &'static str,
}

/// Independent CPU + RAM and GPU + VRAM estimates, and their intersection.
/// The reference GPU budget is a preview only. Claims always use the job's
/// explicit costs, so CPU-only jobs still work without an accelerator.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SlotComparison {
    pub cpu: Option<u64>,
    pub gpu: Option<u64>,
    pub combined: Option<u64>,
    pub gpu_pct: u32,
    pub vram_mib: u32,
}

impl Capacity {
    pub fn from_frame(f: &Frame, queue: &Queue) -> Self {
        let n = u64::from(f.logical_cpus);
        let mem = &f.mem;
        let gpu = &f.gpu;
        let observed = Available {
            millicores: (n > 0 && (0.0..=1.).contains(&f.cpu))
                .then(|| ((1. - f64::from(f.cpu)) * n as f64 * 1000.).floor() as u64),
            memory_mib: (mem.phys_total > 0 && mem.phys_avail <= mem.phys_total)
                .then_some(mem.phys_avail / MIB),
            gpu_pct: (gpu.available && (0.0..=100.0).contains(&gpu.util))
                .then(|| (100.0 - f64::from(gpu.util)).floor() as u64),
            vram_mib: (gpu.available && gpu.vram_total > 0)
                .then(|| gpu.vram_total.checked_sub(gpu.vram_used).map(|v| v / MIB))
                .flatten(),
        };
        let reserve = Demand {
            millicores: (n * 100).min(1000) as u32,
            memory_mib: (mem.phys_total / MIB / 10).min(1024) as u32,
            vram_mib: 0,
            gpu_pct: 5,
        };
        let mut claimed = Demand {
            millicores: 0,
            memory_mib: 0,
            vram_mib: 0,
            gpu_pct: 0,
        };
        for job in queue.jobs().iter().filter(|j| j.lease.is_some()) {
            // At most 128 validated tasks. Even 128 × 16 TiB fits in u32 MiB.
            claimed.millicores += job.demand.millicores;
            claimed.memory_mib += job.demand.memory_mib;
            claimed.vram_mib += job.demand.vram_mib;
            claimed.gpu_pct += job.demand.gpu_pct;
        }
        let usable = |n: Option<u64>, pad: u32, active: u32| {
            n.map(|v| v.saturating_sub(u64::from(pad) + u64::from(active)))
        };
        let available = Available {
            millicores: usable(observed.millicores, reserve.millicores, claimed.millicores),
            memory_mib: usable(observed.memory_mib, reserve.memory_mib, claimed.memory_mib),
            vram_mib: usable(observed.vram_mib, reserve.vram_mib, claimed.vram_mib),
            gpu_pct: usable(observed.gpu_pct, reserve.gpu_pct, claimed.gpu_pct),
        };
        Self {
            observed,
            reserve,
            claimed,
            available,
        }
    }

    pub fn compare(&self, cost: Demand) -> SlotComparison {
        let cpu = self
            .estimate(Demand {
                vram_mib: 0,
                gpu_pct: 0,
                ..cost
            })
            .slots;
        let (gpu_pct, vram_mib) = if cost.gpu_pct == 0 && cost.vram_mib == 0 {
            (20, 2048)
        } else {
            (cost.gpu_pct, cost.vram_mib)
        };
        let a = self.available;
        let mut gpu = Some(u64::MAX);
        for (amount, need) in [(a.gpu_pct, gpu_pct), (a.vram_mib, vram_mib)] {
            if need > 0 {
                gpu = gpu.zip(amount).map(|(n, v)| n.min(v / u64::from(need)));
            }
        }
        SlotComparison {
            cpu,
            gpu,
            combined: cpu.zip(gpu).map(|(a, b)| a.min(b)),
            gpu_pct,
            vram_mib,
        }
    }

    pub fn estimate(&self, per_slot: Demand) -> Estimate {
        let a = self.available;
        let mut slots = u64::MAX;
        let mut limiting = "cpu";
        for (key, amount, cost) in [
            ("cpu", a.millicores, per_slot.millicores),
            ("memory", a.memory_mib, per_slot.memory_mib),
            ("vram", a.vram_mib, per_slot.vram_mib),
            ("gpu", a.gpu_pct, per_slot.gpu_pct),
        ] {
            if matches!(key, "vram" | "gpu") && cost == 0 {
                continue;
            }
            let Some(n) = amount.and_then(|v| v.checked_div(u64::from(cost))) else {
                return Estimate {
                    per_slot,
                    slots: None,
                    limiting: key,
                };
            };
            if n < slots {
                limiting = key;
                slots = n;
            }
        }
        Estimate {
            per_slot,
            slots: Some(slots),
            limiting,
        }
    }
}
