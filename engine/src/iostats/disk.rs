//! Whole-disk throughput, operation rates, service time and busy share.
//! System-wide per physical disk. Per-process I/O stays in the process table.
use serde::Serialize;

use super::{HISTORY, delta, push};

/// Cumulative disk counters as the OS reports them. No serial numbers, paths or volume labels.
#[derive(Debug, Clone, Default)]
pub(crate) struct RawDisk {
    /// Stable OS identity, e.g. "disk0" or "nvme0n1". Never exported beyond `device`.
    pub key: String,
    /// "Disk 0" on Windows and macOS, the kernel name on Linux.
    pub device: String,
    /// The drive model when the OS reports one.
    pub model: Option<String>,
    /// "RAID" or "device mapper" for Linux software devices.
    pub kind: Option<&'static str>,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub reads: u64,
    pub writes: u64,
    /// Cumulative time spent on reads and writes, in microseconds, when reported.
    pub read_us: Option<u64>,
    pub write_us: Option<u64>,
    /// Cumulative time with at least one operation in flight, in microseconds.
    pub busy_us: Option<u64>,
    /// Operations in flight now.
    pub queue: Option<u32>,
    /// 2^32 when the operation counters are 32-bit, else 0.
    pub ops_modulus: u64,
    /// Device mapper or software RAID: its I/O also appears on the disks below it.
    pub stacked: bool,
}

#[derive(Debug, Clone, Serialize)]
/// One physical disk and its rates over the last interval.
pub struct Disk {
    #[serde(skip)]
    /// Stable OS identity while the disk exists. Never shown or exported.
    pub key: String,
    /// The OS device name: "Disk 0", "sda" or "disk0".
    pub device: String,
    /// The product name the device reports. Serial numbers are never read.
    pub model: Option<String>,
    /// The bus: "NVMe", "SATA", "USB" and so on, when known.
    pub kind: Option<&'static str>,
    /// Bytes per second over the last interval.
    pub read_bps: Option<f64>,
    /// Bytes written per second.
    pub write_bps: Option<f64>,
    /// Completed operations per second.
    pub read_iops: Option<f64>,
    /// Write operations completed per second.
    pub write_iops: Option<f64>,
    /// Average time per completed operation in the interval.
    pub read_latency_ms: Option<f32>,
    /// Average time per completed write.
    pub write_latency_ms: Option<f32>,
    /// Share of the interval with at least one operation in flight.
    pub busy_pct: Option<f32>,
    /// Requests in flight when sampled. Windows and Linux only.
    pub queue_depth: Option<u32>,
    /// Device mapper or software RAID, whose I/O also appears on the disks below it. Left out
    /// of the totals.
    pub stacked: bool,
    #[serde(skip)]
    /// Read throughput over time, newest last.
    pub read_history: Vec<f32>,
    #[serde(skip)]
    /// Write throughput over time, newest last.
    pub write_history: Vec<f32>,
    #[serde(skip)]
    prev: RawDisk,
}

impl Disk {
    pub(crate) fn new(raw: RawDisk) -> Self {
        Self {
            key: raw.key.clone(),
            device: raw.device.clone(),
            model: raw.model.clone(),
            kind: raw.kind,
            read_bps: None,
            write_bps: None,
            read_iops: None,
            write_iops: None,
            read_latency_ms: None,
            write_latency_ms: None,
            busy_pct: None,
            queue_depth: raw.queue,
            stacked: raw.stacked,
            read_history: Vec::with_capacity(HISTORY),
            write_history: Vec::with_capacity(HISTORY),
            prev: raw,
        }
    }

    /// The model when known, else the device name.
    pub fn label(&self) -> &str {
        self.model.as_deref().unwrap_or(&self.device)
    }

    pub(crate) fn update(&mut self, raw: RawDisk, secs: f64) {
        let p = &self.prev;
        let per_s = |d: Option<u64>| d.map(|d| d as f64 / secs);
        let reads = delta(p.reads, raw.reads, raw.ops_modulus);
        let writes = delta(p.writes, raw.writes, raw.ops_modulus);
        self.read_bps = per_s(delta(p.read_bytes, raw.read_bytes, 0));
        self.write_bps = per_s(delta(p.write_bytes, raw.write_bytes, 0));
        self.read_iops = per_s(reads);
        self.write_iops = per_s(writes);
        let latency = |prev: Option<u64>, cur: Option<u64>, ops: Option<u64>| {
            let us = delta(prev?, cur?, 0)?;
            let ops = ops.filter(|n| *n > 0)?;
            Some((us as f64 / ops as f64 / 1000.) as f32)
        };
        self.read_latency_ms = latency(p.read_us, raw.read_us, reads);
        self.write_latency_ms = latency(p.write_us, raw.write_us, writes);
        // Windows derives busy time from two clocks (query time less idle time), which can
        // step back a few microseconds on an idle disk. That is no busy time, not a reset.
        self.busy_pct = match (p.busy_us, raw.busy_us) {
            (Some(a), Some(b)) => {
                Some((b.saturating_sub(a) as f64 / (secs * 1e6) * 100.).clamp(0., 100.) as f32)
            }
            _ => None,
        };
        self.queue_depth = raw.queue;
        self.model.clone_from(&raw.model);
        push(&mut self.read_history, self.read_bps.unwrap_or(0.) as f32);
        push(&mut self.write_history, self.write_bps.unwrap_or(0.) as f32);
        self.prev = raw;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(bytes: u64, ops: u64, time_us: u64, busy_us: u64) -> RawDisk {
        RawDisk {
            key: "disk0".into(),
            device: "Disk 0".into(),
            model: Some("Fixture NVMe".into()),
            read_bytes: bytes,
            write_bytes: bytes / 2,
            reads: ops,
            writes: ops / 2,
            read_us: Some(time_us),
            write_us: Some(time_us),
            busy_us: Some(busy_us),
            queue: Some(2),
            ops_modulus: 1 << 32,
            ..RawDisk::default()
        }
    }

    #[test]
    fn throughput_iops_latency_and_busy_come_from_deltas() {
        let mut d = Disk::new(raw(0, 0, 0, 0));
        d.update(raw(200_000_000, 2_000, 4_000_000, 500_000), 2.0);
        assert_eq!(d.read_bps, Some(100_000_000.));
        assert_eq!(d.write_bps, Some(50_000_000.));
        assert_eq!(d.read_iops, Some(1_000.));
        // 4 s of read time over 2,000 reads is 2 ms each.
        assert_eq!(d.read_latency_ms, Some(2.));
        assert_eq!(d.write_latency_ms, Some(4.));
        assert_eq!(d.busy_pct, Some(25.));
        assert_eq!(d.label(), "Fixture NVMe");
        // No completed operations: no latency rather than zero.
        d.update(raw(200_000_000, 2_000, 4_000_000, 500_000), 1.0);
        assert_eq!(d.read_iops, Some(0.));
        assert_eq!(d.read_latency_ms, None);
        // Busy time that steps back on an idle disk reads as idle, not as missing.
        d.update(raw(200_000_000, 2_000, 4_000_000, 499_990), 1.0);
        assert_eq!(d.busy_pct, Some(0.));
    }

    #[test]
    fn a_wrapped_operation_counter_still_counts_and_a_reset_skips() {
        let near = u64::from(u32::MAX) - 9;
        let mut d = Disk::new(raw(0, near, 0, 0));
        d.update(raw(0, 10, 0, 0), 1.0);
        assert_eq!(d.read_iops, Some(20.));
        let mut r = Disk::new(raw(1_000, 10, 0, 0));
        r.update(raw(10, 10, 0, 0), 1.0);
        assert_eq!(r.read_bps, None);
        assert_eq!(r.read_history, [0.]);
    }
}
