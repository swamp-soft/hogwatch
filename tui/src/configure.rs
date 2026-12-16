//! Keyboard-accessible dashboard controls. No process shortcuts run here.
use super::{Canvas, Frame, Key, Layout, Rect, Start, Style, Tile, TuiApp};
use hogwatch_engine::dashboard::Panel;
use hogwatch_engine::sensors::Reading;

#[derive(Debug)]
pub(super) struct Editor {
    layout: Layout,
    panels: bool,
    index: usize,
    alias: Option<(Reading, String)>,
    error: Option<String>,
}

impl TuiApp {
    pub fn configure(&mut self) {
        self.editor = Some(Editor {
            layout: self.layout.clone(),
            panels: self.room.is_some(),
            index: 0,
            alias: None,
            error: None,
        });
    }

    pub(super) fn configure_key(&mut self, key: Key) {
        let Some(e) = self.editor.as_mut() else {
            return;
        };
        if let Some((r, value)) = &mut e.alias {
            match key {
                Key::Enter => {
                    e.layout.rename(r, value);
                    e.alias = None;
                }
                Key::Esc => e.alias = None,
                Key::Backspace => {
                    value.pop();
                }
                Key::Char(c) if !c.is_control() && value.chars().count() < 36 => value.push(c),
                _ => {}
            }
            return;
        }
        if matches!(key, Key::Tab | Key::BackTab) {
            e.panels = !e.panels;
            e.index = 0;
            return;
        }
        if e.panels && !matches!(key, Key::Enter | Key::Esc | Key::Char('q' | 'o')) {
            let last = Panel::ALL.len() - 1;
            match key {
                Key::Up | Key::Char('k') => e.index = e.index.saturating_sub(1),
                Key::Down | Key::Char('j') => e.index = (e.index + 1).min(last),
                Key::Home => e.index = 0,
                Key::End => e.index = last,
                Key::Char(' ') => {
                    let p = Panel::ALL[e.index];
                    e.layout.set_panel(p, !e.layout.panel(p));
                }
                Key::Char('a') => {
                    for p in Panel::ALL {
                        e.layout.set_panel(p, true);
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(tile) = Tile::all().nth(e.index) else {
            return;
        };
        let last = Tile::all().count() - 1;
        match key {
            Key::Esc | Key::Char('q') => self.editor = None,
            Key::Enter => match e.layout.save_edits(&self.layout) {
                Ok(()) => {
                    self.layout = e.layout.clone();
                    self.editor = None;
                }
                Err(err) => e.error = Some(format!("Save failed. {err}")),
            },
            Key::Up | Key::Char('k') => e.index = e.index.saturating_sub(1),
            Key::Down | Key::Char('j') => e.index = (e.index + 1).min(last),
            Key::PageUp => e.index = e.index.saturating_sub(6),
            Key::PageDown => e.index = (e.index + 6).min(last),
            Key::Home => e.index = 0,
            Key::End => e.index = last,
            Key::Char(' ') => e.layout.set(tile, !e.layout.enabled(tile)),
            Key::Char('a') => e.layout.preset(true, true),
            Key::Char('p') => e.layout.preset(true, false),
            Key::Char('h') => e.layout.preset(false, true),
            Key::Char('o') => {
                e.layout.start = match e.layout.start {
                    Start::Dashboard => Start::Agents,
                    Start::Agents => Start::Sensors,
                    Start::Sensors => Start::Room,
                    Start::Room => Start::Dashboard,
                }
            }
            Key::Left | Key::Right if matches!(tile, Tile::Sensor(_)) => {
                let Tile::Sensor(g) = tile else {
                    return;
                };
                let rows: Vec<_> = self
                    .sensors
                    .dashboard
                    .rows()
                    .map(|c| &c.reading)
                    .filter(|r| r.group == g)
                    .collect();
                let pos = rows
                    .iter()
                    .position(|r| e.layout.is_pin(r))
                    .map_or(0, |i| i + 1);
                let next = if key == Key::Left {
                    (pos + rows.len()) % (rows.len() + 1)
                } else {
                    (pos + 1) % (rows.len() + 1)
                };
                e.layout.pin(g, next.checked_sub(1).map(|i| rows[i]));
                if next != 0 {
                    e.layout.set(tile, true);
                }
            }
            Key::Backspace => {
                if let Tile::Sensor(g) = tile {
                    e.layout.pin(g, None);
                }
            }
            Key::Char('r') => {
                if let Tile::Sensor(g) = tile
                    && let Some(c) = e.layout.selected(&self.sensors.dashboard, g)
                {
                    e.alias = Some((
                        c.reading.clone(),
                        e.layout.alias(&c.reading).unwrap_or_default().to_owned(),
                    ));
                }
            }
            _ => {}
        }
    }

    pub(super) fn draw_configure(&self, c: &mut Canvas, r: Rect, f: &Frame) {
        let Some(e) = &self.editor else { return };
        let t = &self.theme;
        let x = r.x + 1;
        let w = r.w - 2;
        let dim = Style::new(t.text2, t.bg);
        let bright = Style::new(t.text, t.panel).bold();
        let visible = usize::from(r.h - 8);
        let first = e.index.saturating_sub(visible - 1);
        let status = if self.paused {
            "Paused"
        } else {
            self.sensors.status()
        };
        c.fill_rect(Rect::new(r.x, r.y, r.w, 1), ' ', bright);
        c.text_elided(
            x,
            r.y,
            w,
            &format!("HOGWATCH  /  Configure   ·   {status}"),
            bright,
        );
        if e.panels {
            c.text_elided(
                x,
                r.y + 1,
                w,
                &format!("Room panels   ·   o Open on {}", e.layout.start.label()),
                dim,
            );
            for (i, p) in Panel::ALL.into_iter().enumerate() {
                let label = format!(
                    "{} [{}] {}",
                    i + 1,
                    if e.layout.panel(p) { 'x' } else { ' ' },
                    p.title()
                );
                let style = if i == e.index {
                    Style::new(t.cpu, t.row_sel).bold()
                } else {
                    dim
                };
                let line = r.y + 3 + i as u16;
                c.fill_rect(Rect::new(r.x, line, r.w, 1), ' ', style);
                c.text_elided(x, line, w, &label, style);
            }
            if let Some(err) = &e.error {
                c.text_elided(x, r.bottom() - 4, w, err, Style::new(t.warn, t.panel));
            }
            c.text_elided(
                x,
                r.bottom() - 3,
                w,
                "Tab Tiles   Space Toggle   a Show all",
                dim,
            );
            c.text_elided(
                x,
                r.bottom() - 2,
                w,
                "↑↓ Select   Enter Save   Esc Cancel",
                dim,
            );
            return;
        }
        c.text_elided(
            x,
            r.y + 1,
            w,
            &format!(
                "o Open on {}   a All   p Processes   h Hardware",
                e.layout.start.label()
            ),
            dim,
        );
        c.text_elided(
            x,
            r.y + 2,
            w,
            "Tab Room panels    ·    Checked tiles appear when available.",
            dim,
        );
        let mut selected = String::new();
        for (i, tile) in Tile::all().enumerate().skip(first).take(visible) {
            let y = r.y + 3 + (i - first) as u16;
            let active = i == e.index;
            let bg = if active {
                t.row_sel
            } else if i % 2 == 0 {
                t.row_alt
            } else {
                t.bg
            };
            let fg = if active {
                t.cpu
            } else if e.layout.enabled(tile) {
                t.text
            } else {
                t.text3
            };
            let tick = if e.layout.enabled(tile) { 'x' } else { ' ' };
            c.fill_rect(Rect::new(r.x, y, r.w, 1), ' ', Style::new(fg, bg));
            let title = format!(
                "{} [{tick}] {}",
                if active { '>' } else { ' ' },
                tile.title()
            );
            c.text_elided(x, y, 25, &title, Style::new(fg, bg).bold());
            let why = tile.reason(f, &self.sensors);
            let mut msg = why.unwrap_or("Available from system counters").to_string();
            let mut label = if why.is_some() {
                "Unavailable".to_string()
            } else {
                "Available".to_string()
            };
            if let Tile::Sensor(g) = tile {
                if let Some(ch) = e.layout.selected(&self.sensors.dashboard, g) {
                    let s = &ch.reading;
                    label = g.format(s.value);
                    let source = if e.layout.pinned(g) { "Pinned" } else { "Auto" };
                    msg = format!("{source} · {} · {}", e.layout.name(s), s.source);
                } else if e.layout.pinned(g) {
                    label = "Pin offline".into();
                    msg = "Pinned channel unavailable. Backspace returns to automatic selection."
                        .into();
                } else if self.sensors.dashboard.samples == 0 && !self.sensors.unavailable {
                    label = if self.paused { "Paused" } else { "Checking" }.into();
                }
            }
            if active {
                selected.clone_from(&msg);
            }
            c.text_elided(
                x + 26,
                y,
                (w - 26).min(13),
                &label,
                Style::new(if why.is_some() { t.text2 } else { t.gpu }, bg),
            );
            if w > 48 {
                c.text_elided(x + 41, y, w - 41, &msg, Style::new(t.text2, bg));
            }
        }
        let y = r.bottom() - 5;
        if let Some(error) = &e.error {
            selected.clone_from(error);
        }
        let style = if e.error.is_some() {
            Style::new(t.crit, t.bg)
        } else {
            dim
        };
        for line in 0..3 {
            let text = selected
                .chars()
                .skip(line * usize::from(w))
                .take(usize::from(w))
                .collect::<String>();
            c.text_elided(x, y + line as u16, w, &text, style);
        }
        if let Some((_, label)) = &e.alias {
            c.text_elided(
                x,
                r.bottom() - 2,
                w,
                &format!("Local name   {label}_"),
                bright,
            );
            c.text_elided(x, r.bottom() - 1, w, "Enter Accept   Esc Cancel", dim);
        } else {
            c.text_elided(
                x,
                r.bottom() - 2,
                w,
                "↑↓ Move  ←→ Pin  r Name  Backspace Auto",
                dim,
            );
            c.text_elided(
                x,
                r.bottom() - 1,
                w,
                "Space Toggle   Enter Save   Esc Cancel",
                bright,
            );
        }
    }
}
