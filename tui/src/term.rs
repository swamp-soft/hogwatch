//! Shared input vocabulary for the two native terminal backends.
#[cfg_attr(windows, path = "term_windows.rs")]
#[cfg_attr(target_os = "linux", path = "term_linux.rs")]
mod platform;
pub use platform::{Terminal, copy_to_clipboard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Backspace,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Delete,
    F(u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseKind {
    LeftClick,
    DoubleClick,
    RightClick,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Key(Key, Modifiers),
    Mouse { x: u16, y: u16, kind: MouseKind },
    Resize(u16, u16),
}
