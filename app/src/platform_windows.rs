pub(super) fn show_error_dialog(msg: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::{PCWSTR, w};
    let wide: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16 valid for the synchronous `MessageBoxW` call.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            w!("hogwatch"),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Reattach to parent console ONLY when stdout is not already redirected (e.g. a pipe or file).
/// Returns `true` if stdout/stderr is attached to a pipe, file, or console; `false` if GUI-detached.
pub(super) fn ensure_console() -> bool {
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain FFI calls; failure simply means no parent console is available.
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE).ok();
        if h.is_some_and(|h| !h.is_invalid() && !h.0.is_null()) {
            return true;
        }
        AttachConsole(ATTACH_PARENT_PROCESS).is_ok()
    }
}

pub(super) struct InstanceGuard(windows::Win32::Foundation::HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // SAFETY: we own this mutex handle and close it once on exit.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

pub(super) enum InstanceStatus {
    Acquired(InstanceGuard),
    AlreadyRunning,
    Failed,
}

pub(super) fn acquire_single_instance(room: bool) -> InstanceStatus {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;
    let key = if room {
        w!("Local\\hogwatch_room_instance_v1")
    } else {
        w!("Local\\hogwatch_single_instance_v1")
    };
    // SAFETY: static wide string name; handle is closed in `InstanceGuard::drop` or immediately below.
    let Ok(h) = (unsafe { CreateMutexW(None, false, key) }) else {
        return InstanceStatus::Failed;
    };
    // SAFETY: checks error state immediately following `CreateMutexW`.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: close duplicate handle before reporting AlreadyRunning.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
        return InstanceStatus::AlreadyRunning;
    }
    InstanceStatus::Acquired(InstanceGuard(h))
}

fn is_hogwatch_gui_pid(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    // SAFETY: query-limited handle is closed unconditionally before returning.
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: `h` is a valid query-limited handle and `buf`/`len` match capacity.
    let ok = unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .is_ok();
    // SAFETY: `h` was returned by `OpenProcess` above and is closed exactly once here.
    let _ = unsafe { CloseHandle(h) };
    if !ok || len == 0 {
        return false;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let fname = path.rsplit(['\\', '/']).next().unwrap_or(&path);
    fname.eq_ignore_ascii_case("hogwatch.exe")
}

/// Find the existing `hogwatch.exe` top-level window (never an Explorer folder or TUI console)
/// and bring it forward without un-maximizing a maximized window.
pub(super) fn activate_existing_window(expected_title: &'static str) {
    struct Search {
        expected: &'static str,
        found: Option<windows::Win32::Foundation::HWND>,
    }
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::BOOL;

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `Search` on our stack for the duration of `EnumWindows`.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut title = [0u16; 64];
            let n = GetWindowTextW(hwnd, &mut title);
            let search = &mut *(lparam.0 as *mut Search);
            if n <= 0 || String::from_utf16_lossy(&title[..n as usize]) != search.expected {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if is_hogwatch_gui_pid(pid) {
                search.found = Some(hwnd);
                return BOOL(0);
            }
            BOOL(1)
        }
    }

    let mut search = Search {
        expected: expected_title,
        found: None,
    };
    let lparam = LPARAM((&raw mut search) as isize);
    // SAFETY: `search` lives on stack across the synchronous `EnumWindows` traversal.
    unsafe {
        let _ = EnumWindows(Some(enum_cb), lparam);
        if let Some(hwnd) = search.found {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
