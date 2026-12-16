use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
pub(super) fn copy(text: &str) -> io::Result<()> {
    send("/usr/bin/pbcopy", &[], text)
}

#[cfg(target_os = "linux")]
// A selection on X11 or Wayland needs an owner after the CLI exits.
// The system clipboard tools take ownership and detach on success.
pub(super) fn copy(text: &str) -> io::Result<()> {
    let available = |key| std::env::var_os(key).is_some_and(|s| !s.is_empty());
    if available("WAYLAND_DISPLAY") && send("/usr/bin/wl-copy", &[], text).is_ok() {
        return Ok(());
    }
    if available("DISPLAY")
        && (send("/usr/bin/xclip", &["-in", "-selection", "clipboard"], text).is_ok()
            || send("/usr/bin/xsel", &["--clipboard", "--input"], text).is_ok())
    {
        return Ok(());
    }
    Err(io::Error::other(
        "need a desktop session with wl-copy, xclip or xsel",
    ))
}

fn send(program: &str, args: &[&str], text: &str) -> io::Result<()> {
    // A socket pair allows a bounded write if a helper stalls before reading.
    let timeout = Duration::from_secs(2);
    let (read, mut write) = UnixStream::pair()?;
    write.set_write_timeout(Some(timeout))?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::from(OwnedFd::from(read)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    let result = (|| {
        write.write_all(text.as_bytes())?;
        drop(write);
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if start.elapsed() >= timeout {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })();
    match result {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(io::Error::other(format!(
            "Clipboard helper exited with {status}"
        ))),
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(err)
        }
    }
}
