//! Immutable view model the sampler publishes once per tick. The UI only reads it.

use std::sync::Arc;
use std::time::Duration;

use hogwatch_core::{AgentKind, Flag, OwnerKind, Role, Severity, ToolKind};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MemStats {
    pub phys_total: u64,
    pub phys_avail: u64,
    pub commit_total: u64,
    pub commit_limit: u64,
    pub system_cache: u64,
    /// Paged pool, Windows only.
    pub kernel_paged: u64,
    pub kernel_nonpaged: u64,
    pub handles: u32,
    pub processes: u32,
    pub threads: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuProc {
    /// Busiest engine's utilisation, 0..=100.
    pub util: Option<f32>,
    /// Engine type of the busiest engine ("3D", "Compute", "Copy", "VideoDecode" ...).
    pub engine: EngineType,
    /// Dedicated VRAM in bytes, `None` when the driver's value is impossible.
    pub vram: Option<u64>,
    /// Raw dedicated value as reported (for detail inspection when `vram` is None).
    pub vram_raw: u64,
    /// Some adapter reported more dedicated memory for this process than the adapter has in use.
    pub vram_impossible: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EngineType {
    #[default]
    Other,
    ThreeD,
    Compute,
    Copy,
    VideoDecode,
    VideoEncode,
}

impl EngineType {
    #[cfg(windows)]
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "3D" => Self::ThreeD,
            "Compute" | "Compute_0" | "Compute_1" => Self::Compute,
            "Copy" => Self::Copy,
            "VideoDecode" => Self::VideoDecode,
            "VideoEncode" => Self::VideoEncode,
            _ if s.starts_with("Compute") => Self::Compute,
            _ => Self::Other,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::ThreeD => "3D",
            Self::Compute => "Compute",
            Self::Copy => "Copy",
            Self::VideoDecode => "Video decode",
            Self::VideoEncode => "Video encode",
            Self::Other => "Other",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GpuTotals {
    pub available: bool,
    pub adapter_name: String,
    /// Busiest Windows engine or Linux driver utilization, 0..=100.
    pub util: f32,
    pub vram_used: u64,
    pub vram_total: u64,
}

impl GpuTotals {
    /// Aggregate Linux telemetry does not establish per-process attribution.
    pub fn per_process(&self) -> bool {
        cfg!(windows) && self.available
    }
}

#[derive(Debug, Clone)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub create_time: i64,
    /// Index into `Frame::groups`.
    pub group: usize,
    /// Index into `Frame::procs` of this process's parent when that parent is in the same group.
    pub tree_parent: Option<usize>,
    pub image: Arc<str>,
    pub label: Arc<str>,
    pub exe: Option<Arc<str>>,
    pub cmdline: Option<Arc<str>>,
    pub role: Role,
    pub tool: ToolKind,
    /// CPU in cores over the last tick.
    pub cpu: f32,
    pub cpu_avg_10m: f32,
    /// Private working set (RAM held by this process alone).
    pub mem: u64,
    /// Private committed bytes.
    pub commit: u64,
    pub working_set: u64,
    pub gpu: Option<f32>,
    pub gpu_engine: EngineType,
    pub vram: Option<u64>,
    pub vram_raw: u64,
    pub age_secs: u64,
    pub threads: u32,
    pub handles: u32,
    /// Net handle count change over the last 10 minutes (negative = handles closed).
    pub handle_delta_10m: i64,
    /// Net OS thread count change over the last 10 minutes (negative = threads exited).
    pub thread_delta_10m: i64,
    pub io_available: bool,
    pub handles_available: bool,
    pub io_read: u64,
    pub io_write: u64,
    pub orphaned: bool,
    /// Consecutive seconds a visible top-level window of this process has been unresponsive.
    pub hung_secs: u64,
    pub flags: Vec<Flag>,
    pub worst: Option<Severity>,
}

#[derive(Debug, Clone)]
pub struct Group {
    /// Stable across ticks while the group exists (used for expansion state and history).
    pub key: u64,
    pub kind: OwnerKind,
    pub agent: Option<AgentKind>,
    pub title: Arc<str>,
    pub subtitle: Arc<str>,
    pub members: Vec<usize>,
    pub cpu: f32,
    pub cpu_avg_10m: f32,
    pub mem: u64,
    pub commit: u64,
    pub gpu: Option<f32>,
    pub vram: u64,
    pub vram_unknown: bool,
    /// CPU cores, oldest first, one point per tick (up to `HISTORY`).
    pub spark: Arc<[f32]>,
    pub flags: Vec<Flag>,
    /// Worst severity among the group's and its members' flags.
    pub worst: Option<Severity>,
}

impl Group {
    /// Only app and background groups use this field for a worker image.
    /// Agent subtitles can contain private session or directory metadata.
    pub fn hosted_program(&self) -> Option<&str> {
        (matches!(self.kind, OwnerKind::App | OwnerKind::Background)
            && self.agent.is_none()
            && !self.subtitle.is_empty())
        .then_some(&self.subtitle)
    }
}

#[derive(Debug, Clone)]
pub struct Alert {
    pub severity: Severity,
    pub group: usize,
    pub proc_: Option<usize>,
    pub flag: Flag,
    /// How many processes share this rule and label (the first, highest-impact one is `proc_`).
    pub count: u32,
    /// Maximum process age among all processes collapsed into this alert (0 for group-level alerts).
    pub max_age_secs: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Totals {
    /// Machine CPU 0..1, RAM used 0..1, GPU 0..1, VRAM used 0..1; oldest first.
    pub cpu: Arc<[f32]>,
    pub ram: Arc<[f32]>,
    pub gpu: Arc<[f32]>,
    pub vram: Arc<[f32]>,
}

#[derive(Debug, Clone, Default)]
pub struct Frame {
    /// Monotonically increasing sample sequence number (ABA-safe cache key).
    pub seq: u64,
    /// Wall-clock UTC timestamp in milliseconds since the Unix epoch when this sample was captured.
    pub ts_unix_ms: i64,
    pub logical_cpus: u32,
    /// Machine CPU 0..1.
    pub cpu: f32,
    pub per_core: Vec<f32>,
    pub mem: MemStats,
    pub gpu: GpuTotals,
    pub history: Totals,
    pub groups: Vec<Group>,
    pub procs: Vec<Proc>,
    pub alerts: Vec<Alert>,
    pub self_cpu: f32,
    pub self_mem: u64,
    pub sample_cost: Duration,
    /// Of which: PDH GPU counter collection, process snapshot syscall, and hung-window scan.
    pub gpu_cost: Duration,
    pub snap_cost: Duration,
    pub hung_cost: Duration,
    /// Of which: system-wide memory detail (zero when the sampler does not collect it).
    pub memory_cost: Duration,
    /// CPU (cores) not charged to any process: interrupts, DPCs, sampling skew. Clamped at 0.
    pub unattributed: f32,
    /// System-wide memory detail and its history, when the sampler collects it
    /// ([`crate::sampler::Sampler::with_memory`]).
    pub memory: Option<Arc<crate::memory::Snapshot>>,
}

pub const HISTORY: usize = 300;
