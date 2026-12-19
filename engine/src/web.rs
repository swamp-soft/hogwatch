//! The web demo's platform. It has no processes or counters to read: [`crate::demo`] invents them.
use crate::model::MemStats;
use hogwatch_core::{Class, Role};

pub const SYSTEM_NAME: &str = "Windows";

pub fn logical_cpus() -> u32 {
    crate::demo::CORES
}

pub fn platform_role(_: &ntproc::RawProc, mut class: Class) -> Class {
    class.role = Role::System;
    class
}

pub fn mem_stats() -> MemStats {
    MemStats::default()
}

pub fn with_process_counts(
    m: MemStats,
    _: usize,
    _: impl Iterator<Item = u32>,
    _: impl Iterator<Item = u32>,
) -> MemStats {
    m
}

#[derive(Debug, Default)]
pub struct CpuTotal;

impl CpuTotal {
    pub fn sample(&mut self) -> f32 {
        0.
    }
}

pub mod details {
    use super::ntproc::RawProc;
    use std::sync::Arc;

    #[derive(Debug)]
    pub struct Details {
        pub exe_path: Option<Arc<str>>,
        pub cmdline: Option<Arc<str>>,
    }

    pub fn query(_: &RawProc) -> Details {
        Details {
            exe_path: None,
            cmdline: None,
        }
    }
}

pub mod ntproc {
    #[derive(Default, Debug)]
    pub struct CoreSampler;

    impl CoreSampler {
        pub fn sample(&mut self, _: &mut Vec<f32>) {}
    }

    #[derive(Debug, Default)]
    pub struct RawProc {
        pub pid: u32,
        pub ppid: u32,
        pub name: String,
        pub create_time: i64,
        pub cpu_time_100ns: u64,
        pub session_id: u32,
        pub threads: u32,
        pub working_set: u64,
        pub private_working_set: u64,
        pub private_bytes: u64,
        pub handles: u32,
        pub io_read_bytes: u64,
        pub io_write_bytes: u64,
        pub io_available: bool,
        pub handles_available: bool,
    }

    #[derive(Debug, Default)]
    pub struct Snapshotter(Vec<RawProc>);

    impl Snapshotter {
        pub fn refresh(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
        pub fn iter(&self) -> std::slice::Iter<'_, RawProc> {
            self.0.iter()
        }
    }
}

pub mod sessions {
    #[derive(Debug)]
    pub struct SessionInfo {
        pub name: Option<String>,
        pub cwd: Option<String>,
        pub status: Option<String>,
    }

    #[derive(Debug)]
    pub struct ClaudeSessions;

    impl ClaudeSessions {
        pub fn new() -> Self {
            Self
        }
        pub fn get(&mut self, _: u32, _: i64) -> Option<&SessionInfo> {
            None
        }
        pub fn retain(&mut self, _: impl Fn((u32, i64)) -> bool) {}
    }
}

pub(crate) mod gpu {
    use crate::model::{GpuProc, GpuTotals};
    use std::collections::HashMap;

    #[derive(Debug, Default)]
    pub struct GpuSampler {
        pub per_pid: HashMap<u32, GpuProc>,
        pub totals: GpuTotals,
    }

    impl GpuSampler {
        pub fn new() -> Option<Self> {
            None
        }
        pub fn sample(&mut self) {}
    }
}
