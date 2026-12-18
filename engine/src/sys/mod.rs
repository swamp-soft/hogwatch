//! Windows data sources. Everything here is called from the sampler thread only.

pub mod details;
pub mod gpu;
pub mod hung;
pub mod ntproc;
pub mod sessions;
pub(crate) mod wmi;
pub const SYSTEM_NAME: &str = "Windows";

pub fn logical_cpus() -> u32 {
    use windows::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
    // SAFETY: plain query with a constant processor group selector.
    unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1)
}

use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::PCWSTR;

#[cfg(not(target_pointer_width = "64"))]
compile_error!("hogwatch reads x64 kernel structure layouts and requires 64-bit Windows");

/// x64 `UNICODE_STRING` as the kernel writes it into our buffers.
#[repr(C)]
pub(crate) struct UnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub buffer: *const u16,
}
const _: () = assert!(std::mem::size_of::<UnicodeString>() == 16);

/// Resolve a kernel-written (pointer, byte length) string that must lie inside the first `valid_bytes` of
/// `buf`. Uses checked offsets relative to the buffer (no address wrap-around), requires 2-byte alignment,
/// and derives the slice from `buf` itself so pointer provenance is preserved.
pub(crate) fn utf16_within(
    buf: &[u64],
    valid_bytes: usize,
    ptr: usize,
    len_bytes: usize,
) -> Option<&[u16]> {
    let valid = valid_bytes.min(buf.len() * 8);
    let rel = ptr.checked_sub(buf.as_ptr() as usize)?;
    let end = rel.checked_add(len_bytes)?;
    if len_bytes == 0 || end > valid || !rel.is_multiple_of(2) || !len_bytes.is_multiple_of(2) {
        return None;
    }
    // SAFETY: [rel, end) lies inside the initialised storage of `buf` (checked above), `rel` is 2-aligned and
    // the storage itself is 8-aligned, so the u16 slice is aligned, in bounds and borrows `buf`.
    Some(unsafe {
        std::slice::from_raw_parts(
            buf.as_ptr().cast::<u8>().add(rel).cast::<u16>(),
            len_bytes / 2,
        )
    })
}

/// A NUL-terminated UTF-16 string that must start inside, and terminate within, the first `valid_bytes`
/// of `buf`. The NUL scan never leaves the buffer; no terminator means `None`.
pub(crate) fn utf16z_within(buf: &[u64], valid_bytes: usize, ptr: usize) -> Option<&[u16]> {
    let valid = valid_bytes.min(buf.len() * 8);
    let rel = ptr.checked_sub(buf.as_ptr() as usize)?;
    if rel >= valid {
        return None;
    }
    let all = utf16_within(buf, valid, ptr, (valid - rel) & !1)?;
    let end = all.iter().position(|&c| c == 0)?;
    Some(&all[..end])
}

/// Query the real OS `%SystemRoot%` directory (e.g. `C:\Windows`) once at startup via
/// `GetSystemWindowsDirectoryW`, falling back to `C:\Windows` only on unexpected failure.
pub fn system_root() -> String {
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is a live writable UTF-16 slice of length 260.
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() {
        String::from_utf16_lossy(&buf[..n])
            .trim_end_matches(['\\', '/'])
            .to_string()
    } else {
        r"C:\Windows".to_string()
    }
}

/// Build a mapping from NT device paths (e.g. `\Device\HarddiskVolume3`) to DOS drive letters (`'C'`)
/// so `SystemProcessIdInformation` native image paths can be normalized to exact Win32 drive paths.
pub fn dos_device_map() -> Vec<(String, char)> {
    let mut map = Vec::new();
    let mut buf = [0u16; 512];
    for letter in b'A'..=b'Z' {
        let dev = [letter as u16, b':' as u16, 0];
        // SAFETY: `dev` is NUL-terminated UTF-16 and `buf` is a live writable buffer.
        let n = unsafe { QueryDosDeviceW(PCWSTR(dev.as_ptr()), Some(&mut buf)) } as usize;
        if n > 0 && n <= buf.len() {
            let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
            if end > 0 {
                map.push((String::from_utf16_lossy(&buf[..end]), letter as char));
            }
        }
    }
    // Longest device prefix first so `\Device\HarddiskVolume10` matches before `\Device\HarddiskVolume1`.
    map.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    map
}

pub use crate::model::MemStats;

pub fn mem_stats() -> MemStats {
    let mut pi = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: `pi` is a correctly sized, live out-struct.
    if unsafe { GetPerformanceInfo(&mut pi, pi.cb) }.is_err() {
        return MemStats::default();
    }
    let page = pi.PageSize as u64;
    MemStats {
        phys_total: pi.PhysicalTotal as u64 * page,
        phys_avail: pi.PhysicalAvailable as u64 * page,
        commit_total: pi.CommitTotal as u64 * page,
        commit_limit: pi.CommitLimit as u64 * page,
        system_cache: pi.SystemCache as u64 * page,
        kernel_paged: (pi.KernelPaged as u64).saturating_mul(page),
        kernel_nonpaged: pi.KernelNonpaged as u64 * page,
        handles: pi.HandleCount,
        processes: pi.ProcessCount,
        threads: pi.ThreadCount,
    }
}

/// Machine-wide CPU busy fraction between successive calls.
#[derive(Debug, Default)]
pub struct CpuTotal {
    prev: Option<(u64, u64)>, // (busy, total) in 100 ns
}

impl CpuTotal {
    pub fn sample(&mut self) -> f32 {
        let (mut idle, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: out-pointers are live locals.
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return 0.0;
        }
        let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        let total = ft(kernel) + ft(user); // kernel includes idle
        let busy = total.saturating_sub(ft(idle));
        let out = match self.prev {
            Some((pb, pt)) if total > pt => (busy.saturating_sub(pb)) as f32 / (total - pt) as f32,
            _ => 0.0,
        };
        self.prev = Some((busy, total));
        out.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_stats_are_internally_consistent() {
        let m = mem_stats();
        assert!(m.phys_total > 1 << 30);
        assert!(m.phys_avail <= m.phys_total);
        assert!(m.commit_total <= m.commit_limit);
        assert!(m.processes > 10 && m.threads > m.processes);
    }

    #[test]
    fn utf16_within_accepts_only_in_bounds_aligned_ranges() {
        // 32 bytes; "hi" (UTF-16LE 68 00 69 00) at byte offset 16.
        let buf = vec![0u64, 0, 0x0069_0068, 0];
        let text: Vec<u16> = "hi".encode_utf16().collect();
        let base = buf.as_ptr() as usize;
        assert_eq!(utf16_within(&buf, 32, base + 16, 4), Some(&text[..]));
        assert_eq!(
            utf16_within(&buf, 32, base + 30, 4),
            None,
            "runs past the end"
        );
        assert_eq!(
            utf16_within(&buf, 18, base + 16, 4),
            None,
            "past the valid bytes"
        );
        assert_eq!(utf16_within(&buf, 32, base + 17, 2), None, "misaligned");
        assert_eq!(
            utf16_within(&buf, 32, base.wrapping_sub(2), 4),
            None,
            "before the buffer"
        );
        assert_eq!(
            utf16_within(&buf, 32, usize::MAX - 1, 4),
            None,
            "address wrap-around"
        );
        assert_eq!(utf16_within(&buf, 32, base + 16, 0), None, "empty");
    }

    #[test]
    fn utf16z_within_stops_at_nul_and_never_scans_past_the_buffer() {
        // "ab\0" at byte 8, then an unterminated "cd" filling the last 4 bytes.
        let buf = vec![0u64, 0x0000_0062_0061, 0, 0x0064_0063_0000_0000];
        let base = buf.as_ptr() as usize;
        let ab: Vec<u16> = "ab".encode_utf16().collect();
        assert_eq!(utf16z_within(&buf, 32, base + 8), Some(&ab[..]));
        assert_eq!(
            utf16z_within(&buf, 32, base + 28),
            None,
            "no terminator before the end"
        );
        assert_eq!(
            utf16z_within(&buf, 32, base + 32),
            None,
            "starts at the end"
        );
        assert_eq!(
            utf16z_within(&buf, 12, base + 8),
            None,
            "terminator lies beyond the valid bytes"
        );
        assert_eq!(utf16z_within(&buf, 32, base + 9), None, "misaligned");
    }

    #[test]
    fn cpu_total_is_a_fraction() {
        let mut c = CpuTotal::default();
        assert_eq!(c.sample(), 0.0);
        std::thread::sleep(std::time::Duration::from_millis(60));
        let v = c.sample();
        assert!((0.0..=1.0).contains(&v));
    }

    #[test]
    fn system_root_and_dos_device_map_resolve_system_drive() {
        let root = system_root();
        assert!(root.len() >= 4 && root.as_bytes()[1] == b':', "{root}");
        let map = dos_device_map();
        let sys_drive = root.as_bytes()[0].to_ascii_uppercase() as char;
        assert!(
            map.iter()
                .any(|(nt, d)| *d == sys_drive && nt.starts_with(r"\Device\")),
            "expected NT device mapping for {sys_drive}:"
        );
    }
}
