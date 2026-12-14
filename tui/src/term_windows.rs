//! RAII Win32 Console terminal driver: raw input + mouse + resize via `ReadConsoleInputW`,
//! TrueColor VT100 alternate screen, panic/Ctrl-handler restoration, zero-CPU idle wait via
//! `WaitForSingleObject`, and native Win32 clipboard.

use std::io::{self, Write};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Foundation::{GlobalFree, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Console::{
    CONSOLE_MODE, CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, ENABLE_EXTENDED_FLAGS,
    ENABLE_LINE_INPUT, ENABLE_MOUSE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT,
    ENABLE_QUICK_EDIT_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WINDOW_INPUT,
    FROM_LEFT_1ST_BUTTON_PRESSED, GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle,
    INPUT_RECORD, KEY_EVENT, MOUSE_EVENT, MOUSE_WHEELED, RIGHTMOST_BUTTON_PRESSED,
    ReadConsoleInputW, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetConsoleMode,
    WINDOW_BUFFER_SIZE_EVENT, WriteConsoleA,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::BOOL;

const CF_UNICODETEXT: u32 = 13;
const RIGHT_ALT_PRESSED: u32 = 0x0001;
const LEFT_CTRL_PRESSED: u32 = 0x0008;
const RIGHT_CTRL_PRESSED: u32 = 0x0004;
const SHIFT_PRESSED: u32 = 0x0010;
const DOUBLE_CLICK_FLAG: u32 = 0x0002;
const MOUSE_MOVED_FLAG: u32 = 0x0001;

const RESTORE_SEQ: &[u8] = b"\x1b[?2026l\x1b[0m\x1b[?25h\x1b[?1049l";

static RESTORE_ACTIVE: AtomicBool = AtomicBool::new(false);
static SAVED_IN_MODE: AtomicU32 = AtomicU32::new(0);
static SAVED_OUT_MODE: AtomicU32 = AtomicU32::new(0);
static HOOKS_INSTALLED: Once = Once::new();

/// Idempotently leave alternate screen, re-show cursor, and restore saved console modes.
/// Uses `WriteConsoleA` directly so it cannot deadlock on Rust's stdout mutex inside a panic or
/// console control handler (critical when release builds use `panic = "abort"`).
fn restore_terminal_now() {
    if !RESTORE_ACTIVE.swap(false, Ordering::AcqRel) {
        return;
    }
    let in_mode = CONSOLE_MODE(SAVED_IN_MODE.load(Ordering::Acquire));
    let out_mode = CONSOLE_MODE(SAVED_OUT_MODE.load(Ordering::Acquire));
    // SAFETY: standard handle lookups + direct Win32 console restore calls.
    unsafe {
        if let Ok(stdout) = GetStdHandle(STD_OUTPUT_HANDLE) {
            let mut written = 0u32;
            let _ = WriteConsoleA(stdout, RESTORE_SEQ, Some(&mut written), None);
            let _ = SetConsoleMode(stdout, out_mode);
        }
        if let Ok(stdin) = GetStdHandle(STD_INPUT_HANDLE) {
            let _ = SetConsoleMode(stdin, in_mode);
        }
    }
}

unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> BOOL {
    restore_terminal_now();
    // Return FALSE so the default handler finishes terminating the process cleanly.
    BOOL(0)
}

fn install_restore_hooks() {
    HOOKS_INSTALLED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal_now();
            prev(info);
        }));
        // SAFETY: `ctrl_handler` is an extern "system" function safe to call from OS control thread.
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
        }
    });
}

use super::{Event, Key, Modifiers, MouseKind};

#[derive(Debug)]
pub struct Terminal {
    stdin: HANDLE,
    stdout: HANDLE,
    last_buttons: u32,
}

impl Terminal {
    pub fn enter() -> io::Result<Self> {
        // SAFETY: standard handle queries with constant IDs.
        let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) }.map_err(io::Error::other)?;
        // SAFETY: standard handle queries with constant IDs.
        let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.map_err(io::Error::other)?;

        let mut orig_in = CONSOLE_MODE(0);
        let mut orig_out = CONSOLE_MODE(0);
        // SAFETY: valid console handles and live out-pointers.
        unsafe { GetConsoleMode(stdin, &mut orig_in) }.map_err(|e| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("hogwatch-tui requires an interactive console ({e})"),
            )
        })?;
        // SAFETY: valid console handles and live out-pointers.
        unsafe { GetConsoleMode(stdout, &mut orig_out) }.map_err(|e| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("hogwatch-tui requires an interactive console ({e})"),
            )
        })?;

        install_restore_hooks();
        SAVED_IN_MODE.store(orig_in.0, Ordering::Release);
        SAVED_OUT_MODE.store(orig_out.0, Ordering::Release);
        RESTORE_ACTIVE.store(true, Ordering::Release);

        let new_out = orig_out | ENABLE_VIRTUAL_TERMINAL_PROCESSING | ENABLE_PROCESSED_OUTPUT;
        let new_in = (orig_in
            & !(ENABLE_ECHO_INPUT
                | ENABLE_LINE_INPUT
                | ENABLE_PROCESSED_INPUT
                | ENABLE_QUICK_EDIT_MODE))
            | ENABLE_WINDOW_INPUT
            | ENABLE_MOUSE_INPUT
            | ENABLE_EXTENDED_FLAGS;

        // SAFETY: setting console modes on our saved handles; restore hook / Drop restores them.
        unsafe {
            let _ = SetConsoleMode(stdout, new_out);
            let _ = SetConsoleMode(stdin, new_in);
        }

        let enter_res = (|| -> io::Result<()> {
            let mut out = io::stdout().lock();
            out.write_all(b"\x1b[?1049h\x1b[?25l\x1b]0;hogwatch TUI\x07")?;
            out.flush()
        })();
        if let Err(e) = enter_res {
            restore_terminal_now();
            return Err(e);
        }

        Ok(Self {
            stdin,
            stdout,
            last_buttons: 0,
        })
    }

    pub fn size(&self) -> (u16, u16) {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        // SAFETY: valid console stdout handle and live out-struct.
        if unsafe { GetConsoleScreenBufferInfo(self.stdout, &mut info) }.is_ok() {
            let w = (info.srWindow.Right - info.srWindow.Left + 1).max(1) as u16;
            let h = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1) as u16;
            (w, h)
        } else {
            (120, 36)
        }
    }

    pub fn write_frame(&self, ansi: &str) -> io::Result<()> {
        if ansi.is_empty() || !RESTORE_ACTIVE.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut out = io::stdout().lock();
        out.write_all(ansi.as_bytes())?;
        out.flush()
    }

    /// Block efficiently until a console input event arrives or `timeout_ms` elapses.
    pub fn poll(&mut self, timeout_ms: u32) -> Option<Event> {
        // SAFETY: valid waitable console input handle.
        let wait = unsafe { WaitForSingleObject(self.stdin, timeout_ms) };
        if wait != WAIT_OBJECT_0 {
            return None;
        }
        let mut rec = [INPUT_RECORD::default(); 1];
        let mut read = 0u32;
        // SAFETY: `rec` has space for 1 INPUT_RECORD; `read` is a live out-pointer.
        if unsafe { ReadConsoleInputW(self.stdin, &mut rec, &mut read) }.is_err() || read == 0 {
            return None;
        }
        let r = rec[0];
        match r.EventType as u32 {
            KEY_EVENT => {
                // SAFETY: `EventType == KEY_EVENT` selects `KeyEvent`.
                let k = unsafe { r.Event.KeyEvent };
                if !k.bKeyDown.as_bool() {
                    return None;
                }
                let state = k.dwControlKeyState;
                // On European/international keyboards, Windows reports AltGr as LEFT_CTRL + RIGHT_ALT.
                // Never treat AltGr as a Ctrl shortcut so characters like `\`, `@`, `|`, `{`, `[`, `ć` work.
                let right_alt = (state & RIGHT_ALT_PRESSED) != 0;
                let altgr = right_alt && (state & LEFT_CTRL_PRESSED) != 0;
                let ctrl = !altgr && (state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED)) != 0;
                let shift = (state & SHIFT_PRESSED) != 0;
                let mods = Modifiers { ctrl, shift };
                let vk = k.wVirtualKeyCode;
                // SAFETY: `uChar.UnicodeChar` is always populated by `ReadConsoleInputW`.
                let uc = unsafe { k.uChar.UnicodeChar };
                let key = match vk {
                    0x0D => Key::Enter,
                    0x1B => Key::Esc,
                    0x08 => Key::Backspace,
                    0x09 => {
                        if shift {
                            Key::BackTab
                        } else {
                            Key::Tab
                        }
                    }
                    0x26 => Key::Up,
                    0x28 => Key::Down,
                    0x25 => Key::Left,
                    0x27 => Key::Right,
                    0x21 => Key::PageUp,
                    0x22 => Key::PageDown,
                    0x24 => Key::Home,
                    0x23 => Key::End,
                    0x2E => Key::Delete,
                    0x70..=0x7B => Key::F((vk - 0x70 + 1) as u8),
                    _ if ctrl && (0x41..=0x5A).contains(&vk) => {
                        let ch = (b'a' + (vk - 0x41) as u8) as char;
                        Key::Char(ch)
                    }
                    _ if uc >= 0x20 => Key::Char(char::from_u32(uc as u32)?),
                    _ => return None,
                };
                Some(Event::Key(key, mods))
            }
            MOUSE_EVENT => {
                // SAFETY: `EventType == MOUSE_EVENT` selects `MouseEvent`.
                let m = unsafe { r.Event.MouseEvent };
                let x = m.dwMousePosition.X.max(0) as u16;
                let y = m.dwMousePosition.Y.max(0) as u16;
                let flags = m.dwEventFlags;
                let buttons = m.dwButtonState;
                let prev = self.last_buttons;
                self.last_buttons = buttons;
                if flags & MOUSE_WHEELED != 0 {
                    let delta = (buttons >> 16) as i16;
                    let kind = if delta > 0 {
                        MouseKind::WheelUp
                    } else {
                        MouseKind::WheelDown
                    };
                    return Some(Event::Mouse { x, y, kind });
                }
                if flags & DOUBLE_CLICK_FLAG != 0 && (buttons & FROM_LEFT_1ST_BUTTON_PRESSED) != 0 {
                    return Some(Event::Mouse {
                        x,
                        y,
                        kind: MouseKind::DoubleClick,
                    });
                }
                if flags & MOUSE_MOVED_FLAG == 0 {
                    let newly_pressed = buttons & !prev;
                    if newly_pressed & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                        return Some(Event::Mouse {
                            x,
                            y,
                            kind: MouseKind::LeftClick,
                        });
                    }
                    if newly_pressed & RIGHTMOST_BUTTON_PRESSED != 0 {
                        return Some(Event::Mouse {
                            x,
                            y,
                            kind: MouseKind::RightClick,
                        });
                    }
                }
                None
            }
            WINDOW_BUFFER_SIZE_EVENT => {
                let (w, h) = self.size();
                Some(Event::Resize(w, h))
            }
            _ => None,
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore_terminal_now();
    }
}

/// Copy UTF-8 text to the Windows clipboard via `CF_UNICODETEXT`.
pub fn copy_to_clipboard(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: standard Win32 clipboard sequence; on failure we free `hmem`, on success the OS owns it.
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let ok = (|| {
            if EmptyClipboard().is_err() {
                return false;
            }
            let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
                return false;
            };
            let ptr = GlobalLock(hmem);
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
            let _ = GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))).is_err() {
                let _ = GlobalFree(Some(hmem));
                return false;
            }
            true
        })();
        let _ = CloseClipboard();
        ok
    }
}
