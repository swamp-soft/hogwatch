use super::{Canvas, Rect, Style, Theme, TuiApp};
use hogwatch_engine::dashboard::Layout;
use hogwatch_engine::sensors::{Channel, Group};

impl TuiApp {
    pub(super) fn overview(&mut self, c: &mut Canvas, r: Rect) -> u16 {
        let d = &self.sensors.dashboard;
        let cards = self.layout.sensors(d);
        let t = &self.theme;
        let mut used = 0;
        if let Some(gap) = self.layout.sensor_gap(d, false)
            && r.h > 0
        {
            let status = format!(
                "F4 Sensor setup  ·  {}  ·  {gap} unavailable",
                d.helper.label()
            );
            c.text_elided(
                r.x + 1,
                r.y,
                r.w.saturating_sub(2),
                &status,
                Style::new(t.warn, t.bg),
            );
            self.hits.push(super::HitBox {
                rect: Rect::new(r.x, r.y, r.w, 1),
                action: super::HitAction::SensorSetup,
            });
            used += 1;
        }
        used + compact_rows(
            c,
            Rect::new(r.x, r.y + used, r.w, r.h - used),
            &cards,
            t,
            &self.layout,
            |rect, group| {
                self.hits.push(super::HitBox {
                    rect,
                    action: super::HitAction::Sensor(group),
                })
            },
        )
    }

    pub(super) fn draw_sensors(&mut self, c: &mut Canvas, r: Rect) {
        let t = &self.theme;
        let normal = Style::new(t.text, t.bg);
        let dim = Style::new(t.text2, t.bg);
        let accent = |group| match group {
            Group::Cpu | Group::CpuPower => t.cpu,
            Group::Gpu | Group::GpuPower => t.gpu,
            Group::Board => t.ram,
            Group::Fan | Group::Psu => t.vram,
            _ => t.text2,
        };
        let d = &self.sensors.dashboard;
        let status = if self.paused {
            "Paused"
        } else {
            self.sensors.status()
        };
        let group = d.filter.map_or("All", Group::label);
        let count = d.count(d.filter);
        let header = format!(
            " HOGWATCH  /  Sensors    {status}   ·   {}s   ·   {}",
            self.interval,
            d.sample_label()
        );
        c.text_elided(r.x, r.y, r.w, &header, Style::new(t.text, t.panel).bold());
        let cards = self.layout.sensors(d);
        let mut y = r.y + 2;
        if !cards.is_empty() && r.w >= 76 && r.h >= 20 && r.w >= cards.len() as u16 * 15 {
            let w = r.w / cards.len() as u16;
            for (i, s) in cards.iter().enumerate() {
                let g = s.reading.group;
                let x = r.x + i as u16 * w;
                let col = if self.layout.warning(s) {
                    t.warn
                } else {
                    accent(g)
                };
                c.draw_box(
                    Rect::new(x, y, w, 5),
                    t.card,
                    t.border,
                    Some((g.label(), col)),
                );
                let val = g.format(s.reading.value);
                c.text_elided(x + 2, y + 1, w - 4, &val, Style::new(t.text, t.card).bold());
                if s.history.len() > 1 {
                    c.draw_braille_graph(
                        Rect::new(x + 2, y + 2, w - 4, 2),
                        &s.history,
                        s.max.max(1.) * 1.08,
                        col,
                        t.track,
                        t.card,
                    );
                }
            }
            y += 6;
        } else if r.h >= 16 {
            y += compact_rows(
                c,
                Rect::new(r.x, y, r.w, 5),
                &cards,
                t,
                &self.layout,
                |_, _| {},
            );
        }
        let gap = self.layout.sensor_gap(d, true);
        let message = gap.map(|gap| {
            if r.w >= 72 {
                format!(
                    "F4 Sensor setup  ·  {}  ·  {gap} unavailable",
                    d.helper.label()
                )
            } else {
                format!("F4 Setup  ·  {}", d.helper.label())
            }
        });
        if count == 0 {
            if d.samples > 0 {
                let [title, help] = d.empty_guidance();
                c.text_elided(r.x + 1, y, r.w - 2, &title, normal.bold());
                c.text_elided(r.x + 1, y + 1, r.w - 2, &help, dim);
                if let Some(hint) = message.as_deref().or_else(|| d.hint()) {
                    c.text_elided(r.x + 1, y + 2, r.w - 2, hint, dim);
                }
            }
            c.text_elided(
                r.x,
                r.bottom() - 1,
                r.w,
                sensor_keys(r.w),
                Style::new(t.text, t.panel),
            );
            return;
        }
        let stats = if r.w >= 80 {
            4
        } else if r.w >= 56 {
            2
        } else {
            1
        };
        let trend = if r.w >= 112 { 22 } else { 0 };
        let step = 12;
        let right = r.right() - 1 - trend;
        let name_x = r.x + if r.w >= 56 { 10 } else { 1 };
        let name_w = right - name_x - step * stats;
        let mut columns = vec![("NOW", 0)];
        if stats == 4 {
            columns.extend([("MIN", 1), ("AVG", 2)]);
        }
        if stats >= 2 {
            columns.push(("MAX", 3));
        }
        c.text_elided(
            r.x + 1,
            y,
            name_x + name_w - r.x - 1,
            if r.w >= 56 {
                "GROUP    SENSOR"
            } else {
                "SENSOR"
            },
            dim.bold(),
        );
        for (i, (title, _)) in columns.iter().enumerate() {
            c.text_right(
                right - step * (stats - 1 - i as u16),
                y,
                step,
                title,
                dim.bold(),
            );
        }
        if trend > 0 {
            c.text_right(r.right() - 2, y, trend, "TREND", dim.bold());
        }
        y += 1;
        let visible = ((r.bottom() - y - 3) / 2) as usize;
        self.sensor_scroll = self.sensor_scroll.min(count.saturating_sub(visible));
        {
            let first = self.sensor_scroll + 1;
            let last = (self.sensor_scroll + visible).min(count);
            c.text_elided(
                r.x + 1,
                r.y + 1,
                r.w - 2,
                &format!("{group}   {first}-{last} of {count}    Tab Group"),
                dim,
            );
        }
        for ch in d.filtered().skip(self.sensor_scroll).take(visible) {
            let s = &ch.reading;
            let col = if self.layout.warning(ch) {
                t.warn
            } else {
                accent(s.group)
            };
            if r.w >= 56 {
                c.text_elided(r.x + 1, y, 8, s.group.label(), Style::new(col, t.bg).bold());
            }
            c.text_elided(name_x, y, name_w, self.layout.name(s), normal.bold());
            let mut detail = s.source.to_string();
            if s.alarm {
                detail.push_str("  ALARM");
            }
            if let Some(rpm) = self.layout.fan_minimum(s) {
                let status = if self.layout.low_fan(ch).is_some() {
                    "LOW"
                } else {
                    "Min"
                };
                detail.push_str(&format!("  {status} {rpm} rpm"));
            }
            if let Some(v) = s.high {
                detail.push_str(&format!("  High {}", s.group.format(v)));
            }
            if let Some(v) = s.critical {
                detail.push_str(&format!("  Critical {}", s.group.format(v)));
            }
            c.text_elided(
                name_x,
                y + 1,
                right - name_x,
                &detail,
                if self.layout.warning(ch) {
                    Style::new(col, t.bg)
                } else {
                    dim
                },
            );
            let values = [s.value, ch.min, ch.average(), ch.max];
            for (i, (_, index)) in columns.iter().enumerate() {
                let style = if i == 0 {
                    Style::new(col, t.bg).bold()
                } else {
                    normal
                };
                c.text_right(
                    right - step * (stats - 1 - i as u16),
                    y,
                    step,
                    &s.group.format(values[*index]),
                    style,
                );
            }
            if trend > 0 && ch.history.len() > 1 {
                c.draw_braille_graph(
                    Rect::new(right + 2, y, trend - 3, 2),
                    &ch.history,
                    ch.max.max(1.) * 1.08,
                    col,
                    t.track,
                    t.bg,
                );
            }
            y += 2;
        }
        let hint = message
            .as_deref()
            .or_else(|| d.hint())
            .unwrap_or("Each tile shows one channel. Trends cover up to 120 readings.");
        let style = if gap.is_some() {
            Style::new(t.warn, t.bg)
        } else {
            dim
        };
        c.text_elided(r.x + 1, r.bottom() - 2, r.w - 2, hint, style);
        c.text_elided(
            r.x,
            r.bottom() - 1,
            r.w,
            sensor_keys(r.w),
            Style::new(t.text, t.panel),
        );
    }
}

fn compact_rows(
    c: &mut Canvas,
    r: Rect,
    cards: &[&Channel],
    t: &Theme,
    layout: &Layout,
    mut tile: impl FnMut(Rect, Group),
) -> u16 {
    if cards.is_empty() || r.h == 0 {
        return 0;
    }
    let mut used = 0;
    let per_row = ((r.w / 17).max(1) as usize).min(cards.len());
    let cols = cards.len().div_ceil(cards.len().div_ceil(per_row));
    for line in cards.chunks(cols).take(usize::from(r.h)) {
        let y = r.y + used;
        c.fill_rect(Rect::new(r.x, y, r.w, 1), ' ', Style::new(t.text, t.card));
        let width = r.w / line.len() as u16;
        for (i, ch) in line.iter().enumerate() {
            let x = r.x + i as u16 * width;
            let s = &ch.reading;
            let col = if layout.warning(ch) {
                t.warn
            } else {
                match s.group {
                    Group::Cpu | Group::CpuPower => t.cpu,
                    Group::Gpu | Group::GpuPower => t.gpu,
                    Group::Fan | Group::Psu => t.vram,
                    _ => t.ram,
                }
            };
            let label = match s.group {
                Group::CpuPower => "CPU",
                Group::GpuPower => "GPU",
                Group::Drive => "Disk",
                g => g.label(),
            };
            c.text_elided(
                x + 1,
                y,
                width - 2,
                &format!("{} {}", label, s.group.format(s.value)),
                Style::new(col, t.card).bold(),
            );
            tile(Rect::new(x, y, width, 1), s.group);
        }
        used += 1;
    }
    used
}

fn sensor_keys(w: u16) -> &'static str {
    match w {
        0..=52 => " Esc Back  F4 Setup  F6 Specs  ↑↓ Move",
        53..=77 => " Esc Back  F4 Setup  F6 Specs  ↑↓ Scroll  q Quit",
        _ => " Esc Back  F4 Setup  F5 Agents  F6 Specs  F7 Room  r Reset  ↑↓ Scroll  q Quit",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{Event, Key, Modifiers};
    use hogwatch_engine::{settings::Settings, theme::ThemeRegistry};
    use std::sync::{Arc, Mutex, mpsc};

    #[test]
    fn sensor_screen_handles_narrow_sizes_and_blocks_process_actions() {
        let (tx, _rx) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
        );
        let press = |app: &mut TuiApp, k| app.handle_event(Event::Key(k, Modifiers::default()));
        // Start from the default layout, not the profile of whoever runs the tests.
        app.layout = Layout::default();
        app.hide_room();
        app.sensors.open = false;
        press(&mut app, Key::Char('s'));
        assert!(app.sensors.open);
        for (w, h) in [(40, 12), (56, 14), (76, 16), (80, 24), (132, 38)] {
            let mut screen = Canvas::new(w, h);
            app.render(&mut screen);
            let text = screen.to_plain_text();
            assert!(text.contains("Sensors") && text.contains("Esc"));
        }
        let old_sort = app.desc;
        press(&mut app, Key::Char('r'));
        assert_eq!(app.desc, old_sort);
        press(&mut app, Key::Char(' '));
        assert!(app.paused);
        press(&mut app, Key::Delete);
        assert!(app.kill.is_none());
        press(&mut app, Key::Esc);
        assert!(!app.sensors.open);
    }
}
