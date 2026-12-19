//! Shared Windows, Linux and macOS sampling engine, termination planner, formatting, settings, and benchmark runner
//! used by both the desktop GUI (`hogwatch`) and the terminal UI (`hogwatch-tui`).

// The web demo reads nothing from a machine, so much of the engine is unused there.
#![cfg_attr(target_arch = "wasm32", allow(dead_code, unused_imports))]

pub mod bench;
pub mod cli;
pub mod clipboard;
pub mod clock;
pub mod dashboard;
pub mod demo;
pub mod displays;
pub mod export;
pub mod fmt;
pub mod hardware;
pub mod iostats;
pub mod kill;
pub mod memory;
pub mod model;
pub mod onboarding;
pub mod queue;
pub mod report;
pub mod sampler;
pub mod sensors;
pub mod settings;
#[cfg(windows)]
pub mod sys;
#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
pub mod sys;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
pub mod sys;
#[cfg(target_arch = "wasm32")]
#[path = "web.rs"]
pub mod sys;
pub mod theme;

/// Whether ending processes, and the Windows wording around it, applies. The web demo shows an
/// invented Windows machine.
pub const WINDOWS: bool = cfg!(any(windows, target_arch = "wasm32"));

/// This process. A browser page has no process ID.
pub fn own_pid() -> u32 {
    #[cfg(target_arch = "wasm32")]
    return 0;
    #[cfg(not(target_arch = "wasm32"))]
    std::process::id()
}

/// Cap the read itself so a concurrent writer cannot bypass a metadata size check.
fn read_small_text(input: impl std::io::Read) -> Option<String> {
    use std::io::Read;
    const LIMIT: usize = 64 * 1024;
    let mut text = String::new();
    input
        .take(LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= LIMIT).then_some(text)
}

#[test]
fn small_text_rejects_oversize_and_invalid_utf8() {
    assert!(read_small_text(&vec![b'a'; 65536][..]).is_some());
    assert!(read_small_text(&vec![b'a'; 65537][..]).is_none());
    assert!(read_small_text(&[0xff][..]).is_none());
}
