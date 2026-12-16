//! Shared command output. A consumer such as "head" can stop reading early.
use std::io::{self, Write};

use crate::theme::{self, ThemeRegistry};

/// Emit a CLI response and flush it before choosing the process exit status.
pub fn output(write: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> u8 {
    let mut out = io::stdout().lock();
    status(write(&mut out).and_then(|()| out.flush()).map(|()| 0))
}

pub(crate) fn status(result: io::Result<u8>) -> u8 {
    match result {
        Ok(code) => code,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(e) => {
            let _ = writeln!(io::stderr().lock(), "error: {e}");
            1
        }
    }
}

/// Print the same self-contained worker guide shipped in the platform archives.
pub fn agent_guide(out: &mut dyn Write) -> io::Result<()> {
    out.write_all(include_bytes!("../../agents/AGENTS.md"))
}

pub fn list_themes(out: &mut dyn Write, registry: &ThemeRegistry) -> io::Result<()> {
    for t in registry.all() {
        let flags = match (t.light, t.oled_shift) {
            (true, _) => " [light]",
            (false, true) => " [OLED burn-in shift]",
            _ => "",
        };
        writeln!(out, "{:<14} {}{} — {}", t.id, t.name, flags, t.description)?;
    }
    if let Some(dir) = theme::shared_dir() {
        writeln!(out, "\nShared themes folder  {}", dir.display())?;
    }
    if let Some(dir) = theme::themes_dir() {
        writeln!(out, "\nCustom themes folder: {}", dir.display())?;
    }
    Ok(())
}
