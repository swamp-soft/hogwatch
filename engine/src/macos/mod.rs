//! Read-only Darwin backend. Queries stay in process and never request task
//! ports for other processes. Missing or denied data remains unavailable.
use crate::model::MemStats;
use hogwatch_core::{Class, Role};
use std::{ffi::CStr, sync::OnceLock};

pub mod ntproc;
#[path = "../sys/sessions.rs"]
pub mod sessions;

pub const SYSTEM_NAME: &str = "macOS";

pub fn logical_cpus() -> u32 {
    static N: OnceLock<u32> = OnceLock::new();
    *N.get_or_init(|| {
        number(c"hw.logicalcpu")
            .and_then(|n| n.try_into().ok())
            .filter(|&n| n != 0)
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get() as u32))
    })
}

pub fn platform_role(p: &ntproc::RawProc, mut class: Class) -> Class {
    if p.pid <= 1 {
        class.role = Role::System;
        class.app_name = SYSTEM_NAME.into();
    }
    class
}

fn sysctl(name: &CStr, data: &mut [u8]) -> Option<usize> {
    let mut size = data.len();
    // SAFETY: the key is NUL terminated. The caller provides the whole writable
    // output slice and no update value. Only the returned length may be read.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            data.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && size <= data.len()).then_some(size)
}
pub(crate) fn number(name: &CStr) -> Option<u64> {
    let mut buf = [0; 8];
    match sysctl(name, &mut buf)? {
        4 => Some(u64::from(u32::from_ne_bytes(buf[..4].try_into().ok()?))),
        8 => Some(u64::from_ne_bytes(buf)),
        _ => None,
    }
}

pub(crate) fn text(name: &CStr) -> Option<String> {
    let mut buf = [0; 512];
    let n = sysctl(name, &mut buf)?;
    crate::hardware::clean(std::str::from_utf8(&buf[..n]).ok()?)
}

fn host() -> libc::host_t {
    // mach_host_self retains a send right. Keep a single right for the
    // process lifetime, shared by CPU and VM queries across all samplers.
    static HOST: OnceLock<libc::host_t> = OnceLock::new();
    *HOST.get_or_init(|| {
        // SAFETY: the call has no arguments and returns the current host port.
        unsafe { mach2::mach_init::mach_host_self() }
    })
}

pub fn mem_stats() -> MemStats {
    static SIZE: OnceLock<(u64, u64)> = OnceLock::new();
    let (total, page) = *SIZE.get_or_init(|| {
        (
            number(c"hw.memsize").unwrap_or(0),
            number(c"hw.pagesize").unwrap_or(0),
        )
    });
    let mut out = MemStats::default();
    let mut stats = std::mem::MaybeUninit::<libc::vm_statistics64>::uninit();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: HOST_VM_INFO64 and its matching count describe the exact
    // aligned buffer. Reject errors and short responses before assuming init.
    let vm = unsafe {
        if libc::host_statistics64(
            host(),
            libc::HOST_VM_INFO64,
            stats.as_mut_ptr().cast(),
            &mut count,
        ) != libc::KERN_SUCCESS
            || count != libc::HOST_VM_INFO64_COUNT
            || page == 0
        {
            return out;
        }
        stats.assume_init()
    };
    out.phys_total = total;
    // Inactive pages are potentially reclaimable. Speculative pages are
    // already included in free_count. Never add all purgeable pages twice.
    out.phys_avail = (u64::from(vm.free_count) + u64::from(vm.inactive_count))
        .saturating_mul(page)
        .min(total);
    out.system_cache = u64::from(vm.external_page_count).saturating_mul(page);
    out
}

pub fn with_process_counts(
    mut m: MemStats,
    count: usize,
    threads: impl Iterator<Item = u32>,
    fds: impl Iterator<Item = u32>,
) -> MemStats {
    m.processes = count as u32;
    m.threads = threads.fold(0, u32::saturating_add);
    m.handles = fds.fold(0, u32::saturating_add);
    m
}

type Ticks = [u32; 4];
fn busy(now: Ticks, old: Ticks) -> f32 {
    let mut total = 0u64;
    let mut idle = 0u64;
    for (i, (n, p)) in now.into_iter().zip(old).enumerate() {
        let delta = u64::from(n.wrapping_sub(p));
        if i == libc::CPU_STATE_IDLE as usize {
            idle = delta;
        }
        total += delta;
    }
    (total - idle) as f32 / total.max(1) as f32
}

#[derive(Debug, Default)]
pub struct CpuTotal(Option<Ticks>);
impl CpuTotal {
    pub fn sample(&mut self) -> f32 {
        let mut ticks = [0u32; 4];
        let mut n = libc::HOST_CPU_LOAD_INFO_COUNT;
        // SAFETY: CPU load is four natural_t counters. Reject short reads.
        let rc = unsafe {
            libc::host_statistics(
                host(),
                libc::HOST_CPU_LOAD_INFO,
                ticks.as_mut_ptr().cast(),
                &mut n,
            )
        };
        if rc != libc::KERN_SUCCESS || n != 4 {
            return 0.;
        }
        self.0.replace(ticks).map_or(0., |old| busy(ticks, old))
    }
}

pub(crate) mod gpu {
    use crate::model::GpuTotals;
    /// An Apple unified memory pool is not a dedicated VRAM counter.
    #[derive(Debug)]
    pub(crate) struct GpuSampler {
        pub(crate) totals: GpuTotals,
    }
    impl GpuSampler {
        pub(crate) fn new() -> Option<Self> {
            None
        }
        pub(crate) fn sample(&mut self) {}
    }
}

pub mod details {
    use super::ntproc::RawProc;
    use std::sync::Arc;

    #[derive(Debug, Default)]
    pub struct Details {
        pub exe_path: Option<Arc<str>>,
        pub cmdline: Option<Arc<str>>,
    }

    pub fn query(p: &RawProc) -> Details {
        let mut bytes = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the output byte buffer and byte count agree and are live
        // throughout the call. The path is only a display/classification hint.
        let n = unsafe {
            libc::proc_pidpath(p.pid as i32, bytes.as_mut_ptr().cast(), bytes.len() as u32)
        };
        if n <= 0 || n as usize >= bytes.len() || !p.still_current() {
            return Details::default();
        }
        let name = String::from_utf8_lossy(&bytes[..n as usize]);
        Details {
            exe_path: Some(Arc::from(crate::fmt::sanitize_meta(&name, 4096))),
            cmdline: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wraps_cpu_ticks_and_bounds_memory() {
        assert!((busy([1, 2, 5, 0], [u32::MAX, 0, 1, 0]) - 0.5).abs() < 0.01);
        let m = mem_stats();
        assert!(m.phys_total > 0 && m.phys_avail <= m.phys_total);
        assert!(logical_cpus() > 0);
    }
}
