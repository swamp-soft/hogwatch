use std::io;
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::w;

// These guards stay on the calling thread and span only the synchronous copy.
struct Owner(HWND);
impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: created on this thread, never published or destroyed elsewhere.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: constructed only after this thread acquires the clipboard.
        let _ = unsafe { CloseClipboard() };
    }
}

struct Buffer(HGLOBAL);
impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: an unlocked allocation we still own. On success ownership
        // moves to the clipboard and this guard is forgotten.
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

pub(super) fn copy(text: &str) -> io::Result<()> {
    // Prepare the complete replacement before touching the previous contents.
    let normalized = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let wide: Vec<u16> = normalized.encode_utf16().chain([0]).collect();
    let bytes = std::mem::size_of_val(wide.as_slice());
    // SAFETY: nonzero size includes the terminator. The live moveable block
    // is locked while copying exactly that many bytes, then unlocked once.
    let buffer = unsafe {
        let buffer = Buffer(GlobalAlloc(GMEM_MOVEABLE, bytes)?);
        let dst = GlobalLock(buffer.0);
        if dst.is_null() {
            return Err(io::Error::last_os_error());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst.cast::<u16>(), wide.len());
        let _ = GlobalUnlock(buffer.0);
        buffer
    };
    // SAFETY: static UTF-16 strings, built-in class, message-only parent and
    // no application callbacks or borrowed window data. Never shows a window.
    let owner = Owner(unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!(""),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?
    });
    // Another process can hold the clipboard briefly during a paste.
    let mut retries = 8;
    let _open = loop {
        // SAFETY: the owning window remains live until after CloseClipboard.
        match unsafe { OpenClipboard(Some(owner.0)) } {
            Ok(()) => break Open,
            Err(e) if retries == 0 => return Err(e.into()),
            Err(_) => {
                retries -= 1;
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    // SAFETY: this thread owns the open clipboard. The unlocked moveable
    // allocation contains terminated CF_UNICODETEXT. Transfer it only on success.
    unsafe {
        EmptyClipboard()?;
        SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(buffer.0.0)))?;
    }
    std::mem::forget(buffer);
    Ok(())
}
