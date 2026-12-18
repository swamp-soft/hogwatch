//! The Memory page (F9) in the terminal: the window app's sections, in boxes. The numbers and
//! words come from `hogwatch_engine::memory::view`; this module only lays them out.

use hogwatch_engine::fmt;
use hogwatch_engine::memory::view::{self, Kind, Section};
use hogwatch_engine::memory::{Snapshot, series};

use super::{Canvas, Key, Rect, Style, Theme, TuiApp};

/// Columns for a page `w` cells wide.
fn columns(w: u16) -> usize {
    match w {
        0..=95 => 1,
        96..=149 => 2,
        _ => 3,
    }
}

fn colors(kind: Kind, t: &Theme) -> (super::Rgb, super::Rgb) {
    match kind {
        Kind::Memory => (t.ram, t.vram),
        Kind::Paging => (t.ram, t.warn),
        Kind::Gpu => (t.vram, t.gpu),
    }
}

/// The charts of `sec` that have at least two points.
fn charts<'a>(s: &'a Snapshot, sec: &'a Section) -> impl Iterator<Item = &'a view::Chart> {
    sec.charts.iter().filter(|c| s.series(&c.series).len() > 1)
}

/// Rows a section's box needs: borders, headline, meter, charts, rows and note.
fn height(s: &Snapshot, sec: &Section) -> u16 {
    let lines = charts(s, sec).count();
    let chart = match lines {
        0 => 0,
        1 => 2,
        n => n,
    };
    let body = 1 + usize::from(sec.meter.is_some()) + chart + sec.rows.len();
    u16::try_from(body + usize::from(sec.note.is_some()) + 2).unwrap_or(u16::MAX)
}

/// The furthest the page scrolls, in rows of sections: the first row from which every remaining
/// row fits in `room` lines. Scrolling further would only empty the page. A last row taller than
/// the page can still be reached.
fn max_scroll(heights: &[u16], room: u16) -> usize {
    let mut first = heights.len();
    let mut used = 0u16;
    while first > 0 {
        let next = used.saturating_add(heights[first - 1]);
        if next > room {
            break;
        }
        used = next;
        first -= 1;
    }
    first.min(heights.len().saturating_sub(1))
}

fn keys(w: u16) -> &'static str {
    if w < 60 {
        " Esc Back  ↑↓ Scroll  q Quit"
    } else if w < 100 {
        " Esc/F9 Back  ↑↓ Scroll  Space Pause  q Quit"
    } else {
        " Esc/F9 Back  ↑↓ Scroll by row  Home/End  F6 Specs  Space Pause  q Quit"
    }
}

impl TuiApp {
    /// Open the Memory page.
    pub fn show_memory(&mut self) {
        self.hide_room();
        self.sensors.open = false;
        self.io.open = false;
        self.memory_open = true;
        self.memory_scroll = 0;
    }

    pub(super) fn memory_key(&mut self, key: Key) {
        match key {
            Key::Up | Key::Char('k') => self.memory_scroll = self.memory_scroll.saturating_sub(1),
            Key::Down | Key::Char('j') => self.memory_scroll = self.memory_scroll.saturating_add(1),
            Key::PageUp | Key::Home => self.memory_scroll = 0,
            Key::PageDown | Key::End => self.memory_scroll = usize::MAX,
            _ => {}
        }
    }

    pub(super) fn draw_memory(&mut self, c: &mut Canvas, r: Rect) {
        let t = &self.theme;
        let snapshot = self.frame.as_ref().and_then(|f| f.memory.clone());
        let samples = snapshot
            .as_ref()
            .map_or(0, |s| s.series(series::RAM_USED).len());
        let status = if self.paused { "Paused" } else { "Live" };
        let header = format!(
            " HOGWATCH  /  Memory    {status}   ·   {}s   ·   {}",
            self.interval,
            fmt::spark_window(samples, self.interval)
        );
        c.fill_rect(
            Rect::new(r.x, r.y, r.w, 1),
            ' ',
            Style::new(t.text, t.panel),
        );
        c.text_elided(r.x, r.y, r.w, &header, Style::new(t.text, t.panel).bold());
        let footer = Rect::new(r.x, r.bottom().saturating_sub(1), r.w, 1);
        c.fill_rect(footer, ' ', Style::new(t.text, t.panel));
        c.text_elided(r.x, footer.y, r.w, keys(r.w), Style::new(t.text, t.panel));
        let body = Rect::new(r.x, r.y + 2, r.w, r.h.saturating_sub(3));
        let Some(s) = snapshot else {
            c.text_elided(
                r.x + 1,
                body.y,
                r.w.saturating_sub(2),
                "Waiting for the first memory sample.",
                Style::new(t.text2, t.bg),
            );
            return;
        };
        let sections = view::sections(&s);
        let cols = columns(r.w);
        let rows: Vec<&[Section]> = sections.chunks(cols).collect();
        let heights: Vec<u16> = rows
            .iter()
            .map(|row| row.iter().map(|sec| height(&s, sec)).max().unwrap_or(4))
            .collect();
        self.memory_scroll = self.memory_scroll.min(max_scroll(&heights, body.h));
        let w = body.w / cols as u16;
        let mut y = body.y;
        let mut hidden = 0;
        for (n, row) in rows.iter().enumerate().skip(self.memory_scroll) {
            let left = body.bottom().saturating_sub(y);
            if left < 4 {
                hidden = rows.len() - n;
                break;
            }
            let h = heights[n].min(left);
            for (i, sec) in row.iter().enumerate() {
                let x = body.x + i as u16 * w;
                let bw = if i + 1 == cols { body.right() - x } else { w };
                section(c, Rect::new(x, y, bw, h), &s, sec, t);
            }
            if h < heights[n] {
                hidden = rows.len() - n;
                break;
            }
            y += h;
        }
        if hidden > 0 {
            let more = format!(" ↓ {hidden} more  ");
            let x = r.right().saturating_sub(more.chars().count() as u16);
            c.text_elided(
                x,
                footer.y,
                r.right() - x,
                &more,
                Style::new(t.warn, t.panel),
            );
        }
    }
}

fn section(c: &mut Canvas, r: Rect, s: &Snapshot, sec: &Section, t: &Theme) {
    let (a, b) = colors(sec.kind, t);
    c.draw_box(r, t.card, t.border, Some((&sec.title, a)));
    let inner = r.inner(2, 1);
    if inner.w < 8 || inner.h == 0 {
        return;
    }
    let end = inner.bottom();
    let mut y = inner.y;
    let vw = c.text_elided(
        inner.x,
        y,
        inner.w,
        &sec.value,
        Style::new(t.text, t.card).bold(),
    );
    if inner.w > vw + 4 {
        c.text_elided(
            inner.x + vw + 2,
            y,
            inner.w - vw - 2,
            &sec.detail,
            Style::new(t.text3, t.card),
        );
    }
    y += 1;
    if let Some(level) = sec.meter
        && y < end
    {
        c.draw_bar(Rect::new(inner.x, y, inner.w, 1), level, a, t.track, t.card);
        y += 1;
    }
    let lines: Vec<_> = charts(s, sec).collect();
    let tall = if lines.len() == 1 { 2 } else { 1 };
    let label_w = if lines.len() > 1 {
        let longest = lines.iter().map(|l| l.label.chars().count()).max();
        (longest.unwrap_or(0) as u16 + 2).min(inner.w / 3)
    } else {
        0
    };
    for chart in &lines {
        if y + tall > end {
            break;
        }
        let color = if chart.secondary { b } else { a };
        if label_w > 0 {
            c.text_elided(
                inner.x,
                y,
                label_w - 1,
                chart.label,
                Style::new(color, t.card),
            );
        }
        c.draw_braille_graph(
            Rect::new(inner.x + label_w, y, inner.w - label_w, tall),
            s.series(&chart.series),
            chart.max,
            color,
            t.track,
            t.card,
        );
        y += tall;
    }
    for (label, value) in &sec.rows {
        if y >= end {
            return;
        }
        let vw = (value.chars().count() as u16).min(inner.w);
        c.text_elided(inner.right() - vw, y, vw, value, Style::new(t.text, t.card));
        c.text_elided(
            inner.x,
            y,
            inner.w.saturating_sub(vw + 1),
            label,
            Style::new(t.text2, t.card),
        );
        y += 1;
    }
    if let Some(note) = sec.note
        && y < end
    {
        c.text_elided(inner.x, y, inner.w, note, Style::new(t.text3, t.card));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, mpsc};

    use hogwatch_engine::dashboard::Layout;
    use hogwatch_engine::memory::{Detail, GpuMemory, Ram, Rates, Swap};
    use hogwatch_engine::model::Frame;
    use hogwatch_engine::{settings::Settings, theme::ThemeRegistry};

    use super::*;
    use crate::term::{Event, Modifiers, MouseKind};

    fn frame() -> Frame {
        let detail = Detail {
            ram: Ram {
                total: 32 << 30,
                available: 20 << 30,
                used: 12 << 30,
            },
            cache: [("cached", 6 << 30), ("standby", 5 << 30)].into(),
            kernel: [("paged_pool", 1 << 30)].into(),
            swap: vec![Swap {
                label: "C:".into(),
                size: 8 << 30,
                used: 1 << 30,
                peak: None,
            }],
            gpus: vec![GpuMemory {
                name: "Test adapter".into(),
                dedicated_used: Some(2 << 30),
                dedicated_total: Some(8 << 30),
                ..GpuMemory::default()
            }],
            rates: Rates {
                page_in_bytes: Some(2e6),
                page_out_bytes: Some(1e6),
                hard_faults: Some(12.),
                ..Rates::default()
            },
            ..Detail::default()
        };
        let line: Arc<[f32]> = Arc::from([1e6f32, 2e6, 1.5e6].as_slice());
        Frame {
            memory: Some(Arc::new(Snapshot {
                detail,
                history: [
                    (series::PAGE_IN.to_owned(), line.clone()),
                    (series::PAGE_OUT.to_owned(), line.clone()),
                    (series::RAM_USED.to_owned(), line),
                ]
                .into(),
            })),
            ..Frame::default()
        }
    }

    #[test]
    fn memory_page_opens_with_f9_renders_narrow_and_wide_and_closes_with_esc() {
        let (tx, _rx) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
        );
        app.layout = Layout::default();
        app.hide_room();
        app.sensors.open = false;
        app.load_qa_frame(Arc::new(frame()));
        let press = |app: &mut TuiApp, k| app.handle_event(Event::Key(k, Modifiers::default()));
        press(&mut app, Key::F(9));
        assert!(app.memory_open);
        for (w, h) in [(60, 18), (80, 24), (100, 30), (132, 38), (200, 50)] {
            let mut screen = Canvas::new(w, h);
            app.render(&mut screen);
            let text = screen.to_plain_text();
            for needle in ["Memory", "RAM", "Esc"] {
                assert!(text.contains(needle), "{needle} at {w}x{h}\n{text}");
            }
            if h >= 30 {
                assert!(
                    text.contains("File cache") && text.contains("3.00 MB/s"),
                    "{text}"
                );
            }
        }
        press(&mut app, Key::Down);
        assert_eq!(app.memory_scroll, 1);
        let wheel = |app: &mut TuiApp, kind| app.handle_event(Event::Mouse { x: 5, y: 5, kind });
        wheel(&mut app, MouseKind::WheelUp);
        assert_eq!(
            app.memory_scroll, 0,
            "the wheel scrolls the page, not the hidden table"
        );
        wheel(&mut app, MouseKind::LeftClick);
        assert!(app.memory_open && app.kill.is_none());
        press(&mut app, Key::Delete);
        assert!(app.kill.is_none(), "process actions are off on this page");
        press(&mut app, Key::Esc);
        assert!(!app.memory_open);
    }

    #[test]
    fn boxes_size_to_their_content() {
        let f = frame();
        let s = f.memory.as_deref().unwrap();
        let sections = view::sections(s);
        let ram = &sections[0];
        // Borders, headline, meter, a two-row chart, four rows.
        assert_eq!(height(s, ram), 2 + 1 + 1 + 2 + ram.rows.len() as u16);
        assert_eq!(max_scroll(&[10, 10, 10], 40), 0, "everything fits");
        assert_eq!(max_scroll(&[10, 10, 10], 25), 1, "the last two fit");
        assert_eq!(
            max_scroll(&[10, 30], 20),
            1,
            "a tall last row is still reachable"
        );
        assert_eq!(max_scroll(&[], 20), 0);
        assert_eq!(columns(80), 1);
        assert_eq!(columns(120), 2);
        assert_eq!(columns(200), 3);
    }
}
