//! Linux tty input. Keep the alternate screen and termios lifetime together.
use super::{Event, Key, Modifiers, MouseKind};
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// 2004 asks the terminal to mark where pasted text starts and ends.
const ENTER: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b[?2004h";
const LEAVE: &[u8] = b"\x1b[?2026l\x1b[?2004l\x1b[?1006l\x1b[?1000l\x1b[0m\x1b[?25h\x1b[?1049l";
const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn restore(saved: &libc::termios) {
    // SAFETY: saved came from tcgetattr on stdin. The escape sequence is a static byte slice.
    unsafe {
        libc::tcsetattr(0, libc::TCSANOW, saved);
        libc::write(1, LEAVE.as_ptr().cast(), LEAVE.len());
    }
}

pub struct Terminal {
    saved: libc::termios,
    dimensions: (u16, u16),
    input: Input,
    last_click: Option<(u16, u16, Instant)>,
}

/// Bytes read from the terminal that are not events yet.
#[derive(Default)]
struct Input {
    pending: Vec<u8>,
    pasting: bool,
}

impl Input {
    /// The next event, once all of its bytes are here. The inner `None` is one to ignore.
    fn take(&mut self) -> Option<Option<Event>> {
        let (used, mut event) = decode(&self.pending)?;
        match &self.pending[..used] {
            PASTE_START => self.pasting = true,
            PASTE_END => self.pasting = false,
            _ => {}
        }
        if let Some(Event::Key(_, mods)) = &mut event {
            mods.repeat = self.pasting;
        }
        self.pending.drain(..used);
        Some(event)
    }

    /// The rest of a sequence did not arrive in time. What is here may be a lone Esc.
    fn give_up(&mut self) -> Option<Event> {
        let escape = self.pending == [27];
        // This may have been the end of a paste, and no other would come.
        if !self.pending.is_empty() && PASTE_END.starts_with(&self.pending) {
            self.pasting = false;
        }
        self.pending.clear();
        escape.then_some(Event::Key(Key::Esc, Modifiers::default()))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore(&self.saved);
    }
}

impl Terminal {
    pub fn enter() -> io::Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(io::Error::other(
                "Interactive terminal required. Try --jsonl or --tui-shot.",
            ));
        }
        let mut attr = std::mem::MaybeUninit::uninit();
        // SAFETY: tcgetattr writes to a live termios buffer, read only after success.
        let saved = unsafe {
            if libc::tcgetattr(0, attr.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            attr.assume_init()
        };
        let mut raw = saved;
        // Keep output processing enabled. Ctrl+C arrives as input and follows the normal quit path.
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::IEXTEN | libc::ISIG);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        let old = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore(&saved);
            old(info);
        }));
        // SAFETY: handlers only set a lock-free atomic. raw is initialized for this tty.
        unsafe {
            for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
                libc::signal(sig, stop as *const () as libc::sighandler_t);
            }
            if libc::tcsetattr(0, libc::TCSANOW, &raw) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let mut term = Self {
            saved,
            dimensions: (0, 0),
            input: Input::default(),
            last_click: None,
        };
        term.dimensions = term.size();
        let mut stdout = io::stdout().lock();
        stdout.write_all(ENTER)?;
        stdout.flush()?;
        Ok(term)
    }

    pub fn size(&self) -> (u16, u16) {
        let mut size = std::mem::MaybeUninit::<libc::winsize>::uninit();
        // SAFETY: TIOCGWINSZ fills a winsize on success.
        unsafe {
            if libc::ioctl(1, libc::TIOCGWINSZ, size.as_mut_ptr()) == 0 {
                let s = size.assume_init();
                return (s.ws_col.clamp(1, 1000), s.ws_row.clamp(1, 500));
            }
        }
        (120, 36)
    }

    pub fn write_frame(&self, ansi: &str) -> io::Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(ansi.as_bytes())?;
        out.flush()
    }

    pub fn poll(&mut self, timeout_ms: u32) -> Option<Event> {
        let quit = Event::Key(
            Key::Char('c'),
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        );
        if STOP.load(Ordering::Relaxed) {
            return Some(quit);
        }
        let size = self.size();
        if size != self.dimensions {
            self.dimensions = size;
            return Some(Event::Resize(size.0, size.1));
        }
        loop {
            if let Some(event) = self.input.take() {
                if let Some(Event::Mouse {
                    x,
                    y,
                    kind: MouseKind::LeftClick,
                }) = event
                {
                    let previous = self.last_click.replace((x, y, Instant::now()));
                    if previous.is_some_and(|(a, b, t)| {
                        (a, b) == (x, y) && t.elapsed() < Duration::from_millis(350)
                    }) {
                        self.last_click = None;
                        return Some(Event::Mouse {
                            x,
                            y,
                            kind: MouseKind::DoubleClick,
                        });
                    }
                }
                return event;
            }
            let mut fd = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            let wait = if self.input.pending.is_empty() {
                timeout_ms
            } else {
                30
            };
            // SAFETY: one initialized descriptor is writable for the entire call.
            if unsafe { libc::poll(&mut fd, 1, wait as i32) } <= 0 {
                return self.input.give_up();
            }
            let mut buf = [0; 256];
            // SAFETY: read writes at most buf.len() bytes into live stack storage.
            let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                return Some(quit);
            }
            self.input.pending.extend_from_slice(&buf[..n as usize]);
        }
    }
}

// Return None for a partial sequence, or consume an unsupported key without replaying its bytes.
fn decode(bytes: &[u8]) -> Option<(usize, Option<Event>)> {
    let first = *bytes.first()?;
    let mut mods = Modifiers::default();
    let mut used = 1;
    let key = match first {
        27 => {
            if !matches!(*bytes.get(1)?, b'[' | b'O') {
                return Some((1, Some(Event::Key(Key::Esc, mods))));
            }
            let Some(end) = bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b)) else {
                return (bytes.len() > 64).then_some((bytes.len(), None));
            };
            used = end + 3;
            match &bytes[2..used] {
                b"A" => Key::Up,
                b"B" => Key::Down,
                b"C" => Key::Right,
                b"D" => Key::Left,
                b"H" | b"1~" => Key::Home,
                b"F" | b"4~" => Key::End,
                b"Z" => Key::BackTab,
                b"5~" => Key::PageUp,
                b"6~" => Key::PageDown,
                b"3~" => Key::Delete,
                b"2~" => Key::Insert,
                b"P" | b"11~" => Key::F(1),
                b"Q" | b"12~" => Key::F(2),
                b"R" | b"13~" => Key::F(3),
                b"S" | b"14~" => Key::F(4),
                b"15~" => Key::F(5),
                b"17~" => Key::F(6),
                b"18~" => Key::F(7),
                [b'<', body @ .., b'M'] => return Some((used, mouse(body))),
                _ => return Some((used, None)),
            }
        }
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        8 | 127 => Key::Backspace,
        1..=26 => {
            mods.ctrl = true;
            Key::Char((b'a' + first - 1) as char)
        }
        32..=126 => Key::Char(first as char),
        0xc2..=0xf4 => {
            used = match first {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                _ => 4,
            };
            let Ok(s) = std::str::from_utf8(bytes.get(..used)?) else {
                return Some((1, None));
            };
            Key::Char(s.chars().next()?)
        }
        _ => return Some((1, None)),
    };
    Some((used, Some(Event::Key(key, mods))))
}

fn mouse(body: &[u8]) -> Option<Event> {
    let mut parts = std::str::from_utf8(body).ok()?.split(';');
    let kind = match parts.next()? {
        "0" => MouseKind::LeftClick,
        "2" => MouseKind::RightClick,
        "64" => MouseKind::WheelUp,
        "65" => MouseKind::WheelDown,
        _ => return None,
    };
    let mut coord = || parts.next()?.parse::<u16>().ok()?.checked_sub(1);
    Some(Event::Mouse {
        x: coord()?,
        y: coord()?,
        kind,
    })
}

#[test]
fn decodes_utf8_and_fragmented_terminal_events() {
    assert_eq!(decode(b"\x1b["), None);
    for (bytes, n) in [
        (b"\x1bOS".as_slice(), 4),
        (b"\x1b[14~", 4),
        (b"\x1b[15~", 5),
        (b"\x1b[17~", 6),
        (b"\x1b[18~", 7),
    ] {
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(
            decode(bytes),
            Some((
                bytes.len(),
                Some(Event::Key(Key::F(n), Modifiers::default()))
            ))
        );
    }
    assert_eq!(
        decode(b"\x1b[Bq"),
        Some((3, Some(Event::Key(Key::Down, Modifiers::default()))))
    );
    assert_eq!(
        decode("é".as_bytes()),
        Some((2, Some(Event::Key(Key::Char('é'), Modifiers::default()))))
    );
    assert_eq!(
        decode(b"\x1b[<64;1;7M").unwrap().1,
        Some(Event::Mouse {
            x: 0,
            y: 6,
            kind: MouseKind::WheelUp
        })
    );
}

#[test]
fn keys_between_the_marks_of_a_paste_are_not_typed() {
    // Every event in the bytes so far: the character, and whether it was pasted.
    let keys = |input: &mut Input, bytes: &[u8]| {
        input.pending.extend_from_slice(bytes);
        let mut keys = String::new();
        while let Some(event) = input.take() {
            if let Some(Event::Key(Key::Char(c), mods)) = event {
                keys.push(c);
                if mods.repeat {
                    keys.push('*');
                }
            }
        }
        keys
    };
    let mut input = Input::default();
    assert_eq!(keys(&mut input, b"a\x1b[200~xy\x1b[201~b"), "ax*y*b");

    // A slow connection can split a paste anywhere, a mark included.
    assert_eq!(keys(&mut input, b"\x1b[20"), "");
    assert_eq!(keys(&mut input, b"0~x"), "x*");
    assert_eq!(input.give_up(), None);
    assert_eq!(keys(&mut input, b"y"), "y*", "the paste is not over");
    assert_eq!(keys(&mut input, b"\x1b[201"), "");
    assert_eq!(keys(&mut input, b"~z"), "z");

    // Typing works again after a paste whose end was cut off.
    assert_eq!(keys(&mut input, b"\x1b[200~x\x1b[20"), "x*");
    assert_eq!(input.give_up(), None);
    assert_eq!(keys(&mut input, b"y"), "y");

    input.pending.push(27);
    assert_eq!(
        input.give_up(),
        Some(Event::Key(Key::Esc, Modifiers::default()))
    );
}
