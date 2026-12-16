//! Interactive hardware inventory. Navigation and wheel events are local to
//! the inspector, even while a slow storage or firmware read is in flight.
use super::{Canvas, Key, MouseKind, Rect, Style, TuiApp};
use hogwatch_engine::hardware::{Inspector, Page, Section};
use hogwatch_engine::sensors::Group;

#[derive(Debug, Default)]
pub(super) struct Specs {
    pub reader: Inspector,
    top: usize,
    page_rows: usize,
    hits: Vec<(Rect, Page)>,
}

impl TuiApp {
    pub fn show_specs(&mut self, page: Page) {
        self.specs.top = 0;
        self.specs.reader.open(page);
    }

    pub fn wait_specs(&mut self) -> std::io::Result<()> {
        self.specs.reader.wait()
    }

    pub(super) fn specs_key(&mut self, key: Key) {
        let s = &mut self.specs;
        let Some(page) = s.reader.page else { return };
        let step = s.page_rows.saturating_sub(1).max(1);
        match key {
            Key::Esc | Key::F(6) => s.reader.page = None,
            Key::Char('q' | 'Q') => self.quit = true,
            Key::Char('p') => self.cycle_theme(),
            Key::Char(' ') => self.toggle_pause(),
            Key::F(4) => self.setup.open(),
            Key::Char('r' | 'R') => s.reader.refresh(),
            Key::Left | Key::BackTab => self.show_specs(page.step(true)),
            Key::Right | Key::Tab => self.show_specs(page.step(false)),
            Key::Char(ch @ '1'..='6') => self.show_specs(Page::ALL[ch as usize - '1' as usize]),
            Key::Down | Key::Char('j') => s.top = s.top.saturating_add(1),
            Key::Up | Key::Char('k') => s.top = s.top.saturating_sub(1),
            Key::PageDown => s.top = s.top.saturating_add(step),
            Key::PageUp => s.top = s.top.saturating_sub(step),
            Key::Home => s.top = 0,
            Key::End => s.top = usize::MAX,
            _ => {}
        }
    }

    pub(super) fn specs_mouse(&mut self, x: u16, y: u16, kind: MouseKind) {
        match kind {
            MouseKind::WheelUp => self.specs.top = self.specs.top.saturating_sub(3),
            MouseKind::WheelDown => self.specs.top = self.specs.top.saturating_add(3),
            MouseKind::LeftClick | MouseKind::DoubleClick => {
                if let Some(&(_, page)) = self.specs.hits.iter().find(|(r, _)| r.contains(x, y)) {
                    self.show_specs(page);
                }
            }
            _ => {}
        }
    }

    pub(super) fn draw_specs(&mut self, c: &mut Canvas, r: Rect) {
        let s = &mut self.specs;
        let Some(page) = s.reader.page else { return };
        let t = &self.theme;
        let title = Style::new(t.text, t.panel).bold();
        let muted = Style::new(t.text2, t.bg);
        let accent = Style::new(t.cpu, t.bg).bold();
        let (x, w) = (r.x + 1, r.w - 2);
        c.fill_rect(Rect::new(r.x, r.y, r.w, 1), ' ', title);
        c.text_elided(
            x,
            r.y,
            w - 14,
            if w >= 60 {
                "HOGWATCH  /  Hardware specs"
            } else {
                "Hardware specs"
            },
            title,
        );
        let age = if s.reader.busy() {
            "Reading…".into()
        } else {
            s.reader.updated.map_or_else(
                || "Unavailable".into(),
                |t| format!("{}s ago", t.elapsed().as_secs()),
            )
        };
        c.text_right(x + w, r.y, 13, &age, Style::new(t.text2, t.panel));
        s.hits.clear();
        let step = w / 6;
        for (i, p) in Page::ALL.into_iter().enumerate() {
            let rect = Rect::new(x + i as u16 * step, r.y + 1, step, 1);
            let style = if p == page {
                Style::new(t.cpu, t.row_sel).bold()
            } else {
                Style::new(t.text2, t.card)
            };
            let label = if step >= 11 {
                format!("{} {}", i + 1, p.label())
            } else if step >= 8 {
                p.label().into()
            } else {
                ["All", "CPU", "GPU", "Board", "RAM", "Disk"][i].into()
            };
            let pad = step.saturating_sub(label.len() as u16) / 2;
            c.fill_rect(rect, ' ', style);
            c.text_elided(rect.x + pad, rect.y, step - pad, &label, style);
            s.hits.push((rect, p));
        }
        let samples = &self.sensors.dashboard;
        let mut summary = Vec::new();
        for g in [
            Group::Cpu,
            Group::Gpu,
            Group::Board,
            Group::Fan,
            Group::CpuPower,
            Group::GpuPower,
        ] {
            if let Some(ch) = self.layout.selected(samples, g) {
                let name = match g {
                    Group::CpuPower => "CPU",
                    Group::GpuPower => "GPU",
                    _ => g.label(),
                };
                let label = format!("{} {}", name, g.format(ch.reading.value));
                let taken = summary
                    .iter()
                    .map(|s: &String| s.chars().count() + 3)
                    .sum::<usize>();
                if taken + label.chars().count() <= usize::from(w) {
                    summary.push(label);
                }
            }
        }
        let status = if let Some(err) = s.reader.error {
            err.into()
        } else if self.paused {
            "Sampling paused".into()
        } else if summary.is_empty() {
            "Sensor coverage and setup   F4".into()
        } else {
            summary.join("   ")
        };
        c.text_elided(
            x,
            r.y + 2,
            w,
            &status,
            if s.reader.error.is_some() {
                Style::new(t.warn, t.bg)
            } else {
                muted
            },
        );
        let help = if w >= 82 {
            "← → Page   1–6 Jump   ↑↓ Scroll   PgUp/PgDn   r Refresh   F4 Sensors   Esc Back"
        } else if w >= 53 {
            "← → Page   ↑↓ Scroll   r Refresh   Esc Back"
        } else {
            "←→ Page  ↑↓ Scroll  r Read  Esc"
        };
        c.text_elided(x, r.bottom() - 1, w, help, accent);
        let Some(data) = &s.reader.data else {
            if s.reader.error.is_none() {
                c.text_elided(x, r.y + 4, w, "Reading hardware inventory…", muted);
            }
            return;
        };
        let sections = data.sections(page);
        let n = if w >= 186 && sections.len() >= 3 {
            3
        } else if w >= 112 && sections.len() >= 2 {
            2
        } else {
            1
        };
        let width = (w + 2) / n - 2;
        let mut cols: Vec<Vec<Line>> = vec![Vec::new(); n as usize];
        for section in sections {
            if let Some(col) = cols.iter_mut().min_by_key(|c| c.len()) {
                append(col, section, width);
            }
        }
        let rows = cols
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .saturating_sub(1);
        let h = usize::from(r.h - 4);
        s.page_rows = h;
        s.top = s.top.min(rows.saturating_sub(h));
        for (i, col) in cols.iter().enumerate() {
            let left = x + (width + 2) * i as u16;
            for (j, line) in col.iter().skip(s.top).take(h).enumerate() {
                let y = r.y + 3 + j as u16;
                match line {
                    Line::Title(label) => {
                        c.fill_rect(Rect::new(left, y, width, 1), ' ', title);
                        c.text_elided(
                            left + 1,
                            y,
                            width - 2,
                            label,
                            Style::new(t.cpu, t.panel).bold(),
                        );
                    }
                    Line::Field(k, v) => {
                        c.text_elided(left + 1, y, 17, k, muted);
                        c.text_elided(left + 19, y, width - 19, v, Style::new(t.text, t.bg));
                    }
                    Line::Break => {}
                }
            }
        }
        if rows > h {
            let pos = format!("{}–{}/{rows}", s.top + 1, s.top + h);
            if w as usize > help.chars().count() + pos.len() {
                c.text_right(x + w, r.bottom() - 1, pos.len() as u16, &pos, muted);
            }
            let y = r.y + 3 + (s.top * (h - 1) / (rows - h)) as u16;
            c.set(r.right() - 1, y, '█', accent);
        }
    }
}

#[derive(Clone)]
enum Line {
    Title(String),
    Field(String, String),
    Break,
}

fn append(dst: &mut Vec<Line>, s: Section, w: u16) {
    dst.push(Line::Title(s.title));
    let limit = (w - 19) as usize;
    for (label, value) in s.fields {
        let mut key = label;
        let mut buf = String::new();
        for word in value.split_whitespace() {
            let n = word.chars().count();
            if !buf.is_empty() && buf.chars().count() + 1 + n > limit {
                dst.push(Line::Field(
                    std::mem::take(&mut key),
                    std::mem::take(&mut buf),
                ));
            }
            if !buf.is_empty() {
                buf.push(' ');
            }
            for ch in word.chars() {
                if buf.chars().count() == limit {
                    dst.push(Line::Field(
                        std::mem::take(&mut key),
                        std::mem::take(&mut buf),
                    ));
                }
                buf.push(ch);
            }
        }
        dst.push(Line::Field(key, buf));
    }
    dst.push(Line::Break);
}
