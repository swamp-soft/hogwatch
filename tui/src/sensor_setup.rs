//! F4 is an interactive view. No process commands pass through it.
use super::{Canvas, Key, Rect, Style, TuiApp, draw_wrapped};
use hogwatch_engine::dashboard::Tile;
use hogwatch_engine::sensors::setup::{GROUPS, notes, sources};

// Keep explanatory text readable at narrow widths. File paths in the
// approval prompt instead use the exact, character-preserving wrapper.
fn explanation(c: &mut Canvas, r: Rect, text: &str, style: Style) -> u16 {
    let mut start = r.y;
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > usize::from(r.w) {
            if start + 1 >= r.bottom() {
                line.push('…');
                break;
            }
            c.text_elided(r.x, start, r.w, &line, style);
            start += 1;
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if start < r.bottom() {
        c.text_elided(r.x, start, r.w, &line, style);
    }
    start + 1
}

impl TuiApp {
    pub fn show_setup(&mut self) {
        self.setup.open();
    }
    pub(super) fn setup_key(&mut self, key: Key) {
        let d = &self.sensors.dashboard;
        match key {
            Key::Char('q' | 'Q') => self.quit = true,
            Key::Esc | Key::F(4) => {
                if !self.reviewing_helper {
                    self.setup.close();
                }
                self.reviewing_helper = false;
            }
            Key::Char('y' | 'Y') if self.reviewing_helper => {
                self.reviewing_helper = false;
                self.setup.confirm(d, self.paused);
            }
            Key::Char('n' | 'N') => self.reviewing_helper = false,
            Key::Char('c' | 'C') if self.setup.can_start(d, self.paused) => {
                self.reviewing_helper = true
            }
            Key::Char(' ') if !self.reviewing_helper => self.toggle_pause(),
            _ => {}
        }
    }

    pub(super) fn draw_setup(&mut self, c: &mut Canvas, r: Rect) {
        let t = &self.theme;
        let d = &self.sensors.dashboard;
        let (x, w) = (r.x + 1, r.w - 2);
        let text = Style::new(t.text, t.bg);
        let dim = Style::new(t.text2, t.bg);
        let accent = Style::new(t.cpu, t.bg).bold();
        let warn = Style::new(t.warn, t.bg).bold();
        let bottom = r.bottom() - 1;
        let status = if self.paused {
            "Paused"
        } else {
            self.sensors.status()
        };
        let title = if w < 56 {
            format!("Sensor setup  ·  {} channels", d.count(None))
        } else {
            format!(
                "HOGWATCH  /  Sensor setup   ·   {status}   ·   {} channels",
                d.count(None)
            )
        };
        c.text_elided(x, r.y, w, &title, accent);
        let start = self.setup.can_start(d, self.paused);
        self.reviewing_helper &= start;
        if self.reviewing_helper
            && let Some(file) = self.setup.program()
        {
            c.text_elided(x, r.y + 2, w, "Start the Windows sensor helper?", warn);
            explanation(
                c,
                Rect::new(x, r.y + 4, w, 3),
                "Only this read-only helper requests administrator access. Windows will ask for approval.",
                text,
            );
            draw_wrapped(
                c,
                Rect::new(x, r.y + 7, w, r.h - 9),
                &file.to_string_lossy(),
                dim,
            );
            c.text_elided(x, bottom, w, "Y Request approval   Esc Cancel", accent);
            return;
        }

        let missing = self.layout.sensor_gap(d, true);
        let state = if self.sensors.unavailable {
            "Provider timed out. Retrying.".into()
        } else if d.samples == 0 {
            "Waiting for sensors…".into()
        } else if let Some(gap) = missing {
            format!("{}  ·  {gap} unavailable", d.helper.label())
        } else {
            d.helper.label().into()
        };
        c.text_elided(
            x,
            r.y + 1,
            w,
            &state,
            if missing.is_some() { warn } else { dim },
        );
        let detail = w >= 66;
        let y = r.y + if r.h < 20 { 2 } else { 3 };
        let value = x + if detail { 24 } else { 12 };
        let count = value + 16;
        if r.h >= 17 {
            c.text_elided(x, y, w, "GROUP", dim);
            c.text_elided(value, y, 14, "CURRENT", dim);
            c.text_elided(count, y, 8, "COUNT", dim);
            if detail {
                c.text_elided(count + 9, y, 14, "SOURCE", dim);
            }
            for (i, g) in GROUPS.into_iter().enumerate() {
                let line = y + i as u16 + 1;
                let heading = if detail {
                    Tile::Sensor(g).title()
                } else {
                    g.label()
                };
                c.text_elided(x, line, value - x - 1, heading, text);
                c.text_elided(count, line, 6, &d.count(Some(g)).to_string(), dim);
                if let Some(ch) = d.representative(g) {
                    let col = if self.layout.warning(ch) {
                        warn
                    } else {
                        accent
                    };
                    c.text_elided(value, line, 14, &g.format(ch.reading.value), col);
                    if detail {
                        c.text_elided(
                            count + 9,
                            line,
                            r.right() - count - 10,
                            ch.reading.source,
                            dim,
                        );
                    }
                } else {
                    c.text_elided(value, line, 14, "Unavailable", dim);
                }
            }
        }
        let intro = if r.h >= 17 {
            y + GROUPS.len() as u16 + 2
        } else {
            y
        };
        let guide = self.setup.message(d, self.paused);
        let mut row = explanation(
            c,
            Rect::new(x, intro, w, bottom.saturating_sub(intro)),
            guide,
            text,
        );
        row += 1;
        if d.samples > 0 && !self.paused {
            for note in notes(d) {
                if row + 2 >= bottom {
                    break;
                }
                row = explanation(c, Rect::new(x, row, w, bottom - row), note, dim);
            }
            row += 1;
        }
        if row + 2 < bottom {
            for (source, n) in sources(d) {
                if row >= bottom - 1 {
                    break;
                }
                c.text_elided(x, row, w, &format!("{source}   ·   {n} channels"), dim);
                row += 1;
            }
        }
        let footer = if start {
            "C Connect   Esc Back   q Quit"
        } else if w >= 51 {
            "Esc Back   Space Pause / resume   F4 Close   q Quit"
        } else {
            "Esc Back   Space Pause   q Quit"
        };
        c.text_elided(x, bottom, w, footer, accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{Event, Modifiers};
    use hogwatch_engine::sensors::HelperStatus;
    use hogwatch_engine::{dashboard::Layout, settings::Settings, theme::ThemeRegistry};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    #[test]
    fn missing_groups_are_visible_and_f4_blocks_every_process_action() {
        let (tx, _rx) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
            Layout::default(),
        );
        let press = |a: &mut TuiApp, k| a.handle_event(Event::Key(k, Modifiers::default()));
        app.sensors.open = true;
        app.sensors.dashboard.samples = 2;
        app.sensors.dashboard.helper = HelperStatus::Offline;
        press(&mut app, Key::F(4));
        assert!(app.setup.is_open() && app.needs_sensors());
        for (w, h) in [(40, 12), (56, 17), (80, 24), (132, 38)] {
            let mut c = Canvas::new(w, h);
            app.render(&mut c);
            let s = c.to_plain_text();
            assert!(
                s.contains("Sensor setup")
                    && s.contains("Esc Back")
                    && s.contains("Helper offline")
            );
            if w >= 80 {
                assert!(s.contains("Motherboard") && s.contains("CPU temperature"));
            }
        }
        for key in [
            Key::Delete,
            Key::Char('K'),
            Key::Char('x'),
            Key::Enter,
            Key::Char('y'),
        ] {
            press(&mut app, key);
            assert!(app.kill.is_none() && !app.setup.pending() && app.setup.is_open());
        }
        press(&mut app, Key::Esc);
        assert!(!app.setup.is_open() && app.sensors.open);
    }

    #[test]
    fn y_starts_the_helper_only_from_a_review_that_has_been_on_screen() {
        let (tx, _rx) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
            Layout::default(),
        );
        app.hide_room();
        app.sensors.dashboard.samples = 2;
        app.sensors.dashboard.helper = HelperStatus::Offline;
        // No file has this name, so an accepted review is asked for and then refused.
        app.setup.open_with(Some("no-such-helper".into()));
        app.key_at(Key::Char('c'), Modifiers::default(), Instant::now());
        assert!(app.reviewing_helper);
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let y = |app: &mut TuiApp, at| app.key_at(Key::Char('y'), Modifiers::default(), at);
        y(&mut app, ms(0));
        assert!(app.reviewing_helper, "the review was never drawn");
        let mut c = Canvas::new(80, 24);
        app.render(&mut c);
        assert!(
            c.to_plain_text()
                .contains("Start the Windows sensor helper?")
        );
        app.shown(ms(1000));
        y(&mut app, ms(1005));
        assert!(app.reviewing_helper, "nobody could have read it yet");
        app.render(&mut c);
        app.shown(ms(2000));
        y(&mut app, ms(2200));
        assert!(!app.reviewing_helper && app.setup.pending());
    }
}
