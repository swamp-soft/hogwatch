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

/// Read sysctl `name` into `data`, returning how many bytes the kernel wrote.
pub(crate) fn sysctl(name: &CStr, data: &mut [u8]) -> Option<usize> {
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

/// Installed memory and the page size, both 0 when sysctl refuses.
fn sizes() -> (u64, u64) {
    static SIZE: OnceLock<(u64, u64)> = OnceLock::new();
    *SIZE.get_or_init(|| {
        (
            number(c"hw.memsize").unwrap_or(0),
            number(c"hw.pagesize").unwrap_or(0),
        )
    })
}

/// The VM statistics and how many `integer_t` words of them the kernel filled.
fn vm_statistics() -> Option<(libc::vm_statistics64, u32)> {
    // SAFETY: vm_statistics64 contains only integer fields. Older kernels
    // can return a prefix, so initialize the entire destination up front.
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: count is in integer_t words and matches the writable buffer.
    let rc = unsafe {
        libc::host_statistics64(
            host(),
            libc::HOST_VM_INFO64,
            std::ptr::from_mut(&mut stats).cast(),
            &mut count,
        )
    };
    (rc == libc::KERN_SUCCESS).then_some((stats, count))
}

pub fn mem_stats() -> MemStats {
    let (total, page) = sizes();
    vm_statistics().map_or_else(MemStats::default, |(stats, count)| {
        memory_from_vm(total, page, &stats, count)
    })
}

/// The VM counters the memory page uses, and the page size.
pub(crate) fn vm_counts() -> Option<(crate::memory::VmCounts, u64)> {
    let page = sizes().1;
    let (stats, count) = vm_statistics()?;
    let counts = counts_from_vm(&stats, count)?;
    (page > 0).then_some((counts, page))
}

/// Revision 0 fields are always present; the compressor, swap and file-backed counts arrived in
/// revision 1 and stay `None` on a kernel that reports less.
fn counts_from_vm(vm: &libc::vm_statistics64, count: u32) -> Option<crate::memory::VmCounts> {
    if !(VM_REV0..=libc::HOST_VM_INFO64_COUNT).contains(&count) {
        return None;
    }
    let rev1 = |v: u64| (count >= VM_REV1).then_some(v);
    Some(crate::memory::VmCounts {
        wired: Some(u64::from(vm.wire_count)),
        purgeable: Some(u64::from(vm.purgeable_count)),
        faults: Some(vm.faults),
        pageins: Some(vm.pageins),
        pageouts: Some(vm.pageouts),
        lookups: Some(vm.lookups),
        hits: Some(vm.hits),
        file_backed: rev1(u64::from(vm.external_page_count)),
        compressor: rev1(u64::from(vm.compressor_page_count)),
        swapins: rev1(vm.swapins),
        swapouts: rev1(vm.swapouts),
        compressions: rev1(vm.compressions),
        decompressions: rev1(vm.decompressions),
    })
}

// Mach versioning follows <mach/host_info.h>. The libc crate can describe
// a newer revision than the host OS. Only consume fields reported by Mach.
const VM_REV0: u32 = (std::mem::offset_of!(libc::vm_statistics64, decompressions)
    / size_of::<libc::integer_t>()) as u32;
const VM_REV1: u32 = (std::mem::offset_of!(libc::vm_statistics64, swapped_count)
    / size_of::<libc::integer_t>()) as u32;

fn memory_from_vm(total: u64, page: u64, vm: &libc::vm_statistics64, count: u32) -> MemStats {
    if total == 0 || page == 0 || !(VM_REV0..=libc::HOST_VM_INFO64_COUNT).contains(&count) {
        return MemStats::default();
    }
    // Speculative pages are included in free_count. Inactive pages may
    // be reclaimed. Adding purgeable pages as well would double-count.
    let available = (u64::from(vm.free_count) + u64::from(vm.inactive_count))
        .saturating_mul(page)
        .min(total);
    MemStats {
        phys_total: total,
        phys_avail: available,
        system_cache: if count >= VM_REV1 {
            u64::from(vm.external_page_count).saturating_mul(page)
        } else {
            0
        },
        ..MemStats::default()
    }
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
    fn reads_older_vm_revisions_without_using_their_missing_tail() {
        // SAFETY: this fixture is an all-integer C struct.
        let mut vm: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        vm.free_count = 3;
        vm.inactive_count = 5;
        vm.external_page_count = 4;
        let read = |words| memory_from_vm(16 * 4096, 4096, &vm, words);
        for count in [VM_REV0, VM_REV1, libc::HOST_VM_INFO64_COUNT] {
            let m = read(count);
            assert_eq!(m.phys_total, 16 * 4096);
            assert_eq!(m.phys_avail, 8 * 4096);
            assert_eq!(m.system_cache, if count >= VM_REV1 { 4 * 4096 } else { 0 });
        }
        assert_eq!(read(VM_REV0 - 1), MemStats::default());
        assert_eq!(read(libc::HOST_VM_INFO64_COUNT + 1), MemStats::default());
    }
    #[test]
    fn memory_counters_follow_the_reported_revision() {
        // SAFETY: this fixture is an all-integer C struct.
        let mut vm: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        vm.wire_count = 7;
        vm.pageins = 9;
        vm.compressor_page_count = 11;
        let rev0 = counts_from_vm(&vm, VM_REV0).unwrap();
        assert_eq!(
            (rev0.wired, rev0.pageins, rev0.compressor),
            (Some(7), Some(9), None)
        );
        let full = counts_from_vm(&vm, libc::HOST_VM_INFO64_COUNT).unwrap();
        assert_eq!(full.compressor, Some(11));
        assert!(counts_from_vm(&vm, VM_REV0 - 1).is_none());
        let (live, page) = vm_counts().unwrap();
        assert!(page > 0 && live.wired.is_some_and(|w| w > 0));
    }
    #[test]
    fn wraps_cpu_ticks_and_bounds_memory() {
        assert!((busy([1, 2, 5, 0], [u32::MAX, 0, 1, 0]) - 0.5).abs() < 0.01);
        let m = mem_stats();
        assert!(m.phys_total > 0 && m.phys_avail <= m.phys_total);
        assert!(logical_cpus() > 0);
    }
}
