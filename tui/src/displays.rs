//! A read-only, on-demand snapshot. The terminal never moves a window.
use super::{Canvas, Key, Rect, Style, Theme, TuiApp};
use hogwatch_engine::displays::{Display, Inventory};

#[derive(Debug)]
pub(super) struct Screen {
    data: Inventory,
    index: usize,
    scroll: usize,
}

impl TuiApp {
    pub fn show_displays(&mut self) {
        let previous = self
            .screens
            .as_ref()
            .and_then(Screen::current)
            .map(|d| d.number);
        let data = self.layout.displays.effective(Inventory::probe());
        self.screens = Some(Screen::new(data, previous));
    }

    pub(super) fn display_key(&mut self, key: Key) {
        let Some(view) = self.screens.as_mut() else {
            return;
        };
        match key {
            Key::Esc | Key::F(3) => self.screens = None,
            Key::Char('q' | 'Q') => self.quit = true,
            Key::Char('r' | 'R') => self.show_displays(),
            Key::Left | Key::BackTab => view.next(true),
            Key::Tab | Key::Right => view.next(false),
            Key::Up | Key::Char('k') => view.scroll = view.scroll.saturating_sub(1),
            Key::Down | Key::Char('j') => view.scroll = view.scroll.saturating_add(1),
            Key::Home => view.scroll = 0,
            _ => {}
        }
    }
}

impl Screen {
    fn new(data: Inventory, previous: Option<u32>) -> Self {
        let index = data
            .displays
            .iter()
            .position(|d| Some(d.number) == previous)
            .or_else(|| data.displays.iter().position(|d| d.primary == Some(true)))
            .unwrap_or(0);
        Self {
            data,
            index,
            scroll: 0,
        }
    }

    fn current(&self) -> Option<&Display> {
        self.data.displays.get(self.index)
    }

    fn next(&mut self, reverse: bool) {
        let count = self.data.displays.len().max(1);
        self.index = (self.index + if reverse { count - 1 } else { 1 }) % count;
        self.scroll = 0;
    }

    pub(super) fn draw(&mut self, c: &mut Canvas, r: Rect, t: &Theme) {
        let (x, w) = (r.x + 1, r.w - 2);
        let bright = Style::new(t.cpu, t.bg).bold();
        let dim = Style::new(t.text2, t.bg);
        let text = Style::new(t.text, t.bg);
        let count = self.data.displays.len();
        let active = self.data.displays.iter().filter(|d| d.active).count();
        let title = if w >= 74 {
            format!(
                "HOGWATCH  /  Displays   ·   {active} active   ·   {} snapshot",
                self.data.backend
            )
        } else {
            format!("Displays · {active} active · Snapshot")
        };
        c.text_elided(x, r.y, w, &title, bright);
        let footer = if w < 62 {
            "Tab Next  r Refresh  Esc Back  q Quit"
        } else {
            "Tab / ← → Switch    ↑ ↓ Scroll    r Refresh    Esc Back    q Quit"
        };
        c.text_elided(x, r.y + r.h - 1, w, footer, dim);
        let Some(d) = self.current() else {
            c.text_elided(x, r.y + 2, w, "No displays reported", text.bold());
            super::draw_wrapped(
                c,
                Rect::new(x, r.y + 3, w, r.h - 5),
                self.data
                    .note
                    .as_deref()
                    .unwrap_or("Try Refresh after connecting a display."),
                dim,
            );
            return;
        };
        let role = if d.primary == Some(true) {
            "Primary"
        } else if d.active {
            "Active"
        } else {
            "Connected"
        };
        c.text_elided(
            x,
            r.y + 2,
            w,
            &format!(
                "[{}/{}]   {}   ·   {role}",
                self.index + 1,
                count,
                d.label()
            ),
            text.bold(),
        );
        let mut fields = details(d);
        if let Some(note) = &self.data.note {
            fields.push(("Source", note.clone()));
        }
        let visible = usize::from(r.h - 6);
        let alert = d.has_faster_mode();
        self.scroll = self.scroll.min(fields.len().saturating_sub(visible));
        let label_w = if w < 64 { 12 } else { 16 };
        for (i, (key, value)) in fields.iter().skip(self.scroll).take(visible).enumerate() {
            let y = r.y + 4 + i as u16;
            let style = match *key {
                "Refresh" if alert => Style::new(t.warn, t.bg).bold(),
                "Refresh" | "Signal" => bright,
                _ => text,
            };
            c.text_elided(x, y, label_w - 1, key, dim);
            c.text_elided(x + label_w, y, w - label_w, value, style);
        }
        if fields.len() > visible {
            let hint = format!(
                "Rows {}–{} of {}   ·   ↑ ↓ Scroll",
                self.scroll + 1,
                self.scroll + visible,
                fields.len()
            );
            c.text_elided(x, r.y + r.h - 2, w, &hint, dim);
        }
    }
}

fn details(d: &Display) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let size = |[w, h]: [u32; 2]| format!("{w} × {h}");
    let unavailable = || "Not reported".to_owned();
    let mut maker = d.manufacturer.clone().unwrap_or_else(unavailable);
    if let (Some(id), Some(code)) = (&d.manufacturer_id, &d.product_code) {
        maker.push_str(&format!("  ·  {id}{code}"));
    }
    rows.push(("Maker", maker));
    rows.push((
        "Connection",
        d.connection.clone().unwrap_or_else(unavailable),
    ));
    rows.push(("Signal", d.signal.map(size).unwrap_or_else(unavailable)));
    let mut rate = d
        .refresh_hz
        .map(|f| format!("{f} Hz"))
        .unwrap_or_else(unavailable);
    if d.has_faster_mode()
        && let Some(max) = d.available_hz.last()
    {
        rate.push_str(&format!("  ·  up to {max} Hz offered"));
    }
    rows.push(("Refresh", rate));
    for (i, group) in d.available_hz.chunks(7).enumerate() {
        let rates = group
            .iter()
            .map(f64::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        rows.push((if i == 0 { "Modes (Hz)" } else { "" }, rates));
    }
    rows.push(("Color", d.color_description()));
    if let Some(hdr) = d.hdr_label() {
        rows.push(("HDR", hdr.into()));
    }
    let mut panel = d
        .panel
        .map(|p| p.label().to_owned())
        .unwrap_or_else(unavailable);
    if let Some(source) = &d.panel_source {
        panel.push_str(&format!("  ·  {source}"));
    }
    rows.push(("Panel type", panel));
    if let (Some([w, h]), Some(diag)) = (d.physical_mm, d.diagonal_inches()) {
        rows.push(("Panel size", format!("{diag:.1} in  ·  {w} × {h} mm")));
    }
    if let Some(preferred) = d.preferred {
        rows.push(("Preferred", size(preferred)));
    }
    if let Some(b) = d.bounds {
        rows.push((
            "Desktop",
            format!(
                "{}  ·  origin ({}, {})",
                size([b.width, b.height]),
                b.x,
                b.y
            ),
        ));
    }
    if let Some(a) = d.work_area {
        rows.push(("Work area", size([a.width, a.height])));
    }
    if let Some(scale) = d.scale_percent {
        rows.push(("Scale", format!("{scale}%")));
    }
    if let Some(angle) = d.rotation_degrees {
        rows.push(("Rotation", format!("{angle}°")));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_primary_and_handles_removal() {
        let data = Inventory {
            displays: vec![
                Display {
                    number: 1,
                    ..Default::default()
                },
                Display {
                    number: 2,
                    primary: Some(true),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut screen = Screen::new(data.clone(), Some(3));
        assert_eq!(screen.current().unwrap().number, 2);
        screen.next(false);
        assert_eq!(screen.current().unwrap().number, 1);
        screen.next(true);
        assert_eq!(screen.current().unwrap().number, 2);
        assert_eq!(Screen::new(data, Some(1)).index, 0);
        let mut empty = Screen::new(Inventory::default(), None);
        empty.next(true);
        assert!(empty.current().is_none());
    }
}
