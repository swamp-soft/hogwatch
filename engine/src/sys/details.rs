//! Per-process details that the snapshot does not carry: full exe path and command line.
//! Queried once per process lifetime (pid + creation time), never per tick.
//!
//! Both queries need only `PROCESS_QUERY_LIMITED_INFORMATION`, which a standard user holds for its own
//! processes and for many others. Protected and other-session processes simply yield `None`.

use std::sync::Arc;

use windows::Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, STILL_ACTIVE,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    TerminateProcess,
};
use windows::core::PWSTR;

use super::{UnicodeString, utf16_within};

/// ProcessCommandLineInformation (Windows 8.1+).
const PROCESS_COMMAND_LINE_INFORMATION: PROCESSINFOCLASS = PROCESSINFOCLASS(60);
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005_u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32 as i32;

/// Owned process handle, closed on drop.
#[derive(Debug)]
pub struct OwnedProcess(HANDLE);

impl OwnedProcess {
    pub fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<Self> {
        Self::try_open(pid, access).ok()
    }

    /// Like `open`, but keeps the Win32 error so callers can tell "gone" from "denied".
    pub fn try_open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<Self> {
        if pid == 0 || pid == 4 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        // SAFETY: plain FFI call; the returned handle is owned by `Self` and closed exactly once.
        unsafe { OpenProcess(access, false, pid) }.map(Self)
    }

    /// True once the process has an exit code (STILL_ACTIVE = 259 means running).
    pub fn has_exited(&self) -> bool {
        let mut code = 0u32;
        // SAFETY: valid handle with query rights; out-pointer is a live local.
        unsafe { GetExitCodeProcess(self.0, &mut code) }.is_ok() && code != STILL_ACTIVE.0 as u32
    }

    /// Creation time as FILETIME ticks, used to verify a pid still names the same process.
    pub fn create_time(&self) -> Option<i64> {
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: valid handle with query rights; out-pointers are live locals.
        unsafe { GetProcessTimes(self.0, &mut c, &mut e, &mut k, &mut u) }.ok()?;
        Some(((c.dwHighDateTime as i64) << 32) | c.dwLowDateTime as i64)
    }

    /// Borrow the owned handle for another query that needs the same process identity.
    pub(crate) fn handle(&self) -> HANDLE {
        self.0
    }

    /// Full Win32 image path, when the open handle permits the query.
    pub(crate) fn image_path(&self) -> Option<Arc<str>> {
        exe_path(self)
    }
}

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        // SAFETY: we own the handle and close it once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Debug, Clone, Default)]
pub struct Details {
    pub exe_path: Option<Arc<str>>,
    pub cmdline: Option<Arc<str>>,
}

/// Read exe path and command line. `expected_create_time` guards against pid reuse between the snapshot
/// and the open: if the opened process is younger, nothing is returned.
pub fn query(pid: u32, expected_create_time: i64) -> Details {
    let Some(h) = OwnedProcess::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return Details::default();
    };
    // Fail closed: if the creation time cannot be read we cannot prove this is the same process.
    if h.create_time() != Some(expected_create_time) {
        return Details::default();
    }
    Details {
        exe_path: exe_path(&h),
        cmdline: cmdline(&h),
    }
}

fn exe_path(h: &OwnedProcess) -> Option<Arc<str>> {
    // Fast stack buffer covers ~99.9% of paths; retry with a 32K heap buffer for extended long paths
    // so an overly long path never silently degrades to `None` (name-only classification).
    let mut stack = [0u16; 1024];
    let mut len = stack.len() as u32;
    // SAFETY: `stack` is valid for `len` u16s; the API writes at most that many and updates `len`.
    if unsafe {
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(stack.as_mut_ptr()), &mut len)
    }
    .is_ok()
    {
        let s = String::from_utf16_lossy(&stack[..len as usize]);
        return Some(Arc::from(s.strip_prefix(r"\\?\").unwrap_or(&s)));
    }
    let mut wide = vec![0u16; 32_768];
    let mut wlen = wide.len() as u32;
    // SAFETY: `wide` is valid for `wlen` u16s; the API writes at most that many and updates `wlen`.
    unsafe {
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(wide.as_mut_ptr()), &mut wlen)
    }
    .ok()?;
    let s = String::from_utf16_lossy(&wide[..wlen as usize]);
    Some(Arc::from(s.strip_prefix(r"\\?\").unwrap_or(&s)))
}

fn cmdline(h: &OwnedProcess) -> Option<Arc<str>> {
    // Fast path uses a 4 KB stack buffer (zero heap alloc for ~99% of processes); only falls back to a
    // heap `Vec<u64>` when a command line exceeds 4 KB.
    const HEADER: usize = std::mem::size_of::<UnicodeString>();
    const MAX_CMDLINE_BYTES: usize = 512 * 1024;
    let mut stack_buf = [0u64; 4096 / 8];
    let mut heap_buf: Vec<u64> = Vec::new();
    for attempt in 0..2 {
        let slice: &mut [u64] = if attempt == 0 {
            &mut stack_buf
        } else {
            &mut heap_buf
        };
        let cap = (slice.len() * 8) as u32;
        let mut needed = 0u32;
        // SAFETY: `slice` is valid for `cap` bytes and 8-aligned; the kernel writes at most `cap` bytes.
        let st = unsafe {
            NtQueryInformationProcess(
                h.0,
                PROCESS_COMMAND_LINE_INFORMATION,
                slice.as_mut_ptr().cast(),
                cap,
                &mut needed,
            )
        };
        if st.0 == STATUS_INFO_LENGTH_MISMATCH
            || st.0 == STATUS_BUFFER_OVERFLOW
            || st.0 == STATUS_BUFFER_TOO_SMALL
        {
            if attempt == 0 {
                let want_bytes = (needed as usize).clamp(HEADER, MAX_CMDLINE_BYTES);
                heap_buf = vec![0u64; want_bytes.div_ceil(8) + 1];
                continue;
            }
            return None;
        }
        if st.is_err() {
            return None;
        }
        let valid = if needed == 0 {
            cap as usize
        } else {
            (needed as usize).min(cap as usize)
        };
        if valid < HEADER {
            return None;
        }
        // SAFETY: `slice` holds at least HEADER initialised bytes (checked above) and is 8-aligned, matching
        // the x64 UNICODE_STRING layout asserted in `sys`.
        let header = unsafe { &*slice.as_ptr().cast::<UnicodeString>() };
        let chars = utf16_within(slice, valid, header.buffer as usize, header.length as usize)?;
        let s = String::from_utf16_lossy(chars);
        let t = s.trim();
        return if t.is_empty() {
            None
        } else {
            Some(Arc::from(t))
        };
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillError {
    /// Could not open with terminate rights (protected or elevated).
    AccessDenied,
    /// The process exited before we got to it (e.g. it ended with its child); nothing to do.
    AlreadyExited,
    /// The pid now names a different process; nothing was done.
    PidReused,
    Failed,
}

/// Terminate exactly the process lifetime (pid, create_time). Refuses if the pid was reused.
pub fn terminate(pid: u32, create_time: i64) -> Result<(), KillError> {
    let h = match OwnedProcess::try_open(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)
    {
        Ok(h) => h,
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => {
            return Err(KillError::AlreadyExited);
        }
        Err(_) => return Err(KillError::AccessDenied),
    };
    match h.create_time() {
        Some(ct) if ct == create_time => {}
        Some(_) => return Err(KillError::PidReused),
        None => return Err(KillError::Failed),
    }
    // An exited process object lingers while anyone holds a handle, and TerminateProcess then fails with
    // access denied: report that as "already exited", not as a failure.
    if h.has_exited() {
        return Err(KillError::AlreadyExited);
    }
    // SAFETY: valid handle opened with PROCESS_TERMINATE.
    match unsafe { TerminateProcess(h.0, 1) } {
        Ok(()) => Ok(()),
        Err(_) if h.has_exited() => Err(KillError::AlreadyExited),
        Err(_) => Err(KillError::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own_create_time() -> i64 {
        OwnedProcess::open(std::process::id(), PROCESS_QUERY_LIMITED_INFORMATION)
            .unwrap()
            .create_time()
            .unwrap()
    }

    #[test]
    fn reads_own_exe_path_and_command_line() {
        let d = query(std::process::id(), own_create_time());
        let exe = d.exe_path.expect("exe path");
        assert!(exe.to_ascii_lowercase().ends_with(".exe"), "{exe}");
        assert!(!exe.starts_with(r"\\?\"));
        let cl = d.cmdline.expect("cmdline");
        let stem = std::path::Path::new(&*exe)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(cl.contains(&stem), "cmdline {cl} should name {stem}");
    }

    #[test]
    fn refuses_details_when_creation_time_does_not_match() {
        let d = query(std::process::id(), own_create_time() + 1);
        assert!(d.exe_path.is_none() && d.cmdline.is_none());
    }

    #[test]
    fn system_process_yields_nothing_instead_of_failing() {
        let d = query(4, 0);
        assert!(d.exe_path.is_none());
    }

    #[test]
    fn terminate_refuses_reused_pid_and_kills_the_right_child() {
        // ping directly (not via cmd) so killing it leaves no orphan behind.
        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let ct = OwnedProcess::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .unwrap()
            .create_time()
            .unwrap();
        assert_eq!(terminate(pid, ct + 1), Err(KillError::PidReused));
        assert!(
            child.try_wait().unwrap().is_none(),
            "still running after refused kill"
        );
        assert_eq!(terminate(pid, ct), Ok(()));
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(1));
        drop(child); // release our handle so the process object can go away
        let again = terminate(pid, ct);
        assert!(
            matches!(again, Err(KillError::AlreadyExited | KillError::PidReused)),
            "ending an exited process is not reported as a failure: {again:?}"
        );
    }
}
