//! Network and disk performance: throughput first, then operation rates, latency probes,
//! TCP health and Wi-Fi link quality. Counters are read on a worker thread like the sensors,
//! so process sampling, rendering and shutdown never wait for them.
//!
//! Privacy: no address of this machine, no per-connection or per-process data, no SSID, BSSID,
//! MAC, serial number, volume label or path. Probe targets are named by role. Only a target the
//! user typed appears as typed. Probes are the only traffic Hogwatch sends: one small echo per
//! second per target, and only while a view or an export is asking for samples.
use crate::clock::{Instant, SystemTime, UNIX_EPOCH};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Duration;

use serde::Serialize;

#[cfg(any(target_os = "macos", test))]
mod bsd;
mod demo;
mod disk;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod net;
#[cfg(any(target_os = "linux", test))]
mod nl80211;
pub mod probe;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use demo::Demo;
pub use disk::Disk;
pub use net::{Interface, Media, Tcp, Wifi};
pub use probe::{Health, Method, Role, Snapshot as Probe};

pub(crate) const HISTORY: usize = 120;
const TIMEOUT: Duration = Duration::from_secs(8);
/// Rediscover the gateway and resolver this often, so a new network is followed.
const REDISCOVER: Duration = Duration::from_secs(30);

/// Counter change between two samples. `modulus` is 2^32 for 32-bit counters, which may wrap
/// once. For 64-bit counters (modulus 0) a decrease means a reset, and the interval is skipped.
pub(crate) fn delta(prev: u64, cur: u64, modulus: u64) -> Option<u64> {
    if cur >= prev {
        Some(cur - prev)
    } else if modulus != 0 && prev < modulus && cur < modulus {
        Some(modulus - prev + cur)
    } else {
        None
    }
}

pub(crate) fn push(history: &mut Vec<f32>, value: f32) {
    if history.len() == HISTORY {
        history.remove(0);
    }
    history.push(value);
}

/// Everything one collection reads from the OS.
#[derive(Debug, Default)]
pub(crate) struct Raw {
    pub interfaces: Vec<net::RawInterface>,
    /// One entry per address family that reports TCP counters.
    pub tcp: Vec<net::RawTcp>,
    pub wifi: Vec<Wifi>,
    pub disks: Vec<disk::RawDisk>,
}

#[cfg(target_os = "linux")]
use linux::Collector;
#[cfg(target_os = "macos")]
use macos::Collector;
#[cfg(windows)]
use windows::Collector;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
#[derive(Default)]
struct Collector;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
impl Collector {
    fn collect(&mut self) -> Raw {
        Raw::default()
    }
    fn targets(&mut self) -> Vec<probe::Spec> {
        Vec::new()
    }
}

fn prober() -> Box<dyn probe::Prober> {
    #[cfg(windows)]
    {
        Box::new(windows::Icmp::default())
    }
    #[cfg(unix)]
    {
        Box::new(unix::Icmp::default())
    }
    #[cfg(not(any(windows, unix)))]
    {
        struct None_;
        impl probe::Prober for None_ {
            fn probe(&mut self, _: std::net::IpAddr, _: u16, _: Duration) -> probe::Outcome {
                probe::Outcome::Lost
            }
            fn method(&self) -> Method {
                Method::Tcp
            }
        }
        Box::new(None_)
    }
}

/// Totals across physical interfaces and all disks: the headline numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Totals {
    /// Received bits per second.
    pub net_rx_bps: Option<f64>,
    /// Sent bits per second.
    pub net_tx_bps: Option<f64>,
    /// Bytes read per second.
    pub disk_read_bps: Option<f64>,
    /// Bytes written per second.
    pub disk_write_bps: Option<f64>,
    /// Read operations per second.
    pub disk_read_iops: Option<f64>,
    /// Write operations per second.
    pub disk_write_iops: Option<f64>,
}

#[derive(Debug, Default)]
/// Everything the I/O page shows, updated once per sample.
pub struct Dashboard {
    /// Interfaces that are up, physical first.
    pub interfaces: Vec<Interface>,
    /// Physical disks.
    pub disks: Vec<Disk>,
    /// TCP rates once two samples exist.
    pub tcp: Option<Tcp>,
    /// Wi-Fi link quality per radio.
    pub wifi: Vec<Wifi>,
    /// Latency targets, while probes run.
    pub probes: Vec<Probe>,
    /// Headline totals.
    pub totals: Totals,
    /// Samples since the view started or was reset.
    pub samples: u64,
    /// Totals over time, for tiles and section headers.
    pub rx_history: Vec<f32>,
    /// Sent bits per second over time.
    pub tx_history: Vec<f32>,
    /// Bytes read per second over time.
    pub read_history: Vec<f32>,
    /// Bytes written per second over time.
    pub write_history: Vec<f32>,
    last: Option<Instant>,
    last_tcp: Vec<net::RawTcp>,
}

fn sum(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    values.fold(None, |acc, v| match (acc, v) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    })
}

impl Dashboard {
    /// Interfaces that carry the machine's own traffic. Virtual switches and tunnels repeat it.
    pub fn physical(&self) -> impl Iterator<Item = &Interface> {
        self.interfaces.iter().filter(|i| !i.virtual_)
    }

    /// The physical interface moving the most data now.
    pub fn busiest(&self) -> Option<&Interface> {
        let load = |i: &Interface| i.rx_bps.unwrap_or(0.) + i.tx_bps.unwrap_or(0.);
        self.physical()
            .max_by(|a, b| load(a).total_cmp(&load(b)))
            .or_else(|| self.interfaces.first())
    }

    /// The disk moving the most data now.
    /// Disks whose I/O is their own: not device mapper or software RAID volumes on top of
    /// other disks in the list.
    pub fn whole(&self) -> impl Iterator<Item = &Disk> {
        self.disks.iter().filter(|d| !d.stacked)
    }

    pub fn busiest_disk(&self) -> Option<&Disk> {
        let load = |d: &Disk| d.read_bps.unwrap_or(0.) + d.write_bps.unwrap_or(0.);
        self.disks.iter().max_by(|a, b| load(a).total_cmp(&load(b)))
    }

    /// The headline: "↓ 12.3 Mb/s   ↑ 850 kb/s", once two samples give a rate.
    pub fn network_line(&self) -> Option<String> {
        Some(format!(
            "↓ {}   ↑ {}",
            bits(self.totals.net_rx_bps?),
            bits(self.totals.net_tx_bps?)
        ))
    }

    /// "R 120 MB/s   W 4.20 MB/s", once two samples give a rate.
    pub fn disk_line(&self) -> Option<String> {
        Some(format!(
            "R {}   W {}",
            bytes(self.totals.disk_read_bps?),
            bytes(self.totals.disk_write_bps?)
        ))
    }

    /// The probe target with this role, if one is running.
    pub fn probe(&self, role: Role) -> Option<&Probe> {
        self.probes.iter().find(|p| p.role == role)
    }

    /// "1 sample" or "N samples".
    pub fn sample_label(&self) -> String {
        format!(
            "{} sample{}",
            self.samples,
            if self.samples == 1 { "" } else { "s" }
        )
    }

    /// Start fresh histories and session counts from the current sample.
    pub fn reset(&mut self) {
        for i in &mut self.interfaces {
            i.rx_history.clear();
            i.tx_history.clear();
            i.session_errors = 0;
            i.session_drops = 0;
        }
        for d in &mut self.disks {
            d.read_history.clear();
            d.write_history.clear();
        }
        if let Some(t) = &mut self.tcp {
            t.history.clear();
        }
        for h in [
            &mut self.rx_history,
            &mut self.tx_history,
            &mut self.read_history,
            &mut self.write_history,
        ] {
            h.clear();
        }
        self.samples = u64::from(self.samples != 0);
    }

    fn update(&mut self, at: Instant, raw: Raw, probes: Vec<Probe>) {
        let secs = self
            .last
            .map(|t| at.saturating_duration_since(t).as_secs_f64());
        // Too short or too long a gap gives meaningless rates. Start over from this sample.
        let secs = secs.filter(|s| (0.05..=60.).contains(s));
        let mut old: BTreeMap<String, Interface> = std::mem::take(&mut self.interfaces)
            .into_iter()
            .map(|i| (i.key.clone(), i))
            .collect();
        for r in raw.interfaces {
            let iface = match (old.remove(&r.key), secs) {
                (Some(mut i), Some(s)) if i.name == r.name => {
                    i.update(r, s);
                    i
                }
                _ => Interface::new(r),
            };
            self.interfaces.push(iface);
        }
        // Physical first, busiest kinds first, then by name.
        self.interfaces
            .sort_by(|a, b| (a.virtual_, a.media, &a.name).cmp(&(b.virtual_, b.media, &b.name)));
        let mut old: BTreeMap<String, Disk> = std::mem::take(&mut self.disks)
            .into_iter()
            .map(|d| (d.key.clone(), d))
            .collect();
        for r in raw.disks {
            let disk = match (old.remove(&r.key), secs) {
                (Some(mut d), Some(s)) if d.device == r.device => {
                    d.update(r, s);
                    d
                }
                _ => Disk::new(r),
            };
            self.disks.push(disk);
        }
        match secs {
            Some(s) if !raw.tcp.is_empty() => {
                let mut tcp = self.tcp.take().unwrap_or_default();
                if tcp.update(&self.last_tcp, &raw.tcp, s).is_some() {
                    self.tcp = Some(tcp);
                }
            }
            _ => self.tcp = None,
        }
        self.last_tcp = raw.tcp;
        self.wifi = raw.wifi;
        self.probes = probes;
        self.totals = Totals {
            net_rx_bps: sum(self.physical().map(|i| i.rx_bps)),
            net_tx_bps: sum(self.physical().map(|i| i.tx_bps)),
            disk_read_bps: sum(self.whole().map(|d| d.read_bps)),
            disk_write_bps: sum(self.whole().map(|d| d.write_bps)),
            disk_read_iops: sum(self.whole().map(|d| d.read_iops)),
            disk_write_iops: sum(self.whole().map(|d| d.write_iops)),
        };
        if secs.is_some() {
            let t = self.totals;
            push(&mut self.rx_history, t.net_rx_bps.unwrap_or(0.) as f32);
            push(&mut self.tx_history, t.net_tx_bps.unwrap_or(0.) as f32);
            push(&mut self.read_history, t.disk_read_bps.unwrap_or(0.) as f32);
            push(
                &mut self.write_history,
                t.disk_write_bps.unwrap_or(0.) as f32,
            );
        }
        self.last = Some(at);
        self.samples += 1;
    }
}

struct Request {
    at: Instant,
    /// Whether latency probes should run.
    probe: bool,
    /// The sampling interval: probes run until the next request is due.
    every: Duration,
    targets: Vec<String>,
}

struct Batch {
    at: Instant,
    raw: Raw,
    probes: Vec<Probe>,
}

/// Reads counters on request and keeps the probe threads busy while asked.
struct Session {
    collector: Collector,
    probes: probe::ProbeSet,
    defaults: Vec<probe::Spec>,
    found: Option<Instant>,
    custom: Vec<String>,
}

impl Session {
    fn new(factory: Arc<dyn Fn() -> Box<dyn probe::Prober> + Send + Sync>) -> Self {
        Self {
            #[allow(
                clippy::default_constructed_unit_structs,
                reason = "the collector has no state on macOS"
            )]
            collector: Collector::default(),
            probes: probe::ProbeSet::new(factory),
            defaults: Vec::new(),
            found: None,
            custom: Vec::new(),
        }
    }

    /// One collection. `every` is how soon the next is due, so probes keep running until then.
    fn sample(&mut self, probe: bool, targets: &[String], every: Duration) -> Batch {
        if probe {
            if self.found.is_none_or(|t| t.elapsed() >= REDISCOVER) || self.custom != targets {
                if self.found.is_none_or(|t| t.elapsed() >= REDISCOVER) {
                    self.defaults = self.collector.targets();
                    self.found = Some(Instant::now());
                }
                self.custom = targets.to_vec();
                let mut specs = self.defaults.clone();
                specs.extend(
                    targets
                        .iter()
                        .take(probe::MAX_CUSTOM)
                        .filter_map(|t| probe::custom_spec(t)),
                );
                specs.dedup_by(|a, b| a == b);
                self.probes.set_targets(&specs);
            }
            self.probes.demand(every.saturating_add(probe::LINGER));
        } else if !self.probes.is_empty() {
            // Nothing shows latency any more: stop the probe threads and their sockets now
            // rather than when the hold runs out.
            self.probes.set_targets(&[]);
            self.found = None;
            self.custom.clear();
        }
        let raw = self.collector.collect();
        Batch {
            at: Instant::now(),
            raw,
            probes: if probe {
                self.probes.snapshots()
            } else {
                Vec::new()
            },
        }
    }
}

struct Worker {
    request: SyncSender<Request>,
    result: Receiver<(Instant, Batch)>,
}

impl Worker {
    fn start() -> io::Result<Self> {
        let (request, rx) = mpsc::sync_channel::<Request>(1);
        let (tx, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("io-counters".into())
            .spawn(move || {
                let mut session = Session::new(Arc::new(prober));
                while let Ok(req) = rx.recv() {
                    let batch = session.sample(req.probe, &req.targets, req.every);
                    if tx.send((req.at, batch)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { request, result })
    }
}

/// The I/O view's session: one worker per window, created on first use.
#[derive(Default)]
pub struct Monitor {
    worker: Option<Worker>,
    pending: Option<Instant>,
    last: Option<Instant>,
    /// Whether the I/O page is showing.
    pub open: bool,
    /// The latest numbers.
    pub dashboard: Dashboard,
    /// True when the counters timed out or the worker stopped.
    pub unavailable: bool,
}

impl std::fmt::Debug for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Monitor")
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl Monitor {
    /// Open or close the I/O page.
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Mirrors the sensor session: at most one request in flight, nothing while disabled or
    /// paused, and a fresh view after a gap. `probe` lets the latency probes run.
    pub fn tick(
        &mut self,
        interval: Duration,
        paused: bool,
        enabled: bool,
        probe: bool,
        targets: &[String],
    ) -> bool {
        if !enabled {
            // Dropping the worker ends its thread and with it every probe thread.
            self.worker = None;
            self.pending = None;
            let dirty = self.last.take().is_some();
            if dirty {
                self.dashboard = Dashboard::default();
                self.unavailable = false;
            }
            return dirty;
        }
        if paused {
            return false;
        }
        let mut dirty = false;
        if let Some(worker) = &self.worker {
            match worker.result.try_recv() {
                Ok((start, batch)) => {
                    self.pending = None;
                    if self.last != Some(start) {
                        // No longer subscribed to this request.
                    } else if start.elapsed() >= TIMEOUT {
                        // Taken before a pause or a stall: too old to show. Ask again now.
                        // A worker that really stalled was already reported below.
                        self.last = None;
                    } else {
                        self.dashboard.update(batch.at, batch.raw, batch.probes);
                        self.unavailable = false;
                        dirty = true;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.worker = None;
                    self.dashboard = Dashboard::default();
                    self.unavailable = true;
                    dirty = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.pending.is_some_and(|t| t.elapsed() >= TIMEOUT) && !self.unavailable {
            self.dashboard = Dashboard::default();
            self.unavailable = true;
            dirty = true;
        }
        if self.pending.is_none() && self.last.is_none_or(|t| t.elapsed() >= interval) {
            if self.worker.is_none() {
                self.worker = Worker::start().ok();
            }
            let now = Instant::now();
            self.last = Some(now);
            let request = Request {
                at: now,
                probe,
                every: interval,
                targets: targets.to_vec(),
            };
            if self
                .worker
                .as_ref()
                .is_some_and(|w| w.request.try_send(request).is_ok())
            {
                self.pending = Some(now);
            } else {
                self.dashboard = Dashboard::default();
                self.unavailable = true;
                dirty = true;
            }
        }
        dirty
    }

    /// How long until the next request or result is due.
    pub fn next_poll(&self, interval: Duration) -> Duration {
        if self.pending.is_some() && !self.unavailable {
            Duration::from_millis(75)
        } else if self.unavailable {
            Duration::from_secs(1)
        } else {
            self.last
                .map_or(interval, |last| interval.saturating_sub(last.elapsed()))
        }
    }

    /// A short status for the page header.
    pub fn status(&self) -> &'static str {
        if self.unavailable {
            "Counters unavailable"
        } else if self.dashboard.samples == 0 {
            "Reading counters…"
        } else if self.dashboard.samples == 1 {
            "Measuring…"
        } else {
            "Live"
        }
    }

    /// Two samples a short interval apart, for captures and terminal snapshots.
    pub fn capture(&mut self, probe: bool, targets: &[String]) -> io::Result<()> {
        let mut session = Session::new(Arc::new(prober));
        let gap = Duration::from_millis(if probe { 1_500 } else { 500 });
        let first = session.sample(probe, targets, gap);
        self.dashboard.update(first.at, first.raw, first.probes);
        std::thread::sleep(gap);
        let second = session.sample(probe, targets, gap);
        self.dashboard.update(second.at, second.raw, second.probes);
        Ok(())
    }
}

#[derive(Serialize)]
struct Frame<'a> {
    seq: usize,
    ts_unix_ms: u64,
    interval_ms: u64,
    totals: Totals,
    network: &'a [Interface],
    disks: &'a [Disk],
    #[serde(skip_serializing_if = "<[Probe]>::is_empty")]
    probes: &'a [Probe],
    tcp: Option<&'a Tcp>,
    wifi: &'a [Wifi],
}

/// `--io --jsonl`: one object per interval with totals first. Rates need two samples, so the
/// stream waits one interval before its first object. Probes run while the stream does.
pub fn stream_jsonl(
    n: usize,
    interval: Duration,
    probe: bool,
    targets: &[String],
    mut output: impl Write,
) -> io::Result<()> {
    let mut session = Session::new(Arc::new(prober));
    let mut dashboard = Dashboard::default();
    let first = session.sample(probe, targets, interval);
    dashboard.update(first.at, first.raw, first.probes);
    // Each sample is due one interval after the previous one was due, so collection time
    // never stretches the period.
    let mut due = Instant::now();
    for i in 0..n {
        due += interval;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let batch = session.sample(probe, targets, interval);
        dashboard.update(batch.at, batch.raw, batch.probes);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        serde_json::to_writer(
            &mut output,
            &Frame {
                seq: i + 1,
                ts_unix_ms: ts,
                interval_ms: interval.as_millis() as u64,
                totals: dashboard.totals,
                network: &dashboard.interfaces,
                disks: &dashboard.disks,
                probes: &dashboard.probes,
                tcp: dashboard.tcp.as_ref(),
                wifi: &dashboard.wifi,
            },
        )?;
        writeln!(output)?;
        output.flush()?;
    }
    Ok(())
}

/// Bits per second with SI prefixes: "850 kb/s", "12.3 Mb/s", "1.20 Gb/s".
pub fn bits(bps: f64) -> String {
    scaled(bps, "b/s")
}

/// Bytes per second with SI prefixes: "512 kB/s", "12.3 MB/s", "1.20 GB/s".
pub fn bytes(bps: f64) -> String {
    scaled(bps, "B/s")
}

fn scaled(v: f64, unit: &str) -> String {
    let v = v.max(0.);
    let (n, prefix) = if v >= 1e9 {
        (v / 1e9, "G")
    } else if v >= 1e6 {
        (v / 1e6, "M")
    } else if v >= 1e3 {
        (v / 1e3, "k")
    } else {
        return format!("{v:.0} {unit}");
    };
    if n >= 100. {
        format!("{n:.0} {prefix}{unit}")
    } else if n >= 10. {
        format!("{n:.1} {prefix}{unit}")
    } else {
        format!("{n:.2} {prefix}{unit}")
    }
}

/// Operations per second: "0", "84", "1.2k".
pub fn ops(v: f64) -> String {
    if v >= 10_000. {
        format!("{:.0}k", v / 1000.)
    } else if v >= 1_000. {
        format!("{:.1}k", v / 1000.)
    } else {
        format!("{v:.0}")
    }
}

/// Milliseconds with one decimal.
pub fn ms(v: f32) -> String {
    format!("{v:.1} ms")
}

/// A link speed: "1 Gb/s", "2.5 Gb/s", "866.7 Mb/s".
pub fn link(bps: u64) -> String {
    let v = bps as f64;
    if v >= 1e9 {
        format!("{} Gb/s", trim(v / 1e9))
    } else if v >= 1e6 {
        format!("{} Mb/s", trim(v / 1e6))
    } else {
        bits(v)
    }
}

fn trim(v: f64) -> String {
    let s = format!("{v:.1}");
    s.strip_suffix(".0").map_or(s.clone(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts probes and answers at once: no traffic leaves the test.
    struct Counting(Arc<std::sync::atomic::AtomicUsize>);

    impl probe::Prober for Counting {
        fn probe(&mut self, _: std::net::IpAddr, _: u16, _: Duration) -> probe::Outcome {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            probe::Outcome::Reply(Duration::from_millis(1))
        }
        fn method(&self) -> Method {
            Method::Icmp
        }
    }

    #[test]
    fn probe_threads_stop_once_nothing_asks_for_latency() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let mut session = Session::new(Arc::new(move || {
            Box::new(Counting(counter.clone())) as Box<dyn probe::Prober>
        }));
        let targets = ["192.0.2.1".to_owned()];
        let _ = session.sample(false, &targets, Duration::from_secs(1));
        assert!(session.probes.is_empty(), "no probes unless asked");
        let _ = session.sample(true, &targets, Duration::from_secs(1));
        assert!(!session.probes.is_empty());
        let start = Instant::now();
        while calls.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(calls.load(Ordering::SeqCst) > 0);
        let _ = session.sample(false, &targets, Duration::from_secs(1));
        assert!(
            session.probes.is_empty(),
            "threads stop with the last request"
        );
        std::thread::sleep(Duration::from_millis(100));
        let before = calls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1_300));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            before,
            "probed after stopping"
        );
    }

    /// Reads this machine's counters with probes off: no traffic is sent.
    #[test]
    fn the_stream_writes_one_object_per_interval_and_no_probes_when_off() {
        let mut out = Vec::new();
        stream_jsonl(2, Duration::from_millis(60), false, &[], &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        for (i, line) in lines.iter().enumerate() {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(v["seq"], i + 1);
            assert_eq!(v["interval_ms"], 60);
            assert!(v["totals"].is_object() && v["network"].is_array() && v["disks"].is_array());
            assert!(v.get("probes").is_none(), "probes were off");
        }
    }

    #[test]
    fn stacked_disks_stay_out_of_the_totals() {
        let mut d = Dashboard::default();
        let t0 = Instant::now();
        let raw = |n| Raw {
            disks: vec![
                disk("sda", n),
                disk::RawDisk {
                    stacked: true,
                    ..disk("dm-0", n)
                },
            ],
            ..Raw::default()
        };
        d.update(t0, raw(0), Vec::new());
        d.update(t0 + Duration::from_secs(1), raw(4096), Vec::new());
        assert_eq!(d.disks.len(), 2);
        assert_eq!(d.totals.disk_read_bps, Some(4096.));
    }

    #[test]
    fn deltas_handle_wrap_and_reset() {
        assert_eq!(delta(5, 9, 0), Some(4));
        assert_eq!(delta(9, 5, 0), None);
        assert_eq!(delta(u64::from(u32::MAX), 1, 1 << 32), Some(2));
        // A value beyond 32 bits can't come from a 32-bit counter: treat it as a reset.
        assert_eq!(delta(1 << 33, 1, 1 << 32), None);
    }

    #[test]
    fn units_scale_with_si_prefixes() {
        assert_eq!(bits(0.), "0 b/s");
        assert_eq!(bits(850_000.), "850 kb/s");
        assert_eq!(bits(12_340_000.), "12.3 Mb/s");
        assert_eq!(bits(1_204_000_000.), "1.20 Gb/s");
        assert_eq!(bytes(512_000.), "512 kB/s");
        assert_eq!(bytes(3_210_000_000.), "3.21 GB/s");
        assert_eq!(ops(84.4), "84");
        assert_eq!(ops(1_234.), "1.2k");
        assert_eq!(ops(45_000.), "45k");
        assert_eq!(ms(0.42), "0.4 ms");
        assert_eq!(link(2_500_000_000), "2.5 Gb/s");
        assert_eq!(link(1_000_000_000), "1 Gb/s");
        assert_eq!(link(866_700_000), "866.7 Mb/s");
    }

    fn iface(key: &str, rx: u64, virtual_: bool) -> net::RawInterface {
        net::RawInterface {
            key: key.into(),
            name: format!("if {key}"),
            media: if virtual_ {
                Media::Virtual
            } else {
                Media::Ethernet
            },
            virtual_,
            mtu: Some(1500),
            link_bps: Some(1_000_000_000),
            counters: net::Counters {
                rx_bytes: rx,
                ..Default::default()
            },
            modulus: 0,
        }
    }

    fn disk(key: &str, read: u64) -> disk::RawDisk {
        disk::RawDisk {
            key: key.into(),
            device: key.into(),
            read_bytes: read,
            reads: read / 4096,
            ..Default::default()
        }
    }

    #[test]
    fn totals_count_physical_interfaces_and_every_disk() {
        let mut d = Dashboard::default();
        let t0 = Instant::now();
        let raw = |rx, read| Raw {
            interfaces: vec![iface("eth", rx, false), iface("vswitch", rx, true)],
            disks: vec![disk("a", read), disk("b", read)],
            ..Raw::default()
        };
        d.update(t0, raw(0, 0), Vec::new());
        assert_eq!(d.totals, Totals::default());
        assert!(d.rx_history.is_empty());
        d.update(
            t0 + Duration::from_secs(1),
            raw(1_000_000, 4_096_000),
            Vec::new(),
        );
        // The virtual switch repeats the physical traffic and is left out of the total.
        assert_eq!(d.totals.net_rx_bps, Some(8_000_000.));
        assert_eq!(d.totals.disk_read_bps, Some(8_192_000.));
        assert_eq!(d.totals.disk_read_iops, Some(2_000.));
        assert_eq!(d.busiest().unwrap().name, "if eth");
        assert_eq!(d.interfaces[1].name, "if vswitch");
        assert_eq!(d.rx_history, [8_000_000.]);
        // A device that disappears is dropped; one that returns starts without a rate.
        d.update(t0 + Duration::from_secs(2), Raw::default(), Vec::new());
        assert!(d.interfaces.is_empty() && d.disks.is_empty());
        d.update(t0 + Duration::from_secs(3), raw(5, 5), Vec::new());
        assert_eq!(d.interfaces[0].rx_bps, None);
        // A long gap starts over rather than averaging across it.
        d.update(t0 + Duration::from_secs(300), raw(10, 10), Vec::new());
        assert_eq!(d.interfaces[0].rx_bps, None);
    }

    #[test]
    fn the_export_has_totals_first_and_nothing_identifying() {
        let mut d = Dashboard::default();
        let t0 = Instant::now();
        let raw = |n| Raw {
            interfaces: vec![net::RawInterface {
                name: "Ethernet".into(),
                ..iface("{11111111-2222}", n, false)
            }],
            disks: vec![disk("disk0", n)],
            wifi: vec![Wifi {
                interface: "Wi-Fi".into(),
                signal_dbm: Some(-55),
                ..Wifi::default()
            }],
            ..Raw::default()
        };
        d.update(t0, raw(0), Vec::new());
        d.update(t0 + Duration::from_secs(1), raw(1000), Vec::new());
        let frame = Frame {
            seq: 1,
            ts_unix_ms: 0,
            interval_ms: 1000,
            totals: d.totals,
            network: &d.interfaces,
            disks: &d.disks,
            probes: &d.probes,
            tcp: d.tcp.as_ref(),
            wifi: &d.wifi,
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert!(
            text.starts_with(
                r#"{"seq":1,"ts_unix_ms":0,"interval_ms":1000,"totals":{"net_rx_bps":8000.0"#
            ),
            "{text}"
        );
        // Internal keys, histories and previous counters stay out of the export.
        for hidden in [
            "11111111", "history", "prev", "key", "ssid", "bssid", "mac", "serial",
        ] {
            assert!(
                !text.to_ascii_lowercase().contains(hidden),
                "{hidden} in {text}"
            );
        }
        assert!(!text.contains("probes"), "an empty probe list is omitted");
    }
}
