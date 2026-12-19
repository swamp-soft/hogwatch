//! Read-only hardware telemetry. Providers are opened lazily on a dedicated thread.
//! Process sampling, rendering, and shutdown never wait for sensor I/O.
use crate::clock::{Instant, SystemTime, UNIX_EPOCH};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Duration;

use serde::Serialize;

mod demo;
#[cfg(target_os = "linux")]
mod linux;
mod machine;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", windows))]
pub(crate) mod nvml;
pub use machine::VirtualMachine;
#[cfg(target_os = "macos")]
use macos::Provider;
pub mod setup;
#[cfg(target_os = "linux")]
use linux::Provider;
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
use windows::Provider;
#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct Provider;
#[cfg(target_arch = "wasm32")]
impl Provider {
    fn collect(&mut self, _: &mut Batch) {}
}

const LIMIT: usize = 256;
const HISTORY: usize = 120;
const TIMEOUT: Duration = Duration::from_secs(8);
/// The hint for a virtual machine that reports no sensors at all.
pub const GUEST_WITHOUT_SENSORS: &str =
    "Virtual machine: the hypervisor exposes no hardware sensors.";
/// The hint for a virtual machine that reports some sensors but not every overview group.
pub const GUEST_WITH_SOME_SENSORS: &str =
    "Virtual machine: only devices the hypervisor passes through report sensors.";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, serde::Deserialize,
)]
pub enum Group {
    Cpu,
    Gpu,
    Board,
    Fan,
    Drive,
    Other,
    CpuPower,
    GpuPower,
    Psu,
    Power,
}

impl Group {
    pub const OVERVIEW: [Self; 4] = [Self::Cpu, Self::Gpu, Self::Board, Self::Fan];
    pub const ALL: [Self; 10] = [
        Self::Cpu,
        Self::Gpu,
        Self::Board,
        Self::Fan,
        Self::Drive,
        Self::Other,
        Self::CpuPower,
        Self::GpuPower,
        Self::Psu,
        Self::Power,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Board => "Board",
            Self::Fan => "Fans",
            Self::Drive => "Storage",
            Self::Other => "Other",
            Self::CpuPower => "CPU W",
            Self::GpuPower => "GPU W",
            Self::Psu => "PSU",
            Self::Power => "Power",
        }
    }

    pub fn is_power(self) -> bool {
        matches!(
            self,
            Self::CpuPower | Self::GpuPower | Self::Psu | Self::Power
        )
    }

    pub fn format(self, value: f32) -> String {
        if self.is_power() {
            format!("{value:.1} W")
        } else if self == Self::Fan {
            format!("{value:.0} RPM")
        } else {
            format!("{value:.1} °C")
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Reading {
    pub id: String,
    pub source: &'static str,
    pub name: String,
    pub group: Group,
    pub unit: &'static str,
    pub value: f32,
    pub high: Option<f32>,
    pub critical: Option<f32>,
    pub alarm: bool,
}

impl Reading {
    fn new(source: &'static str, id: String, name: String, group: Group, value: f32) -> Self {
        Self {
            id: format!("{source}/{}", id.trim_start_matches('/')),
            source,
            name: name
                .chars()
                .filter(|c| {
                    !c.is_control()
                        && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
                .take(96)
                .collect(),
            group,
            unit: if group.is_power() {
                "watts"
            } else if group == Group::Fan {
                "rpm"
            } else {
                "celsius"
            },
            value,
            high: None,
            critical: None,
            alarm: false,
        }
    }

    pub fn warning(&self) -> bool {
        self.alarm
            || self.high.is_some_and(|h| self.value >= h)
            || self.critical.is_some_and(|c| self.value >= c)
    }
}

/// System-wide pressure is categorical. It cannot satisfy a Celsius gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalState {
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl ThermalState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nominal => "Thermal pressure · nominal",
            Self::Fair => "Thermal pressure · fair",
            Self::Serious => "Thermal pressure · serious",
            Self::Critical => "Thermal pressure · critical",
        }
    }
}

#[derive(Default, Serialize)]
struct Batch {
    #[serde(skip_serializing_if = "Option::is_none")]
    thermal_state: Option<ThermalState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    virtual_machine: Option<VirtualMachine>,
    #[serde(rename = "sensors")]
    readings: Vec<Reading>,
    helper: HelperStatus,
    #[serde(rename = "helper_board")]
    board_probe: BoardProbe,
}

/// State of the optional helper's motherboard group, independent of firmware
/// providers and of CPU data from the same connection.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardProbe {
    Active,
    Retrying,
    NoController,
    NoChannels,
    NoValues,
    ReadError,
    #[default]
    #[serde(other)]
    Unknown,
}

impl BoardProbe {
    pub fn message(self) -> Option<&'static str> {
        match self {
            Self::Retrying => Some("Checking for motherboard sensors again on the next poll."),
            Self::NoController => {
                Some("The helper did not detect a motherboard sensor controller.")
            }
            Self::NoChannels => {
                Some("Board controller detected without temperature or RPM channels.")
            }
            Self::NoValues => {
                Some("The board controller has sensors but returned no usable readings.")
            }
            Self::ReadError => Some("The helper could not read the motherboard controller."),
            Self::Active | Self::Unknown => None,
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperStatus {
    #[cfg(not(windows))]
    #[default]
    NotApplicable,
    #[cfg_attr(windows, default)]
    Offline,
    Connected,
    Empty,
    Busy,
    Unavailable,
    Invalid,
}

impl HelperStatus {
    pub fn label(self) -> &'static str {
        match self {
            #[cfg(not(windows))]
            Self::NotApplicable => "Native providers",
            Self::Offline => "Helper offline",
            Self::Connected => "Helper connected",
            Self::Empty => "Helper returned no readings",
            Self::Busy => "Helper busy",
            Self::Unavailable => "Helper inaccessible",
            Self::Invalid => "Incompatible helper data",
        }
    }
}

#[cfg(test)]
impl From<Vec<Reading>> for Batch {
    fn from(readings: Vec<Reading>) -> Self {
        Self {
            readings,
            ..Self::default()
        }
    }
}

impl Batch {
    fn add(&mut self, mut reading: Reading) {
        let range = if reading.group.is_power() {
            0.0..=100_000.0
        } else if reading.group == Group::Fan {
            0.0..=200_000.0
        } else {
            -100.0..=250.0
        };
        if self.readings.len() >= LIMIT
            || !range.contains(&reading.value)
            || reading.name.trim().is_empty()
            || reading.id.len() > 512
        {
            return;
        }
        let valid_limit = |n: &f32| *n > 0.0 && range.contains(n);
        reading.high = reading.high.filter(valid_limit);
        reading.critical = reading.critical.filter(valid_limit);
        self.readings.push(reading);
    }
}

#[derive(Debug)]
pub struct Channel {
    pub reading: Reading,
    pub min: f32,
    pub max: f32,
    pub history: Vec<f32>,
    mean: f64,
    samples: u64,
}

impl Channel {
    pub fn average(&self) -> f32 {
        self.mean as f32
    }

    fn record(&mut self, reading: Reading) {
        let v = reading.value;
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        self.samples += 1;
        self.mean += (f64::from(v) - self.mean) / self.samples as f64;
        if self.history.len() == HISTORY {
            self.history.remove(0);
        }
        self.history.push(v);
        self.reading = reading;
    }
}

#[derive(Debug, Default)]
pub struct Dashboard {
    channels: BTreeMap<(Group, String), Channel>,
    pub samples: u64,
    pub thermal_state: Option<ThermalState>,
    /// Set when deterministic signals show this system is a virtual machine.
    pub virtual_machine: Option<VirtualMachine>,
    pub helper: HelperStatus,
    pub board_probe: BoardProbe,
    pub filter: Option<Group>,
}

impl Dashboard {
    pub fn rows(&self) -> impl Iterator<Item = &Channel> {
        self.channels.values()
    }

    pub fn filtered(&self) -> impl Iterator<Item = &Channel> {
        self.rows()
            .filter(|c| self.filter.is_none_or(|g| c.reading.group == g))
    }

    pub fn count(&self, group: Option<Group>) -> usize {
        match group {
            Some(g) => self.rows().filter(|c| g == c.reading.group).count(),
            None => self.channels.len(),
        }
    }

    pub fn cycle_group(&mut self, reverse: bool) {
        let mut groups = Group::ALL.into_iter().filter(|g| self.count(Some(*g)) > 0);
        let current = self.filter;
        let next = if reverse {
            groups.rev().find(|g| current.is_none_or(|old| *g < old))
        } else {
            groups.find(|g| current.is_none_or(|old| *g > old))
        };
        self.filter = next;
    }

    pub fn empty_guidance(&self) -> [Cow<'static, str>; 2] {
        if let Some(vm) = &self.virtual_machine {
            return [
                vm.title().into(),
                "Readings appear only for devices the hypervisor passes through, such as a GPU."
                    .into(),
            ];
        }
        #[cfg(windows)]
        {
            [
                "Windows has no usable sensor data yet.".into(),
                "Open a supported hardware provider or start the optional sensor helper.".into(),
            ]
        }
        #[cfg(target_os = "macos")]
        {
            [
                "No Mac sensor readings".into(),
                "This Mac returned no SMC or temperature sensor data. Thermal pressure still applies."
                    .into(),
            ]
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            [
                "No readings from Linux hardware drivers".into(),
                "Check access to /sys/class/hwmon and /sys/class/thermal on the host.".into(),
            ]
        }
    }

    /// Why sensors are missing on a virtual machine. None when this is no guest, before the
    /// first sample, or when every overview group has a reading.
    pub fn guest_hint(&self) -> Option<&'static str> {
        self.virtual_machine.as_ref()?;
        if self.samples == 0 {
            None
        } else if self.channels.is_empty() {
            Some(GUEST_WITHOUT_SENSORS)
        } else if Group::OVERVIEW.iter().any(|g| self.peak(*g).is_none()) {
            Some(GUEST_WITH_SOME_SENSORS)
        } else {
            None
        }
    }

    pub fn hint(&self) -> Option<&'static str> {
        if self.samples == 0 {
            return None;
        }
        if let Some(msg) = self.guest_hint() {
            return Some(msg);
        }
        let missing = Group::OVERVIEW.iter().any(|g| self.peak(*g).is_none());
        if let Some(state) = self.thermal_state {
            return Some(state.label());
        }
        if let Some(msg) = self.board_probe.message() {
            return Some(msg);
        }
        match self.helper {
            #[cfg(target_os = "macos")]
            HelperStatus::NotApplicable => Some("macOS did not return a thermal state."),
            #[cfg(not(any(windows, target_os = "macos")))]
            HelperStatus::NotApplicable if self.channels.is_empty() => {
                Some("A virtual machine or container may hide the host’s sensors.")
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            HelperStatus::NotApplicable if missing => {
                Some("Sensor coverage depends on the available Linux hardware drivers.")
            }
            HelperStatus::Offline if missing => {
                Some("Helper offline. Run hogwatch-sensors.exe as admin for CPU and board sensors.")
            }
            HelperStatus::Busy => Some("Sensor helper busy. Retrying on the next sample."),
            HelperStatus::Unavailable => {
                Some("Sensor helper unavailable. Check your Windows user and session.")
            }
            HelperStatus::Invalid => {
                Some("Invalid sensor data. Check your version of hogwatch-sensors.exe.")
            }
            HelperStatus::Empty => {
                Some("Helper connected without readings. Check PawnIO and device support.")
            }
            HelperStatus::Connected if missing => {
                Some("Helper connected. Some sensor groups have no readings.")
            }
            _ => None,
        }
    }

    pub fn peak(&self, group: Group) -> Option<&Channel> {
        self.rows()
            .filter(|c| c.reading.group == group)
            .max_by(|a, b| a.reading.value.total_cmp(&b.reading.value))
    }

    /// A single device channel, never a sum of overlapping domains. Prefer
    /// package / board / total watts to a fluctuating subcomponent or rail.
    pub fn representative(&self, group: Group) -> Option<&Channel> {
        if !group.is_power() {
            return self.peak(group);
        }
        self.rows()
            .filter(|c| c.reading.group == group)
            .max_by_key(|c| {
                let name = c.reading.name.to_ascii_lowercase();
                match group {
                    Group::CpuPower if name.contains("package") || name.contains("ppt") => 3,
                    Group::GpuPower if name.contains("board") || name.contains("total") => 3,
                    Group::Psu if name.contains("total") => 3,
                    _ if name.contains("asic") || name.contains("input") => 2,
                    _ => 1,
                }
            })
    }

    pub fn sample_label(&self) -> String {
        format!(
            "{} sample{}",
            self.samples,
            if self.samples == 1 { "" } else { "s" }
        )
    }

    pub fn reset(&mut self) {
        for c in self.channels.values_mut() {
            let v = c.reading.value;
            c.min = v;
            c.max = v;
            c.mean = v.into();
            c.samples = 1;
            c.history.clear();
            c.history.push(v);
        }
        self.samples = u64::from(self.samples != 0);
    }

    fn update(&mut self, batch: Batch) {
        // A missing channel is a gap. Forget it immediately so a reconnected device
        // never inherits a previous device's trend or displays a stale last reading.
        self.thermal_state = batch.thermal_state;
        self.virtual_machine = batch.virtual_machine;
        self.helper = batch.helper;
        self.board_probe = batch.board_probe;
        let mut old = std::mem::take(&mut self.channels);
        for r in batch.readings {
            let key = (r.group, r.id.clone());
            let mut c = old
                .remove(&key)
                .filter(|c| c.reading.name == r.name)
                .unwrap_or_else(|| Channel {
                    min: r.value,
                    max: r.value,
                    mean: 0.,
                    samples: 0,
                    history: Vec::with_capacity(HISTORY),
                    reading: r.clone(),
                });
            c.record(r);
            self.channels.insert(key, c);
        }
        if self.count(self.filter) == 0 {
            self.filter = None;
        }
        self.samples += 1;
    }
}

struct Worker {
    request: SyncSender<Instant>,
    result: Receiver<(Instant, Batch)>,
}

impl Worker {
    fn start() -> io::Result<Self> {
        let (request, rx) = mpsc::sync_channel(1);
        let (tx, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("hardware-sensors".into())
            .spawn(move || {
                let mut provider = Provider::default();
                // The machine cannot change while the process runs.
                let machine = machine::detect();
                while let Ok(start) = rx.recv() {
                    let mut batch = Batch {
                        virtual_machine: machine.clone(),
                        ..Batch::default()
                    };
                    provider.collect(&mut batch);
                    if tx.send((start, batch)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { request, result })
    }
}

#[derive(Default)]
pub struct Monitor {
    worker: Option<Worker>,
    pending: Option<Instant>,
    last: Option<Instant>,
    pub open: bool,
    pub dashboard: Dashboard,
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
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.dashboard.filter = None;
    }

    /// Detail navigation never clears history. With all sensors hidden the
    /// worker stays idle. Forget samples and discard any in-flight reply on
    /// reactivation rather than graphing across a gap.
    pub fn tick(&mut self, interval: Duration, paused: bool, enabled: bool) -> bool {
        if !enabled {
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
                        self.dashboard = Dashboard::default();
                        self.unavailable = true;
                        dirty = true;
                    } else {
                        self.dashboard.update(batch);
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
                _ => {}
            }
        }
        if self.pending.is_some_and(|t| t.elapsed() >= TIMEOUT) && !self.unavailable {
            self.dashboard = Dashboard::default();
            self.unavailable = true;
            dirty = true;
        }
        if self.pending.is_none() && self.last.is_none_or(|time| time.elapsed() >= interval) {
            if self.worker.is_none() {
                self.worker = Worker::start().ok();
            }
            let now = Instant::now();
            self.last = Some(now);
            if self
                .worker
                .as_ref()
                .is_some_and(|w| w.request.try_send(now).is_ok())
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

    /// While waiting for I/O, check promptly. Otherwise sleep until the next tick.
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

    /// No sample has arrived yet, and the provider has not failed.
    pub fn waiting(&self) -> bool {
        self.dashboard.samples == 0 && !self.unavailable
    }

    pub fn status(&self) -> &'static str {
        if self.unavailable {
            "Sensor provider unavailable"
        } else if self.dashboard.samples == 0 {
            "Reading sensors…"
        } else if let Some(state) = self.dashboard.thermal_state {
            state.label()
        } else if self.dashboard.channels.is_empty() {
            if self.dashboard.virtual_machine.is_some() {
                "Virtual machine · no sensors exposed"
            } else {
                "No sensors reported"
            }
        } else {
            "Live"
        }
    }

    /// Headless consumers re-use one worker. A slow driver may miss a frame
    /// but must not stall process reports or return the previous frame as live.
    pub(crate) fn refresh(&mut self, budget: Duration) -> bool {
        let start = Instant::now();
        let before = self.dashboard.samples;
        if self.pending.is_none() {
            self.tick(Duration::ZERO, false, true);
        }
        loop {
            self.tick(Duration::MAX, false, true);
            if self.unavailable {
                return false;
            }
            if self.dashboard.samples > before {
                return self.last.is_some_and(|t| t.elapsed() < TIMEOUT);
            }
            if start.elapsed() >= budget {
                // Discard this request if it completes during the sleep before
                // the next report. A late reply must not pass a new gate.
                self.last = None;
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn capture(&mut self) -> io::Result<()> {
        let batch = sample(&Worker::start()?)?;
        self.dashboard.update(batch);
        Ok(())
    }
}

fn sample(worker: &Worker) -> io::Result<Batch> {
    worker
        .request
        .send(Instant::now())
        .map_err(io::Error::other)?;
    worker
        .result
        .recv_timeout(TIMEOUT)
        .map(|(_, b)| b)
        .map_err(io::Error::other)
}

#[derive(Serialize)]
struct SensorFrame<'a> {
    seq: usize,
    ts_unix_ms: u64,
    #[serde(flatten)]
    batch: &'a Batch,
}

/// Separate hardware stream. No process records or process command lines.
pub fn stream_jsonl(n: usize, interval: Duration, mut output: impl Write) -> io::Result<()> {
    let worker = Worker::start()?;
    for i in 0..n {
        let start = Instant::now();
        let batch = sample(&worker)?;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        serde_json::to_writer(
            &mut output,
            &SensorFrame {
                seq: i + 1,
                ts_unix_ms: ts,
                batch: &batch,
            },
        )?;
        writeln!(output)?;
        output.flush()?;
        if i + 1 < n {
            std::thread::sleep(interval.saturating_sub(start.elapsed()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn channel(value: f32) -> Reading {
        Reading::new(
            "fixture",
            "main".into(),
            "CPU Package".into(),
            Group::Cpu,
            value,
        )
    }

    #[test]
    fn partial_readings_explain_coverage_and_follow_the_current_sample() {
        use crate::dashboard::{Layout, Tile};
        let mut d = Dashboard::default();
        let mut layout = Layout::default();
        let gap = |layout: &Layout, d: &Dashboard| layout.sensor_gap(d, false);
        assert_eq!(gap(&layout, &d), None);
        let reading = |g: Group| Reading::new("driver", g.label().into(), g.label().into(), g, 35.);
        let mut rows = vec![
            reading(Group::Gpu),
            reading(Group::Fan),
            reading(Group::Drive),
        ];
        let sample = |d: &mut Dashboard, rows: &[Reading], helper| {
            d.update(Batch {
                readings: rows.to_vec(),
                helper,
                ..Batch::default()
            })
        };
        #[cfg(not(windows))]
        {
            sample(&mut d, &rows, HelperStatus::NotApplicable);
            assert_eq!(gap(&layout, &d), None);
        }
        sample(&mut d, &rows, HelperStatus::Offline);
        assert_eq!(gap(&layout, &d), Some("CPU and board temperatures"));
        layout.set(Tile::Sensor(Group::Cpu), false);
        assert_eq!(gap(&layout, &d), Some("Board temperature"));
        layout.preset(true, false);
        assert_eq!(gap(&layout, &d), None);
        assert_eq!(
            layout.sensor_gap(&d, true),
            Some("CPU and board temperatures")
        );
        layout.preset(true, true);
        rows.push(channel(58.));
        sample(&mut d, &rows, HelperStatus::Connected);
        assert_eq!(gap(&layout, &d), Some("Board temperature"));
        rows.push(reading(Group::Board));
        sample(&mut d, &rows, HelperStatus::Offline);
        assert_eq!(gap(&layout, &d), Some("CPU power"));
        rows.push(reading(Group::CpuPower));
        // Another provider may have supplied all the requested readings.
        sample(&mut d, &rows, HelperStatus::Offline);
        assert_eq!(gap(&layout, &d), None);
        sample(&mut d, &rows, HelperStatus::Connected);
        assert_eq!(gap(&layout, &d), None);
        sample(&mut d, &rows[..3], HelperStatus::Offline);
        assert_eq!(gap(&layout, &d), Some("CPU and board temperatures"));
        assert_eq!(d.count(Some(Group::Cpu)), 0);
    }

    #[test]
    fn a_virtual_machine_explains_missing_sensors_and_is_exported() {
        let vm = VirtualMachine {
            vendor: Some("Amazon EC2".into()),
            product: Some("m8a.4xlarge".into()),
        };
        let guest = |readings: Vec<Reading>| Batch {
            virtual_machine: Some(vm.clone()),
            readings,
            ..Batch::default()
        };
        let mut d = Dashboard {
            virtual_machine: Some(vm.clone()),
            ..Dashboard::default()
        };
        assert_eq!(d.guest_hint(), None, "no sample yet");
        d.update(guest(vec![]));
        assert_eq!(d.hint(), Some(GUEST_WITHOUT_SENSORS));
        let monitor = Monitor {
            dashboard: Dashboard {
                samples: 1,
                virtual_machine: Some(vm.clone()),
                ..Dashboard::default()
            },
            ..Monitor::default()
        };
        assert_eq!(monitor.status(), "Virtual machine · no sensors exposed");
        let [title, help] = d.empty_guidance();
        assert_eq!(title, "Virtual machine · Amazon EC2 m8a.4xlarge");
        assert!(help.contains("passes through"));
        // A passed-through GPU reports. The hypervisor still hides the rest.
        let gpu = Reading::new("nvml", "0".into(), "GPU".into(), Group::Gpu, 41.);
        d.update(guest(vec![gpu]));
        assert_eq!(d.hint(), Some(GUEST_WITH_SOME_SENSORS));
        let every = Group::OVERVIEW
            .iter()
            .map(|g| Reading::new("fixture", g.label().into(), g.label().into(), *g, 40.))
            .collect();
        d.update(guest(every));
        assert_eq!(d.guest_hint(), None);
        // Bare metal keeps the platform guidance.
        d.update(Batch::default());
        assert_eq!(d.virtual_machine, None);
        assert_eq!(d.guest_hint(), None);
        assert!(!d.empty_guidance()[0].starts_with("Virtual machine"));
        let json = serde_json::to_value(guest(vec![])).unwrap();
        assert_eq!(
            json["virtual_machine"],
            serde_json::json!({"vendor": "Amazon EC2", "product": "m8a.4xlarge"})
        );
        let bare = serde_json::to_value(Batch::default()).unwrap();
        assert!(bare.get("virtual_machine").is_none());
    }

    #[test]
    fn session_range_outlives_chart_and_resets_to_current() {
        let mut d = Dashboard::default();
        for n in 1..=125 {
            d.update(Batch::from(vec![channel(n as f32)]));
        }
        let c = d.peak(Group::Cpu).unwrap();
        assert_eq!(c.history.len(), 120);
        assert_eq!(c.history[0], 6.);
        assert_eq!((c.min, c.average(), c.max), (1., 63., 125.));
        d.reset();
        let c = d.peak(Group::Cpu).unwrap();
        assert_eq!((c.min, c.average(), c.max), (125., 125., 125.));
        assert_eq!(c.history, [125.]);
        assert_eq!(d.sample_label(), "1 sample");
    }

    #[test]
    fn missing_or_replaced_sensors_never_keep_old_ranges() {
        let mut d = Dashboard::default();
        d.update(Batch::from(vec![channel(50.)]));
        d.update(Batch::default());
        assert!(d.peak(Group::Cpu).is_none());
        d.update(Batch::from(vec![channel(72.)]));
        assert_eq!(d.peak(Group::Cpu).unwrap().min, 72.);
        let mut replacement = channel(42.);
        replacement.name = "Replacement".into();
        d.update(Batch::from(vec![replacement]));
        assert_eq!(d.peak(Group::Cpu).unwrap().max, 42.);
    }

    #[test]
    fn filters_skip_missing_groups_without_losing_other_history() {
        let mut d = Dashboard::default();
        let fan = Reading::new("fixture", "fan".into(), "Pump".into(), Group::Fan, 875.);
        d.update(Batch::from(vec![channel(42.), fan]));
        d.cycle_group(false);
        assert_eq!(d.filter, Some(Group::Cpu));
        d.cycle_group(false);
        assert_eq!(d.filter, Some(Group::Fan));
        assert_eq!(d.filtered().next().unwrap().reading.name, "Pump");
        d.cycle_group(false);
        assert_eq!(d.filter, None);
        d.cycle_group(true);
        assert_eq!(d.filter, Some(Group::Fan));
        d.update(Batch::from(vec![channel(49.)]));
        assert_eq!(d.filter, None);
        assert_eq!(d.filtered().next().unwrap().history, [42., 49.]);
        assert_eq!(d.count(Some(Group::Fan)), 0);
    }

    #[test]
    fn low_speed_alerts_are_opt_in_per_fan_and_recover_after_one_good_sample() {
        let mut d = Dashboard::default();
        let mut prefs = crate::dashboard::Layout::default();
        let fan = |v| Reading::new("test", "cpu".into(), "CPU fan".into(), Group::Fan, v);
        let fast = Reading::new("test", "case".into(), "Case fan".into(), Group::Fan, 2000.);
        prefs.set_fan_minimum(&channel(90.), 1000);
        assert_eq!(prefs.fan_count(), 0);
        for v in [0., 0., 0.] {
            d.update(vec![fan(v), fast.clone()].into());
        }
        assert!(!d.rows().any(|c| prefs.warning(c)));
        prefs.set_fan_minimum(&fan(800.), 600);
        prefs.rename(&fan(0.), "Pump");
        let wire = serde_json::to_string(&prefs).unwrap();
        let mut prefs: crate::dashboard::Layout = serde_json::from_str(&wire).unwrap();
        let affected = prefs.selected(&d, Group::Fan).unwrap();
        assert_eq!(prefs.low_fan(affected), Some(600));
        assert_eq!(prefs.name(&affected.reading), "Pump");
        assert!(!affected.reading.alarm);
        for (v, warn) in [
            (600., false),
            (599., false),
            (400., false),
            (0., true),
            (900., false),
        ] {
            d.update(vec![fan(v), fast.clone()].into());
            assert_eq!(d.rows().any(|c| prefs.warning(c)), warn);
        }
        d.update(vec![fan(0.)].into());
        d.update(vec![fan(0.)].into());
        d.update(Batch::default());
        d.update(vec![fan(0.)].into());
        assert!(!d.rows().any(|c| prefs.warning(c)));
        let mut replacement = fan(0.);
        replacement.name = "Different fan".into();
        assert!(prefs.fan_minimum(&replacement).is_none());
        prefs.set_fan_minimum(&fan(0.), 0);
        assert_eq!(prefs.fan_count(), 0);
    }

    #[test]
    fn validates_readings_and_keeps_stopped_fans() {
        let mut batch = Batch::default();
        for v in [f32::NAN, f32::INFINITY, -273.15, 350.] {
            batch.add(channel(v));
        }
        for rpm in [-1., 0., f32::NAN, 500_000.] {
            batch.add(Reading::new(
                "fixture",
                "f1".into(),
                "Fan\u{202e}\n1".into(),
                Group::Fan,
                rpm,
            ));
        }
        assert_eq!(batch.readings.len(), 1);
        assert_eq!(batch.readings[0].name, "Fan1");
        assert_eq!(batch.readings[0].unit, "rpm");
        assert_eq!(batch.readings[0].value, 0.);
        let mut temp = channel(80.);
        temp.high = Some(80.);
        temp.critical = Some(f32::NAN);
        batch.add(temp);
        assert!(batch.readings[1].warning());
        assert_eq!(batch.readings[1].critical, None);
        for _ in 0..300 {
            batch.add(channel(50.));
        }
        assert_eq!(batch.readings.len(), LIMIT);
    }

    #[test]
    fn pinning_uses_the_device_identity_and_never_silently_substitutes_another_channel() {
        let mut d = Dashboard::default();
        let mut l = crate::dashboard::Layout::default();
        let cpu = Reading::new(
            "test",
            "1".into(),
            "CPU Package".into(),
            Group::CpuPower,
            60.,
        );
        let other = Reading::new("test", "2".into(), "Core".into(), Group::CpuPower, 70.);
        let g = Group::CpuPower;
        d.update(vec![cpu.clone(), other.clone()].into());
        assert_eq!(l.selected(&d, g).unwrap().reading.name, "CPU Package");
        l.pin(g, Some(&other));
        l.rename(&other, "Main\ncore");
        assert_eq!(l.name(&l.selected(&d, g).unwrap().reading), "Maincore");
        let mut replacement = other;
        replacement.name = "Different device".to_string();
        d.update(vec![cpu, replacement.clone()].into());
        assert!(l.alias(&replacement).is_none());
        assert!(l.selected(&d, g).is_none());
        l.pin(g, None);
        assert_eq!(l.selected(&d, g).unwrap().reading.value, 60.);
    }

    #[test]
    fn watts_are_neither_temperatures_nor_rpm() {
        let mut b = Batch::default();
        for value in [-0.1, f32::INFINITY, f32::NAN, 0., 375.125, 900_000.] {
            let mut r = Reading::new("fixture", "psu".into(), "Output".into(), Group::Psu, value);
            r.high = Some(350.);
            b.add(r);
        }
        assert_eq!(b.readings.len(), 2);
        assert_eq!(b.readings[0].unit, "watts");
        assert!(b.readings[1].warning());
        assert_eq!(Group::GpuPower.format(348.25), "348.2 W");
    }

    #[test]
    fn slow_provider_has_one_pending_request_and_expires_stale_data() {
        let (request, requests) = mpsc::sync_channel(1);
        let (replies, result) = mpsc::sync_channel(1);
        let mut monitor = Monitor {
            worker: Some(Worker { request, result }),
            ..Default::default()
        };
        monitor.toggle();
        let interval = Duration::from_secs(1);
        monitor.tick(interval, false, true);
        let sent = requests.try_recv().unwrap();
        assert!(!monitor.tick(interval, false, true));
        assert!(requests.try_recv().is_err());
        replies
            .send((sent, Batch::from(vec![channel(42.)])))
            .unwrap();
        assert!(!monitor.tick(interval, true, true));
        assert!(monitor.tick(interval, false, true));
        monitor.toggle();
        assert!(!monitor.open);
        assert_eq!(monitor.dashboard.samples, 1);
        monitor.pending = Some(Instant::now() - TIMEOUT);
        assert!(monitor.tick(interval, false, true));
        assert!(monitor.unavailable && monitor.dashboard.rows().next().is_none());
        assert!(monitor.tick(interval, false, false));
        assert!(!monitor.tick(interval, false, false));
        assert!(requests.try_recv().is_err());
    }
}
