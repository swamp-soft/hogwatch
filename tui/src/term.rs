//! Shared input vocabulary for the two native terminal backends.
#[cfg_attr(windows, path = "term_windows.rs")]
#[cfg_attr(unix, path = "term_linux.rs")]
mod platform;
pub use platform::Terminal;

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
    Insert,
    F(u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    /// Nobody pressed the key for this event: it is still held down, or part of pasted text. Not
    /// every terminal tells the two apart from typing, so `false` proves nothing.
    pub repeat: bool,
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
