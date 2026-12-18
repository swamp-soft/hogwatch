//! Read-only Situation Room. A pane owns its input until it is closed.
//! No process-selection or termination event can fall through to the tree.
use super::{
    Canvas, Frame, Key, Layout, MouseKind, OwnerKind, Rect, Rgb, Severity, Style, Theme, Tile,
    TuiApp, agent_name, fmt,
};
use hogwatch_engine::dashboard::Panel;
use hogwatch_engine::hardware::short_brand;
use hogwatch_engine::sensors::{Group as Sensor, Monitor};

#[derive(Debug, Default)]
pub(super) struct Room {
    focus: usize,
    zoom: bool,
    memory: bool,
    offset: [usize; 5],
    hits: Vec<(Rect, usize)>,
}

impl TuiApp {
    pub fn hide_room(&mut self) {
        self.room = None;
    }
    pub fn show_room(&mut self) {
        self.agents = None;
        self.room = Some(Room::default());
    }

    pub(super) fn room_key(&mut self, key: Key) {
        let Some(room) = &mut self.room else { return };
        match key {
            Key::Esc if room.zoom => room.zoom = false,
            Key::F(7) | Key::Esc => self.room = None,
            Key::Char('q' | 'Q') => self.quit = true,
            Key::Char(' ') => self.toggle_pause(),
            Key::Char('p') => self.cycle_theme(),
            Key::F(2) => self.configure(),
            Key::F(3) => self.show_displays(),
            Key::F(4) => self.setup.open(),
            Key::F(5) => self.show_agents(),
            Key::F(6) => self.show_specs(hogwatch_engine::hardware::Page::Overview),
            Key::Enter => room.zoom = !room.zoom,
            Key::Char('c' | 'm') => room.memory = key == Key::Char('m'),
            Key::Char('1'..='5') => {
                if let Key::Char(v) = key {
                    let i = (v as usize) - ('1' as usize);
                    if self.layout.panel(Panel::ALL[i]) {
                        room.focus = i;
                    }
                }
            }
            Key::Tab | Key::BackTab | Key::Left | Key::Right => {
                let step = if matches!(key, Key::BackTab | Key::Left) {
                    4
                } else {
                    1
                };
                for _ in 0..5 {
                    room.focus = (room.focus + step) % 5;
                    if self.layout.panel(Panel::ALL[room.focus]) {
                        break;
                    }
                }
            }
            _ => {
                let offset = &mut room.offset[room.focus];
                *offset = match key {
                    Key::Up | Key::Char('k') => offset.saturating_sub(1),
                    Key::Down | Key::Char('j') => offset.saturating_add(1),
                    Key::PageUp => offset.saturating_sub(8),
                    Key::PageDown => offset.saturating_add(8),
                    Key::Home => 0,
                    Key::End => usize::MAX,
                    _ => *offset,
                };
            }
        }
    }

    pub(super) fn room_mouse(&mut self, x: u16, y: u16, kind: MouseKind) {
        let Some(room) = &mut self.room else { return };
        let Some(&(_, i)) = room.hits.iter().find(|(r, _)| r.contains(x, y)) else {
            return;
        };
        match kind {
            MouseKind::WheelUp | MouseKind::WheelDown => {
                room.focus = i;
                self.room_key(if kind == MouseKind::WheelUp {
                    Key::Up
                } else {
                    Key::Down
                });
            }
            MouseKind::LeftClick => room.focus = i,
            MouseKind::DoubleClick => {
                room.focus = i;
                room.zoom = !room.zoom;
            }
            _ => {}
        }
    }

    pub(super) fn draw_room(&mut self, c: &mut Canvas, r: Rect) {
        let Some(f) = self.frame.as_deref() else {
            c.text_elided(
                r.x,
                r.y,
                r.w,
                "Sampling Situation Room…",
                Style::new(self.theme.cpu, self.theme.bg),
            );
            return;
        };
        let Some(room) = &mut self.room else { return };
        let mut ui = View {
            c,
            f,
            t: &self.theme,
            layout: &self.layout,
            sensors: &self.sensors,
            net: if self
                .layout
                .enabled(hogwatch_engine::dashboard::Tile::Network)
            {
                self.io.dashboard.network_line()
            } else {
                None
            },
        };
        room.hits.clear();
        if !self.layout.panel(Panel::ALL[room.focus]) {
            room.focus = Panel::ALL
                .iter()
                .position(|p| self.layout.panel(*p))
                .unwrap_or(0);
        }
        ui.title(r, self.paused);
        let k = if r.h >= 32 {
            6
        } else if r.h >= 20 {
            3
        } else {
            1
        };
        let y = ui.meters(Rect::new(r.x, r.y + 1, r.w, k));
        let left = Rect::new(r.x, y, r.w, r.bottom() - y - 1);
        let panes = panes(left, room, &self.layout);
        if panes.is_empty() {
            ui.c.text_elided(
                left.x,
                left.y + 1,
                left.w,
                "All Room panels hidden. F2 to configure.",
                ui.dim(),
            );
        }
        for (rect, i) in panes {
            room.hits.push((rect, i));
            let pane = Panel::ALL[i];
            let active = i == room.focus;
            let color = if active { ui.t.cpu } else { ui.t.border };
            let title = if matches!(pane, Panel::Agents | Panel::Workloads) && rect.w >= 38 {
                format!(
                    "{}  {}  /  {}",
                    i + 1,
                    pane.title(),
                    if room.memory { "RAM" } else { "CPU" }
                )
            } else {
                format!("{}  {}", i + 1, pane.title())
            };
            ui.c.draw_box(
                rect,
                ui.t.panel,
                color,
                Some((&title, if active { color } else { ui.t.text2 })),
            );
            let inner = rect.inner(1, 1);
            let offset = &mut room.offset[i];
            match pane {
                Panel::Agents | Panel::Workloads => {
                    ui.groups(inner, pane == Panel::Agents, room.memory, offset)
                }
                Panel::Hardware => ui.channels(inner, offset),
                Panel::Cores => ui.cores(inner, offset),
                Panel::Alerts => ui.alerts(inner, offset),
            }
        }
        let keys = if r.w >= 126 {
            " Tab Pane   ↑↓ Scroll   Enter Zoom   c CPU   m RAM   F2 Layout   F4 Setup   F5 Agents   F6 Specs   Space Pause   Esc Back"
        } else if r.w >= 76 {
            " Tab Pane   ↑↓ Scroll   Enter Zoom   F4 Setup   F5 Agents   F6 Specs   Esc"
        } else if r.w >= 56 {
            " Tab Pane   ↑↓ Scroll   Enter Zoom   F5 Agents   Esc"
        } else {
            " Tab Pane  ↑↓ Scroll  Enter Zoom  Esc"
        };
        ui.c.text_elided(
            r.x,
            r.bottom() - 1,
            r.w,
            keys,
            Style::new(ui.t.cpu, ui.t.bg).bold(),
        );
    }
}

/// Reflow hidden panels, keeping a full-height hardware column where possible.
fn panes(r: Rect, view: &Room, layout: &Layout) -> Vec<(Rect, usize)> {
    let enabled = |i: usize| layout.panel(Panel::ALL[i]);
    if view.zoom || r.w < 76 || r.h < 14 {
        return enabled(view.focus)
            .then_some((r, view.focus))
            .into_iter()
            .collect();
    }
    let cols: &[&[usize]] = if r.w >= 122 {
        &[&[0, 1], &[2], &[3, 4]]
    } else {
        &[&[0, 1], &[2, 3, 4]]
    };
    let cols = cols
        .iter()
        .map(|v| {
            v.iter()
                .copied()
                .filter(|i| enabled(*i))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>();
    let split = |n: u16, i: usize, count: usize| (u32::from(n) * i as u32 / count as u32) as u16;
    let mut result = Vec::with_capacity(5);
    for (x, col) in cols.iter().enumerate() {
        let x0 = split(r.w, x, cols.len());
        let x1 = split(r.w, x + 1, cols.len());
        for (y, &i) in col.iter().enumerate() {
            let y0 = split(r.h, y, col.len());
            let y1 = split(r.h, y + 1, col.len());
            result.push((Rect::new(r.x + x0, r.y + y0, x1 - x0, y1 - y0), i));
        }
    }
    result
}

struct View<'a> {
    c: &'a mut Canvas,
    f: &'a Frame,
    t: &'a Theme,
    layout: &'a Layout,
    sensors: &'a Monitor,
    /// Network totals for the title, while an I/O tile is on.
    net: Option<String>,
}

impl View<'_> {
    fn dim(&self) -> Style {
        Style::new(self.t.text2, self.t.panel)
    }
    fn title(&mut self, r: Rect, paused: bool) {
        let style = Style::new(self.t.text, self.t.panel).bold();
        let state = if paused { "Paused" } else { "Live" };
        let title = if r.w < 66 {
            format!(" Situation Room   ·   {state}")
        } else {
            let mut title = format!(
                " HOGWATCH  /  Situation Room    ·    {state}   ·   {} processes",
                self.f.procs.len()
            );
            if let Some(net) = &self.net {
                title += &format!("   ·   {net}");
            }
            title
        };
        self.c.fill_rect(Rect::new(r.x, r.y, r.w, 1), ' ', style);
        let used = self.c.text_elided(r.x, r.y, r.w - 10, &title, style);
        // The specs fill what the title leaves, so a long title never runs under them.
        let room = r.w.saturating_sub(72).min(r.w.saturating_sub(used + 15));
        if r.w >= 98 && room >= 12 {
            let gpu = &self.f.gpu.adapter_name;
            let specs = if r.w >= 134 && !gpu.is_empty() {
                format!("{}   ·   {gpu}", short_brand())
            } else {
                short_brand().into()
            };
            self.c
                .text_right(r.right() - 12, r.y, room, &specs, self.dim());
        }
        self.c
            .text_right(r.right() - 1, r.y, 8, &fmt::local_hms(), self.dim());
    }

    fn meters(&mut self, r: Rect) -> u16 {
        let items: Vec<_> = self.layout.resources(self.f).collect();
        if items.is_empty() {
            return r.y;
        }
        let n = items.len() as u16;
        let f = self.f;
        let ratio = |v: u64, max: u64| (v as f64 / max.max(1) as f64) as f32;
        let used = f.mem.phys_total.saturating_sub(f.mem.phys_avail);
        for (i, tile) in items.iter().enumerate() {
            let (name, val, hist, col, detail) = match tile {
                Tile::Cpu => (
                    "CPU",
                    f.cpu,
                    &f.history.cpu,
                    self.t.cpu,
                    format!("{} threads", f.logical_cpus),
                ),
                Tile::Memory => (
                    "RAM",
                    ratio(used, f.mem.phys_total),
                    &f.history.ram,
                    self.t.ram,
                    fmt::bytes(used),
                ),
                Tile::Gpu => (
                    "GPU",
                    f.gpu.util / 100.,
                    &f.history.gpu,
                    self.t.gpu,
                    String::new(),
                ),
                Tile::Vram => (
                    "VRAM",
                    ratio(f.gpu.vram_used, f.gpu.vram_total),
                    &f.history.vram,
                    self.t.vram,
                    fmt::bytes(f.gpu.vram_used),
                ),
                Tile::Paging | Tile::Sensor(_) | Tile::Network | Tile::Disk | Tile::Latency => {
                    continue;
                }
            };
            let x = r.x + r.w / n * i as u16;
            let w = r.w / n;
            let label = format!("{name} {:.0}%", val * 100.);
            self.c
                .text_elided(x + 1, r.y, w - 1, &label, Style::new(col, self.t.bg).bold());
            if w >= 24 {
                self.c.text_right(
                    x + w - 1,
                    r.y,
                    w - 12,
                    &detail,
                    Style::new(self.t.text2, self.t.bg),
                );
            }
            if r.h > 1 {
                self.c.draw_braille_graph(
                    Rect::new(x + 1, r.y + 1, w - 2, r.h - 1),
                    hist,
                    1.,
                    col,
                    self.t.track,
                    self.t.bg,
                );
            }
        }
        r.bottom()
    }

    fn groups(&mut self, r: Rect, agents: bool, memory: bool, offset: &mut usize) {
        let mut rows: Vec<_> = self
            .f
            .groups
            .iter()
            .filter(|g| (g.kind == OwnerKind::Agent) == agents)
            .collect();
        rows.sort_unstable_by(|a, b| {
            (if memory {
                b.mem.cmp(&a.mem)
            } else {
                b.cpu.total_cmp(&a.cpu)
            })
            .then_with(|| a.key.cmp(&b.key))
        });
        if rows.is_empty() {
            self.c.text_elided(
                r.x + 1,
                r.y,
                r.w - 2,
                if agents {
                    "No active agents"
                } else {
                    "No other workloads"
                },
                self.dim(),
            );
        }
        *offset = (*offset).min(rows.len().saturating_sub(r.h as usize));
        let graph = if r.w >= 53 { (r.w / 4).min(35) } else { 0 };
        let end = r.right() - 1;
        for (j, g) in rows.iter().skip(*offset).take(r.h as usize).enumerate() {
            let y = r.y + j as u16;
            let label = if let Some(a) = g.agent {
                format!("{}  {:04x}", agent_name(a), g.key & 0xffff)
            } else if let Some(program) = g.hosted_program() {
                format!("{} · {program}", g.title)
            } else {
                g.title.to_string()
            };
            let color = g
                .agent
                .map_or_else(|| self.t.owner_color(g.kind), |a| self.t.agent_color(a));
            self.c.text_elided(
                r.x + 1,
                y,
                r.w - 20 - graph,
                &label,
                Style::new(color, self.t.panel).bold(),
            );
            if graph > 0 {
                self.c.draw_braille_graph(
                    Rect::new(end - 18 - graph, y, graph, 1),
                    &g.spark,
                    self.f.logical_cpus.max(1) as f32,
                    self.t.cpu,
                    self.t.track,
                    self.t.panel,
                );
            }
            self.c.text_right(
                end - 10,
                y,
                8,
                &format!("{:.2}c", g.cpu),
                Style::new(self.t.cpu, self.t.panel),
            );
            self.c.text_right(
                end,
                y,
                10,
                &fmt::bytes(g.mem),
                Style::new(self.t.ram, self.t.panel),
            );
        }
    }

    fn channels(&mut self, r: Rect, offset: &mut usize) {
        let d = &self.sensors.dashboard;
        let mut rows = self.layout.sensors(d);
        let pinned = rows.len();
        for channel in d
            .rows()
            .filter(|c| self.layout.enabled(Tile::Sensor(c.reading.group)))
        {
            if !rows[..pinned].iter().any(|c| std::ptr::eq(*c, channel)) {
                rows.push(channel);
            }
        }
        if rows.is_empty() {
            self.c.text_elided(
                r.x + 1,
                r.y,
                r.w - 2,
                "No channels. F4 for coverage",
                self.dim(),
            );
        }
        *offset = (*offset).min(rows.len().saturating_sub(r.h as usize));
        let graph = if r.w >= 54 { (r.w / 4).min(38) } else { 0 };
        for (j, ch) in rows.iter().skip(*offset).take(r.h as usize).enumerate() {
            let y = r.y + j as u16;
            let rd = &ch.reading;
            let group = rd.group;
            let color = if self.layout.warning(ch) {
                self.t.warn
            } else {
                self.color(group)
            };
            let label = if j + *offset < pinned {
                format!("{} · {}", group.label(), self.layout.name(rd))
            } else {
                self.layout.name(rd).into()
            };
            self.c
                .text_elided(r.x + 1, y, r.w - 15 - graph, &label, self.dim());
            if graph > 0 {
                self.c.draw_braille_graph(
                    Rect::new(r.right() - 14 - graph, y, graph, 1),
                    &ch.history,
                    ch.max.max(1.),
                    color,
                    self.t.track,
                    self.t.panel,
                );
            }
            self.c.text_right(
                r.right() - 1,
                y,
                13,
                &group.format(rd.value),
                Style::new(color, self.t.panel).bold(),
            );
        }
    }

    fn color(&self, g: Sensor) -> Rgb {
        match g {
            Sensor::Cpu | Sensor::CpuPower => self.t.cpu,
            Sensor::Gpu | Sensor::GpuPower => self.t.gpu,
            Sensor::Fan | Sensor::Board => self.t.ram,
            _ => self.t.vram,
        }
    }

    fn cores(&mut self, r: Rect, offset: &mut usize) {
        let cols = (r.w / 16).max(1);
        let step = r.w / cols;
        let cores = &self.f.per_core;
        *offset = (*offset).min(
            cores
                .len()
                .div_ceil(cols as usize)
                .saturating_sub(r.h as usize),
        );
        if cores.is_empty() {
            self.c.text_elided(
                r.x + 1,
                r.y,
                r.w - 2,
                "Per-core usage unavailable",
                self.dim(),
            );
        }
        for (i, &v) in cores
            .iter()
            .enumerate()
            .skip(*offset * cols as usize)
            .take(r.h as usize * cols as usize)
        {
            let j = (i - *offset * cols as usize) as u16;
            let y = r.y + j / cols;
            let x = r.x + (j % cols) * step;
            let color = if v >= 0.95 { self.t.warn } else { self.t.cpu };
            self.c.text_elided(x, y, 4, &format!("{i:02}"), self.dim());
            self.c.draw_bar(
                Rect::new(x + 4, y, step - 10, 1),
                v,
                color,
                self.t.track,
                self.t.panel,
            );
            self.c.text_right(
                x + step - 1,
                y,
                5,
                &format!("{:.0}%", 100. * v),
                Style::new(color, self.t.panel),
            );
        }
    }

    fn alerts(&mut self, r: Rect, offset: &mut usize) {
        let rows: Vec<_> = self
            .f
            .alerts
            .iter()
            .filter(|a| a.severity >= Severity::Warn)
            .collect();
        if rows.is_empty() {
            self.c
                .text_elided(r.x + 1, r.y, r.w - 2, "No process warnings", self.dim());
        }
        *offset = (*offset).min(rows.len().saturating_sub(r.h as usize));
        for (j, a) in rows.iter().skip(*offset).take(r.h as usize).enumerate() {
            let s = format!(
                "{}   {}  ×{}",
                fmt::code_name(a.flag.code),
                self.f.groups[a.group].title,
                a.count
            );
            self.c.text_elided(
                r.x + 1,
                r.y + j as u16,
                r.w - 2,
                &s,
                Style::new(self.t.severity_color(a.severity), self.t.panel).bold(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{Event, Modifiers};
    use hogwatch_engine::{settings::Settings, theme::ThemeRegistry};
    use std::sync::{Arc, Mutex, mpsc};

    #[test]
    fn all_room_masks_have_disjoint_accessible_panels() {
        for (w, h) in [
            (40, 9),
            (74, 17),
            (76, 14),
            (80, 19),
            (132, 30),
            (214, 51),
            (396, 104),
        ] {
            for mask in 0..32 {
                let mut layout = Layout::default();
                for (i, p) in Panel::ALL.into_iter().enumerate() {
                    layout.set_panel(p, mask & (1 << i) != 0);
                }
                let room = Room {
                    focus: Panel::ALL
                        .iter()
                        .position(|p| layout.panel(*p))
                        .unwrap_or(0),
                    ..Default::default()
                };
                let rect = Rect::new(2, 2, w, h);
                let v = panes(rect, &room, &layout);
                assert_eq!(v.is_empty(), mask == 0);
                let mut area = 0u32;
                for (i, (r, k)) in v.iter().enumerate() {
                    assert!(layout.panel(Panel::ALL[*k]));
                    assert!(
                        r.x >= rect.x
                            && r.y >= rect.y
                            && r.right() <= rect.right()
                            && r.bottom() <= rect.bottom()
                    );
                    assert!(r.w >= 36 && r.h >= 4);
                    area += u32::from(r.w) * u32::from(r.h);
                    for (other, _) in &v[..i] {
                        assert!(
                            other.right() <= r.x
                                || other.bottom() <= r.y
                                || r.right() <= other.x
                                || r.bottom() <= other.y
                        );
                    }
                }
                if mask != 0 {
                    assert_eq!(area, u32::from(w) * u32::from(h));
                }
            }
        }
    }

    #[test]
    fn room_and_specs_never_trigger_tree_actions_or_save_a_draft_on_escape() {
        let (tx, _) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
        );
        app.layout = Layout::default();
        app.hide_room();
        let press = |app: &mut TuiApp, key| app.handle_event(Event::Key(key, Modifiers::default()));
        app.load_qa_frame(Arc::new(Frame {
            logical_cpus: 16,
            per_core: vec![0.5; 16],
            ..Frame::default()
        }));
        press(&mut app, Key::F(7));
        for (w, h) in [(40, 12), (60, 18), (76, 19), (80, 24), (132, 38), (260, 72)] {
            let mut canvas = Canvas::new(w, h);
            for _ in 0..5 {
                for key in [
                    Key::End,
                    Key::Delete,
                    Key::Char('K'),
                    Key::Char('x'),
                    Key::Char('y'),
                ] {
                    press(&mut app, key);
                }
                app.render(&mut canvas);
                let data = canvas.to_plain_text();
                assert!(data.contains("Situation Room") && data.contains("Esc"));
                assert!(app.kill.is_none() && !app.quit);
                press(&mut app, Key::Tab);
            }
        }
        press(&mut app, Key::Enter);
        assert!(app.room.as_ref().unwrap().zoom);
        press(&mut app, Key::Esc);
        press(&mut app, Key::F(2));
        press(&mut app, Key::Char(' '));
        press(&mut app, Key::Esc);
        assert_eq!(app.layout, Layout::default());
        app.specs.reader.page = Some(hogwatch_engine::hardware::Page::Cpu);
        for key in [
            Key::Delete,
            Key::Char('K'),
            Key::Char('x'),
            Key::Char('y'),
            Key::Esc,
        ] {
            press(&mut app, key);
        }
        assert!(app.specs.reader.page.is_none() && app.room.is_some() && app.kill.is_none());
        press(&mut app, Key::Esc);
        assert!(app.room.is_none());
    }
}
