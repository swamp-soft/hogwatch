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
}

impl Default for Demand {
    fn default() -> Self {
        Self {
            millicores: 1000,
            memory_mib: 1024,
            vram_mib: 0,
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
    }

    pub fn from_fields(cores: &str, memory: &str, vram: &str) -> Result<Self, &'static str> {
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
        })
    }
}

/// Omitted fields retain their current values inside the writer lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DemandUpdate {
    pub millicores: Option<u32>,
    pub memory_mib: Option<u32>,
    pub vram_mib: Option<u32>,
}

impl From<Demand> for DemandUpdate {
    fn from(d: Demand) -> Self {
        Self {
            millicores: Some(d.millicores),
            memory_mib: Some(d.memory_mib),
            vram_mib: Some(d.vram_mib),
        }
    }
}

impl DemandUpdate {
    pub(super) fn apply(self, current: Demand) -> Option<Demand> {
        let d = Demand {
            millicores: self.millicores.unwrap_or(current.millicores),
            memory_mib: self.memory_mib.unwrap_or(current.memory_mib),
            vram_mib: self.vram_mib.unwrap_or(current.vram_mib),
        };
        d.valid().then_some(d)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Available {
    pub millicores: Option<u64>,
    pub memory_mib: Option<u64>,
    pub vram_mib: Option<u64>,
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
            vram_mib: (gpu.available && gpu.vram_total > 0)
                .then(|| gpu.vram_total.checked_sub(gpu.vram_used).map(|v| v / MIB))
                .flatten(),
        };
        let reserve = Demand {
            millicores: (n * 100).min(1000) as u32,
            memory_mib: (mem.phys_total / MIB / 10).min(1024) as u32,
            vram_mib: 0,
        };
        let mut claimed = Demand {
            millicores: 0,
            memory_mib: 0,
            vram_mib: 0,
        };
        for job in queue.jobs().iter().filter(|j| j.lease.is_some()) {
            // At most 128 validated tasks. Even 128 × 16 TiB fits in u32 MiB.
            claimed.millicores += job.demand.millicores;
            claimed.memory_mib += job.demand.memory_mib;
            claimed.vram_mib += job.demand.vram_mib;
        }
        let usable = |n: Option<u64>, pad: u32, active: u32| {
            n.map(|v| v.saturating_sub(u64::from(pad) + u64::from(active)))
        };
        let available = Available {
            millicores: usable(observed.millicores, reserve.millicores, claimed.millicores),
            memory_mib: usable(observed.memory_mib, reserve.memory_mib, claimed.memory_mib),
            vram_mib: usable(observed.vram_mib, reserve.vram_mib, claimed.vram_mib),
        };
        Self {
            observed,
            reserve,
            claimed,
            available,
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
        ] {
            if key == "vram" && cost == 0 {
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
