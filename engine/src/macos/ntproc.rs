//! Native process and core counters. Read-only libproc and Mach calls.
use super::{Ticks, busy, host};
use std::{
    io,
    mem::{MaybeUninit, size_of},
    sync::OnceLock,
};

#[derive(Default, Debug)]
pub struct CoreSampler(Vec<Ticks>);

impl CoreSampler {
    pub fn sample(&mut self, out: &mut Vec<f32>) {
        out.clear();
        let mut cpus = 0;
        let mut words = 0;
        let mut ptr = std::ptr::null_mut();
        // SAFETY: each out-parameter is valid. On success the kernel returns
        // a caller-owned array of integer_t values, released exactly once below.
        let rc = unsafe {
            libc::host_processor_info(
                host(),
                libc::PROCESSOR_CPU_LOAD_INFO,
                &mut cpus,
                &mut ptr,
                &mut words,
            )
        };
        if rc != libc::KERN_SUCCESS || ptr.is_null() {
            return;
        }
        if cpus > 0 && cpus <= 4096 && words == cpus * 4 && ptr.is_aligned() {
            // SAFETY: the checked word count is exactly four 32-bit counters
            // per processor. Ticks has the alignment of the source word type.
            // The returned memory remains mapped until all reads finish.
            let values = unsafe { std::slice::from_raw_parts(ptr.cast::<Ticks>(), cpus as usize) };
            if self.0.len() == values.len() {
                out.extend(values.iter().zip(&self.0).map(|(&a, &b)| busy(a, b)));
            }
            self.0.clear();
            self.0.extend_from_slice(values);
        }
        // SAFETY: release only the kernel allocation returned for this call
        // using its actual size in bytes. No reference to it is retained.
        unsafe {
            libc::vm_deallocate(
                mach2::traps::mach_task_self(),
                ptr as usize,
                words as usize * size_of::<libc::integer_t>(),
            );
        }
    }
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

fn birth(p: &libc::proc_bsdinfo) -> Option<i64> {
    let seconds = p.pbi_start_tvsec.checked_add(11_644_473_600)?;
    if p.pbi_start_tvusec >= 1_000_000 {
        return None;
    }
    seconds
        .checked_mul(10_000_000)?
        .checked_add(10 * p.pbi_start_tvusec)?
        .try_into()
        .ok()
}

fn task(pid: i32) -> Option<libc::proc_taskallinfo> {
    let mut data = MaybeUninit::<libc::proc_taskallinfo>::uninit();
    let len = size_of::<libc::proc_taskallinfo>() as i32;
    // SAFETY: the flavor matches the aligned storage and its exact byte
    // capacity. A short read, permission error or disappearing PID is skipped.
    let value = unsafe {
        let n = libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKALLINFO,
            0,
            data.as_mut_ptr().cast(),
            len,
        );
        if n != len {
            return None;
        }
        data.assume_init()
    };
    (value.pbsd.pbi_pid == pid as u32).then_some(value)
}

fn usage(pid: i32) -> Option<libc::rusage_info_v2> {
    let mut data = MaybeUninit::<libc::rusage_info_v2>::uninit();
    // SAFETY: proc_pid_rusage takes an opaque, flavor-sized output buffer
    // even though the C typedef is a pointer. Only read a successful V2 reply.
    unsafe {
        if libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, data.as_mut_ptr().cast()) != 0 {
            return None;
        }
        Some(data.assume_init())
    }
}

fn ticks_100ns(ticks: u64) -> u64 {
    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = mach2::mach_time::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: a writable timebase structure is supplied for the whole call.
        if unsafe { mach2::mach_time::mach_timebase_info(&mut info) } == libc::KERN_SUCCESS
            && info.denom != 0
        {
            (info.numer, info.denom)
        } else {
            (1, 1)
        }
    });
    (u128::from(ticks) * u128::from(numer) / u128::from(denom) / 100).min(u128::from(u64::MAX))
        as u64
}

fn name(buf: &[libc::c_char]) -> String {
    let end = buf.iter().position(|&v| v == 0).unwrap_or(buf.len());
    // SAFETY: c_char is one byte. The slice stays within the live fixed
    // buffer, including when the name filled it with no terminator.
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), end) };
    crate::fmt::sanitize_meta(&String::from_utf8_lossy(bytes), 64)
}

impl RawProc {
    pub(super) fn still_current(&self) -> bool {
        task(self.pid as i32).is_some_and(|t| birth(&t.pbsd) == Some(self.create_time))
    }

    fn read(pid: i32) -> Option<Self> {
        let info = task(pid)?;
        let b = &info.pbsd;
        let t = &info.ptinfo;
        let mut title = name(&b.pbi_name);
        if title.is_empty() {
            title = name(&b.pbi_comm);
        }
        let mut p = Self {
            pid: b.pbi_pid,
            ppid: b.pbi_ppid,
            name: title,
            create_time: birth(b)?,
            threads: t.pti_threadnum.max(0) as u32,
            session_id: b.pbi_uid,
            working_set: t.pti_resident_size,
            private_working_set: t.pti_resident_size,
            cpu_time_100ns: ticks_100ns(t.pti_total_user.saturating_add(t.pti_total_system)),
            ..Default::default()
        };
        if let Some(u) = usage(pid) {
            if !p.still_current() {
                return None;
            }
            p.private_working_set = u.ri_phys_footprint;
            p.io_read_bytes = u.ri_diskio_bytesread;
            p.io_write_bytes = u.ri_diskio_byteswritten;
            p.io_available = true;
        }
        Some(p)
    }
}

#[derive(Debug, Default)]
pub struct Snapshotter {
    pids: Vec<i32>,
    rows: Vec<RawProc>,
}
impl Snapshotter {
    pub fn refresh(&mut self) -> io::Result<()> {
        if self.pids.is_empty() {
            self.pids.resize(2048, 0);
        }
        let count = loop {
            // SAFETY: proc_listallpids accepts bytes and returns an element
            // count. The vector is initialized and bounded before conversion.
            let n = unsafe {
                libc::proc_listallpids(
                    self.pids.as_mut_ptr().cast(),
                    std::mem::size_of_val(self.pids.as_slice()) as i32,
                )
            };
            if n <= 0 {
                return Err(io::Error::last_os_error());
            }
            if (n as usize) < self.pids.len() {
                break n as usize;
            }
            if self.pids.len() >= 131_072 {
                return Err(io::Error::other("Process census limit exceeded"));
            }
            self.pids.resize(self.pids.len() * 2, 0);
        };
        self.rows.clear();
        self.rows.extend(
            self.pids[..count]
                .iter()
                .copied()
                .filter(|&p| p >= 0)
                .filter_map(RawProc::read),
        );
        if self.rows.is_empty() {
            return Err(io::Error::other("No readable processes"));
        }
        Ok(())
    }
    pub fn iter(&self) -> std::slice::Iter<'_, RawProc> {
        self.rows.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_this_process_and_rechecks_its_identity() {
        let mut snap = Snapshotter::default();
        snap.refresh().unwrap();
        let p = snap.iter().find(|p| p.pid == std::process::id()).unwrap();
        assert!(p.still_current());
        assert!(p.create_time > 0 && p.working_set > 0 && p.threads > 0);
        let mut cores = CoreSampler::default();
        let mut out = vec![];
        cores.sample(&mut out);
        cores.sample(&mut out);
        assert!(!out.is_empty());
        assert!(out.iter().all(|c| (0.0..=1.0).contains(c)));
    }
}
