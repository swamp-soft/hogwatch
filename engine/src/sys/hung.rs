//! Fast, non-blocking detector for unresponsive desktop GUI windows (`IsHungAppWindow`).
//!
//! Enumerates visible top-level windows once per tick (~0.1–0.2 ms) without opening any process
//! handles or sending blocking messages. Callers reuse a `HashSet<u32>` so steady-state ticks make
//! zero heap allocations.

use std::collections::HashSet;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsHungAppWindow, IsWindowVisible,
};
use windows::core::BOOL;

/// Populate `out` with PIDs that currently own at least one visible, unresponsive top-level window.
pub fn collect_hung_pids(out: &mut HashSet<u32>) {
    out.clear();

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `out` on the caller's stack for the duration of `EnumWindows`.
        unsafe {
            if IsWindowVisible(hwnd).as_bool() && IsHungAppWindow(hwnd).as_bool() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != 0 {
                    let set = &mut *(lparam.0 as *mut HashSet<u32>);
                    set.insert(pid);
                }
            }
            BOOL(1)
        }
    }

    let lparam = LPARAM((out as *mut HashSet<u32>) as isize);
    // SAFETY: `out` remains live and exclusively borrowed across the synchronous `EnumWindows` walk.
    unsafe {
        let _ = EnumWindows(Some(enum_cb), lparam);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_hung_pids_runs_without_panicking_and_excludes_zero() {
        let mut set = HashSet::new();
        set.insert(0);
        collect_hung_pids(&mut set);
        assert!(!set.contains(&0));
    }
}
