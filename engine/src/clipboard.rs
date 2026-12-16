//! Short-lived command line and terminal copies share the same clipboard path.
//! No shell, terminal escape transport, clipboard reads or permanent daemon.
use std::io;

#[cfg_attr(windows, path = "clipboard/windows.rs")]
#[cfg_attr(target_os = "linux", path = "clipboard/linux.rs")]
mod platform;

pub fn copy(text: &str) -> io::Result<()> {
    if text.is_empty() || text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected nonempty text without NULs",
        ));
    }
    platform::copy(text)
}
