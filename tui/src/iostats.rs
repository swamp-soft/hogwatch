//! The I/O page (F8) and its dashboard line: network and disk throughput first, then operation
//! rates, latency probes, TCP health and Wi-Fi link quality. Probe targets are named by role;
//! only a target the user typed is shown as typed.
use super::{Canvas, Key, Modifiers, Rect, Rgb, Style, Theme, TuiApp};
use hogwatch_engine::dashboard::Tile;
use hogwatch_engine::iostats::{self, Health, Role, probe};

/// Page state that outlives a frame.
#[derive(Debug, Default)]
pub(super) struct Page {
    scroll: usize,
    /// The latency target being typed, while the prompt is open.
    input: Option<String>,
    /// Which added target `x` removes.
    pick: usize,
    error: Option<String>,
}

impl Page {
    /// Drawing the page clamps the result to its last row.
    pub(super) fn scroll_by(&mut self, rows: isize) {
        self.scroll = self.scroll.saturating_add_signed(rows);
    }
}

const DASH: &str = "–";

fn or_dash<T>(v: Option<T>, f: impl FnOnce(T) -> String) -> String {
    v.map_or_else(|| DASH.into(), f)
}

fn pct(v: f32) -> String {
    format!("{v:.1}%")
}

fn health(t: &Theme, h: Health) -> Rgb {
    match h {
        Health::Poor => t.crit,
        Health::Fair => t.warn,
        Health::Good => t.text,
        Health::Unknown => t.text2,
    }
}

/// A table column: its title, width in cells and whether values align right.
struct Col {
    title: &'static str,
    w: u16,
}

/// Draws visible rows of a scrolled page, counting every row so the scroll can be clamped.
struct Lines<'a> {
    c: &'a mut Canvas,
    area: Rect,
    skip: usize,
    count: usize,
}

impl Lines<'_> {
    fn row(&mut self, draw: impl FnOnce(&mut Canvas, u16)) {
        if let Some(i) = self.count.checked_sub(self.skip)
            && i < usize::from(self.area.h)
        {
            draw(self.c, self.area.y + i as u16);
        }
        self.count += 1;
    }

    /// A row of cells: the first column takes the room the others leave.
    fn cells(&mut self, cols: &[Col], values: &[(String, Style)]) {
        let area = self.area;
        self.row(|c, y| {
            let fixed: u16 = cols.iter().skip(1).map(|col| col.w).sum();
            let first = area.w.saturating_sub(fixed + 2);
            let mut x = area.x + 1;
            for (i, (col, (text, style))) in cols.iter().zip(values).enumerate() {
                if i == 0 {
                    c.text_elided(x, y, first.saturating_sub(1), text, *style);
                    x += first;
                } else {
                    c.text_right(x + col.w, y, col.w.saturating_sub(1), text, *style);
                    x += col.w;
                }
            }
        });
    }

    fn header(&mut self, cols: &[Col], style: Style) {
        let titles: Vec<(String, Style)> =
            cols.iter().map(|c| (c.title.to_owned(), style)).collect();
        self.cells(cols, &titles);
    }

    fn text(&mut self, text: &str, style: Style) {
        let area = self.area;
        self.row(|c, y| {
            c.text_elided(area.x + 1, y, area.w.saturating_sub(2), text, style);
        });
    }

    fn blank(&mut self) {
        self.row(|_, _| {});
    }
}

/// Columns that fit the width, in order of importance after the name.
fn fit(width: u16, cols: Vec<(Col, u16)>) -> Vec<Col> {
    cols.into_iter()
        .filter(|(_, min)| width >= *min)
        .map(|(c, _)| c)
        .collect()
}

impl TuiApp {
    /// One dashboard row for the I/O tiles. Returns the rows used.
    pub(super) fn io_overview(&mut self, c: &mut Canvas, r: Rect) -> u16 {
        let tiles: Vec<Tile> = Tile::IO
            .into_iter()
            .filter(|t| self.layout.enabled(*t))
            .collect();
        if tiles.is_empty() || r.h == 0 {
            return 0;
        }
        let t = &self.theme;
        let d = &self.io.dashboard;
        c.fill_rect(Rect::new(r.x, r.y, r.w, 1), ' ', Style::new(t.text, t.card));
        let width = r.w / tiles.len() as u16;
        // Before two samples there is no rate yet; after that a missing total means no source.
        let status = if d.samples >= 2 && !self.io.unavailable {
            DASH
        } else {
            self.io.status()
        };
        for (i, tile) in tiles.iter().enumerate() {
            let x = r.x + i as u16 * width;
            let (title, value, color) = match tile {
                Tile::Network => (
                    "NET",
                    d.network_line().unwrap_or_else(|| status.into()),
                    t.cpu,
                ),
                Tile::Disk => {
                    let mut value = d.disk_line().unwrap_or_else(|| status.into());
                    if let (Some(r), Some(w)) = (d.totals.disk_read_iops, d.totals.disk_write_iops)
                        && width >= 46
                    {
                        value += &format!("  {}/{} IOPS", iostats::ops(r), iostats::ops(w));
                    }
                    ("DISK", value, t.ram)
                }
                _ => {
                    let gateway = d.probe(Role::Gateway);
                    let value = match (gateway, d.probe(Role::DnsResolver)) {
                        (None, None) => "Probing…".to_owned(),
                        (g, r) => {
                            let ms = |p: Option<&iostats::Probe>| {
                                or_dash(p.and_then(|p| p.stats.rtt.avg), iostats::ms)
                            };
                            format!(
                                "gw {}  DNS {}  loss {}",
                                ms(g),
                                ms(r),
                                or_dash(g.and_then(|p| p.stats.loss_pct), pct)
                            )
                        }
                    };
                    let color = gateway.map_or(t.text2, |p| health(t, p.health()));
                    ("LAT", value, color)
                }
            };
            let used = c.text_elided(x + 1, r.y, 5, title, Style::new(color, t.card).bold());
            c.text_elided(
                x + 2 + used,
                r.y,
                width.saturating_sub(used + 3),
                &value,
                Style::new(t.text, t.card),
            );
        }
        self.hits.push(super::HitBox {
            rect: Rect::new(r.x, r.y, r.w, 1),
            action: super::HitAction::Io,
        });
        1
    }

    /// Whether I/O counters and latency probes should run for what is on screen. Counters run
    /// for the page and the dashboard line, and the Room shows the network totals. Probes run
    /// only while the page or the Latency tile shows: they are the only traffic Hogwatch sends.
    pub(super) fn io_demand(&self) -> (bool, bool) {
        let shown = !self.sensors.open
            && !self.memory_open
            && self.specs.reader.page.is_none()
            && self.agents.is_none()
            && self.screens.is_none()
            && self.editor.is_none()
            && !self.setup.is_open();
        let page = self.io.open && shown && self.room.is_none();
        let counters = page || (shown && self.layout.needs_io());
        let probes = page || (shown && self.room.is_none() && self.layout.needs_probes());
        (counters, probes)
    }

    /// Two samples for `--tui-shot`, with probes only when the captured view shows latency.
    pub fn capture_io(&mut self) -> std::io::Result<()> {
        let (counters, probes) = self.io_demand();
        if counters {
            let targets = self.layout.probe_targets().to_vec();
            self.io.capture(probes, &targets)?;
        }
        Ok(())
    }

    /// Opens the I/O page in place of the process table or the sensors.
    pub fn open_io(&mut self) {
        self.io.open = true;
        self.memory_open = false;
        self.sensors.open = false;
        self.io_page.scroll = 0;
    }

    /// Keys for the open I/O page. Returns false only for keys that open another page or change
    /// the whole program (pause, interval, theme, quit). The page hides the process table, so no
    /// other key may reach it.
    pub(super) fn io_key(&mut self, key: Key, mods: Modifiers) -> bool {
        let page = &mut self.io_page;
        if page.input.is_some() {
            match key {
                Key::Esc => page.input = None,
                Key::Enter => {
                    let text = page.input.take().unwrap_or_default();
                    let original = self.layout.clone();
                    match self.layout.add_probe_target(&text) {
                        Ok(()) => {
                            page.error = None;
                            if let Err(e) = self.layout.save_edits(&original) {
                                page.error = Some(format!("Could not save the target. {e}"));
                            }
                        }
                        Err(why) => page.error = Some(why.into()),
                    }
                }
                Key::Backspace => {
                    if let Some(input) = &mut page.input {
                        input.pop();
                    }
                }
                Key::Char(ch) if !mods.ctrl => {
                    if let Some(input) = &mut page.input
                        && input.chars().count() < 253
                    {
                        input.push(ch);
                    }
                }
                _ => {}
            }
            return true;
        }
        let added = self.layout.probe_targets().len();
        match key {
            Key::Esc => self.io.open = false,
            Key::Char('r' | 'R') => self.io.dashboard.reset(),
            Key::Char('a' | 'A') if added < probe::MAX_CUSTOM => {
                page.input = Some(String::new());
                page.error = None;
            }
            Key::Char('a' | 'A') => {
                page.error = Some("Six targets at most. Remove one first.".into())
            }
            Key::Tab if added > 0 => page.pick = (page.pick + 1) % added,
            Key::BackTab if added > 0 => page.pick = (page.pick + added - 1) % added,
            Key::Char('x') | Key::Delete if added > 0 => {
                let original = self.layout.clone();
                self.layout.remove_probe_target(page.pick.min(added - 1));
                page.pick = page.pick.min(added.saturating_sub(2));
                if let Err(e) = self.layout.save_edits(&original) {
                    page.error = Some(format!("Could not save the change. {e}"));
                }
            }
            Key::Up | Key::Char('k') => page.scroll = page.scroll.saturating_sub(1),
            Key::Down | Key::Char('j') => page.scroll = page.scroll.saturating_add(1),
            Key::PageUp => page.scroll = page.scroll.saturating_sub(8),
            Key::PageDown => page.scroll = page.scroll.saturating_add(8),
            Key::Home => page.scroll = 0,
            Key::End => page.scroll = usize::MAX,
            Key::Char('s' | 'S') if !mods.ctrl => {
                self.io.open = false;
                self.sensors.open = true;
                self.sensor_scroll = 0;
            }
            Key::Char('t') if mods.ctrl => return false,
            Key::F(2..=9) | Key::Char(',' | ' ' | 'p' | 'P' | 'i' | 'q' | 'Q') => return false,
            _ => {}
        }
        true
    }

    pub(super) fn draw_io(&mut self, c: &mut Canvas, r: Rect) {
        let t = &self.theme;
        let normal = Style::new(t.text, t.bg);
        let dim = Style::new(t.text2, t.bg);
        let head = Style::new(t.text2, t.bg).bold();
        let d = &self.io.dashboard;
        let status = if self.paused {
            "Paused"
        } else {
            self.io.status()
        };
        let header = format!(
            " HOGWATCH  /  I/O    {status}   ·   {}s   ·   {}",
            self.interval,
            d.sample_label()
        );
        c.fill_rect(
            Rect::new(r.x, r.y, r.w, 1),
            ' ',
            Style::new(t.text, t.panel),
        );
        c.text_elided(r.x, r.y, r.w, &header, Style::new(t.text, t.panel).bold());
        // The headline: totals across physical interfaces and every disk.
        let mut x = r.x + 1;
        let tot = d.totals;
        for (text, color) in [
            (
                format!("↓ {}", or_dash(tot.net_rx_bps, iostats::bits)),
                t.cpu,
            ),
            (
                format!("↑ {}", or_dash(tot.net_tx_bps, iostats::bits)),
                t.gpu,
            ),
            (
                format!("R {}", or_dash(tot.disk_read_bps, iostats::bytes)),
                t.ram,
            ),
            (
                format!("W {}", or_dash(tot.disk_write_bps, iostats::bytes)),
                t.vram,
            ),
        ] {
            let room = r.right().saturating_sub(x);
            x += c.text_elided(x, r.y + 1, room, &text, Style::new(color, t.bg).bold()) + 3;
        }
        let footer = if self.io_page.input.is_some() { 2 } else { 1 };
        let area = Rect::new(r.x, r.y + 3, r.w, r.h.saturating_sub(3 + footer));
        let mut out = Lines {
            c,
            area,
            skip: self.io_page.scroll,
            count: 0,
        };
        let w = r.w;

        // Network.
        let physical = d.physical().count();
        out.text(
            &format!(
                "NETWORK   {physical} physical, {} virtual. Totals count physical interfaces.",
                d.interfaces.len() - physical
            ),
            normal.bold(),
        );
        let cols = fit(
            w,
            vec![
                (
                    Col {
                        title: "INTERFACE",
                        w: 0,
                    },
                    0,
                ),
                (
                    Col {
                        title: "DOWN",
                        w: 12,
                    },
                    0,
                ),
                (Col { title: "UP", w: 12 }, 0),
                (
                    Col {
                        title: "PKTS ↓/↑",
                        w: 15,
                    },
                    84,
                ),
                (
                    Col {
                        title: "USED",
                        w: 8,
                    },
                    94,
                ),
                (
                    Col {
                        title: "LINK",
                        w: 12,
                    },
                    106,
                ),
                (
                    Col {
                        title: "ERR·DROP",
                        w: 11,
                    },
                    118,
                ),
            ],
        );
        if d.interfaces.is_empty() {
            out.text("No active network interface.", dim);
        } else {
            out.header(&cols, head);
        }
        for i in &d.interfaces {
            // Virtual and tunnel interfaces are dimmed; the media label says which.
            let kind = format!("{} · {}", i.name, i.media.label());
            let trouble = i.errors() + i.drops() > 0;
            let values = [
                (kind, if i.virtual_ { dim } else { normal }),
                (or_dash(i.rx_bps, iostats::bits), Style::new(t.cpu, t.bg)),
                (or_dash(i.tx_bps, iostats::bits), Style::new(t.gpu, t.bg)),
                (
                    format!(
                        "{}/{}",
                        or_dash(i.rx_pps, iostats::ops),
                        or_dash(i.tx_pps, iostats::ops)
                    ),
                    normal,
                ),
                (or_dash(i.utilization_pct, pct), normal),
                (or_dash(i.link_bps, iostats::link), dim),
                (
                    format!("{}·{}", i.errors(), i.drops()),
                    if trouble {
                        Style::new(t.warn, t.bg)
                    } else {
                        dim
                    },
                ),
            ];
            out.cells(&cols, &values[..cols.len()]);
        }

        // Disks.
        out.blank();
        let summary = match (tot.disk_read_iops, tot.disk_write_iops) {
            (Some(r), Some(w)) => format!(
                "DISKS   {} read, {} write operations a second",
                iostats::ops(r),
                iostats::ops(w)
            ),
            _ => "DISKS".to_owned(),
        };
        out.text(&summary, normal.bold());
        let cols = fit(
            w,
            vec![
                (
                    Col {
                        title: "DISK",
                        w: 0,
                    },
                    0,
                ),
                (
                    Col {
                        title: "READ",
                        w: 12,
                    },
                    0,
                ),
                (
                    Col {
                        title: "WRITE",
                        w: 12,
                    },
                    0,
                ),
                (
                    Col {
                        title: "IOPS R/W",
                        w: 13,
                    },
                    80,
                ),
                (
                    Col {
                        title: "LAT R/W",
                        w: 17,
                    },
                    96,
                ),
                (
                    Col {
                        title: "BUSY",
                        w: 8,
                    },
                    106,
                ),
                (
                    Col {
                        title: "QUEUE",
                        w: 7,
                    },
                    114,
                ),
            ],
        );
        if d.disks.is_empty() {
            out.text("No disk counters. The OS reported no physical disks.", dim);
        } else {
            out.header(&cols, head);
        }
        for disk in &d.disks {
            let mut name = disk.label().to_owned();
            if disk.model.is_some() {
                name += &format!(" · {}", disk.device);
            }
            if let Some(kind) = disk.kind {
                name += &format!(" · {kind}");
            }
            let values = [
                (name, normal),
                (
                    or_dash(disk.read_bps, iostats::bytes),
                    Style::new(t.ram, t.bg),
                ),
                (
                    or_dash(disk.write_bps, iostats::bytes),
                    Style::new(t.vram, t.bg),
                ),
                (
                    format!(
                        "{}/{}",
                        or_dash(disk.read_iops, iostats::ops),
                        or_dash(disk.write_iops, iostats::ops)
                    ),
                    normal,
                ),
                (
                    format!(
                        "{}/{}",
                        or_dash(disk.read_latency_ms, |v| format!("{v:.1}")),
                        or_dash(disk.write_latency_ms, |v| format!("{v:.1}"))
                    ),
                    normal,
                ),
                (or_dash(disk.busy_pct, pct), normal),
                (or_dash(disk.queue_depth, |q| q.to_string()), dim),
            ];
            out.cells(&cols, &values[..cols.len()]);
        }

        // Latency.
        out.blank();
        out.text(
            "LATENCY   One 32-byte probe a second per target, only while asked",
            normal.bold(),
        );
        let cols = fit(
            w,
            vec![
                (
                    Col {
                        title: "TARGET",
                        w: 0,
                    },
                    0,
                ),
                (
                    Col {
                        title: "AVG",
                        w: 10,
                    },
                    0,
                ),
                (
                    Col {
                        title: "LOSS",
                        w: 8,
                    },
                    0,
                ),
                (
                    Col {
                        title: "LAST",
                        w: 10,
                    },
                    72,
                ),
                (
                    Col {
                        title: "P95",
                        w: 10,
                    },
                    84,
                ),
                (
                    Col {
                        title: "JITTER",
                        w: 10,
                    },
                    96,
                ),
                (
                    Col {
                        title: "MIN·MAX",
                        w: 16,
                    },
                    112,
                ),
            ],
        );
        if d.probes.is_empty() {
            out.text(
                if d.samples == 0 {
                    "Waiting for the first sample."
                } else {
                    "Probing the gateway and DNS resolver. Round trips arrive within a few seconds."
                },
                dim,
            );
        } else {
            out.header(&cols, head);
        }
        let targets = self.layout.probe_targets();
        for p in &d.probes {
            let s = &p.stats;
            let picked = p.role == Role::Custom
                && targets.iter().position(|x| *x == p.label) == Some(self.io_page.pick);
            let label = format!(
                "{}{} · {}",
                if picked { "› " } else { "" },
                p.label,
                p.method.map_or("waiting", |m| m.label())
            );
            let color = Style::new(health(t, p.health()), t.bg);
            let values = [
                (label, if picked { normal.bold() } else { normal }),
                (or_dash(s.rtt.avg, iostats::ms), color),
                (
                    or_dash(s.loss_pct, pct),
                    if s.loss_pct.is_some_and(|l| l > 0.) {
                        color
                    } else {
                        normal
                    },
                ),
                (or_dash(s.rtt.last, iostats::ms), normal),
                (or_dash(s.rtt.p95, iostats::ms), normal),
                (or_dash(s.jitter_ms, iostats::ms), normal),
                (
                    format!(
                        "{}·{}",
                        or_dash(s.rtt.min, |v| format!("{v:.1}")),
                        or_dash(s.rtt.max, |v| format!("{v:.1}"))
                    ),
                    dim,
                ),
            ];
            out.cells(&cols, &values[..cols.len()]);
        }
        if let Some(error) = &self.io_page.error {
            out.text(error, Style::new(t.warn, t.bg));
        }

        // TCP.
        out.blank();
        out.text("TCP   All connections on this machine", normal.bold());
        match &d.tcp {
            Some(tcp) => {
                let mut line = format!(
                    "Segments out {}/s   Retransmitted {}",
                    iostats::ops(tcp.out_segs_per_s),
                    or_dash(tcp.retrans_pct, pct)
                );
                if let Some(rsts) = tcp.resets_sent_per_s {
                    line += &format!("   Resets sent {rsts:.1}/s");
                }
                line += &format!(
                    "   Connections reset {:.1}/s   Failed connects {:.1}/s",
                    tcp.estab_resets_per_s, tcp.attempt_fails_per_s
                );
                let warn = tcp.retrans_pct.is_some_and(|r| r >= 2.);
                out.text(
                    &line,
                    if warn {
                        Style::new(t.warn, t.bg)
                    } else {
                        normal
                    },
                );
            }
            None => out.text("Measuring…", dim),
        }

        // Wi-Fi.
        if !d.wifi.is_empty() {
            out.blank();
            out.text(
                "WI-FI   Network names and access point addresses are never read",
                normal.bold(),
            );
            for wifi in &d.wifi {
                let mbps = |v: Option<f32>| or_dash(v, |v| format!("{v:.0}"));
                let mut line = format!(
                    "{}   signal {}   rate ↓/↑ {}/{} Mb/s",
                    wifi.interface,
                    or_dash(wifi.signal_dbm, |s| format!("{s} dBm")),
                    mbps(wifi.rx_mbps),
                    mbps(wifi.tx_mbps)
                );
                if let Some(q) = wifi.quality_pct {
                    line += &format!("   quality {q}%");
                }
                if let Some(ch) = wifi.channel {
                    line += &format!("   channel {ch}");
                }
                for part in [wifi.band, wifi.phy].into_iter().flatten() {
                    line += &format!("   {part}");
                }
                out.text(&line, normal);
            }
        }
        let last = out.count.saturating_sub(usize::from(area.h));
        if self.io_page.scroll > last {
            // The length is known only now. Draw again from the last full screen of rows.
            self.io_page.scroll = last;
            c.fill_rect(r, ' ', normal);
            self.draw_io(c, r);
            return;
        }

        let bar = Style::new(t.text, t.panel);
        if let Some(input) = &self.io_page.input {
            let prompt = format!(" Add latency target (IP address or host name): {input}_");
            c.fill_rect(Rect::new(r.x, r.bottom() - 2, r.w, 1), ' ', bar);
            c.text_elided(r.x, r.bottom() - 2, r.w, &prompt, bar.bold());
            c.text_elided(r.x, r.bottom() - 1, r.w, " Enter Add  Esc Cancel", bar);
        } else {
            c.fill_rect(Rect::new(r.x, r.bottom() - 1, r.w, 1), ' ', bar);
            c.text_elided(r.x, r.bottom() - 1, r.w, io_keys(r.w), bar);
        }
    }
}

fn io_keys(w: u16) -> &'static str {
    match w {
        0..=55 => " Esc Back  a Add  x Remove  ↑↓ Scroll",
        56..=89 => " Esc Back  a Add target  Tab Pick  x Remove  r Reset  q Quit",
        _ => {
            " Esc Back  a Add target  Tab Pick  x Remove  r Reset  F4 Setup  F6 Specs  F7 Room  ↑↓ Scroll  q Quit"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::Event;
    use hogwatch_engine::dashboard::Layout;
    use hogwatch_engine::{settings::Settings, theme::ThemeRegistry};
    use std::sync::{Arc, Mutex, mpsc};

    fn app() -> TuiApp {
        let (tx, _rx) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
        );
        // Start from the default layout, not the profile of whoever runs the tests.
        app.layout = Layout::default();
        app.hide_room();
        app
    }

    #[test]
    fn f8_opens_the_page_and_it_renders_at_every_width() {
        let mut app = app();
        let press = |app: &mut TuiApp, k| app.handle_event(Event::Key(k, Modifiers::default()));
        press(&mut app, Key::F(8));
        assert!(app.io.open);
        for (w, h) in [(40, 12), (60, 20), (132, 38), (200, 60)] {
            let mut canvas = Canvas::new(w, h);
            app.render(&mut canvas);
            let text = canvas.to_plain_text();
            assert!(text.contains("I/O"), "{w}x{h}: {text}");
        }
        // Typing a target never triggers page keys, and Esc cancels the prompt only.
        press(&mut app, Key::Char('a'));
        for ch in "x r s".chars() {
            press(&mut app, Key::Char(ch));
        }
        assert!(app.io.open && app.io_page.input.as_deref() == Some("x r s"));
        press(&mut app, Key::Esc);
        assert!(app.io.open && app.io_page.input.is_none());
        press(&mut app, Key::Char('s'));
        assert!(!app.io.open && app.sensors.open, "s switches to sensors");
        press(&mut app, Key::Esc);
        press(&mut app, Key::F(8));
        press(&mut app, Key::Esc);
        assert!(!app.io.open);
    }

    #[test]
    fn only_page_and_program_keys_pass_through_to_the_dashboard() {
        let mut app = app();
        let plain = Modifiers::default();
        let ctrl = Modifiers {
            ctrl: true,
            ..plain
        };
        let mut keys: Vec<Key> = (' '..='~').map(Key::Char).collect();
        keys.extend((1..=12).map(Key::F));
        keys.extend([Key::Enter, Key::Backspace, Key::Insert, Key::Delete]);
        keys.extend([Key::Tab, Key::BackTab, Key::Left, Key::Right]);
        for key in keys {
            let passes = matches!(
                key,
                Key::F(2..=9) | Key::Char(',' | ' ' | 'p' | 'P' | 'i' | 'q' | 'Q')
            );
            app.io_page.input = None;
            assert_eq!(!app.io_key(key, plain), passes, "{key:?}");
        }
        app.io_page.input = None;
        assert!(
            !app.io_key(Key::Char('t'), ctrl),
            "Ctrl+T changes the theme"
        );
        assert!(app.io_key(Key::Char('f'), ctrl), "Ctrl+F needs the filter");
    }

    #[test]
    fn end_shows_the_last_rows_at_once() {
        let mut app = app();
        app.open_io();
        let mut c = Canvas::new(80, 12);
        app.render(&mut c);
        assert!(c.to_plain_text().contains("NETWORK"));
        app.handle_event(Event::Key(Key::End, Modifiers::default()));
        app.render(&mut c);
        let text = c.to_plain_text();
        assert!(text.contains("TCP") && !text.contains("NETWORK"), "{text}");
    }

    #[test]
    fn probes_stop_when_another_view_covers_the_page() {
        let mut app = app();
        let press = |app: &mut TuiApp, k| app.handle_event(Event::Key(k, Modifiers::default()));
        assert_eq!(app.io_demand(), (true, false), "tiles on, latency opt-in");
        press(&mut app, Key::F(8));
        assert_eq!(app.io_demand(), (true, true));
        press(&mut app, Key::F(7));
        assert!(app.io.open && app.room.is_some());
        assert_eq!(
            app.io_demand(),
            (true, false),
            "the Room shows totals, never probes"
        );
        app.hide_room();
        press(&mut app, Key::F(6));
        assert!(!app.io_demand().1, "specs cover the page");
    }

    #[test]
    fn the_dashboard_line_shows_enabled_tiles_and_opens_the_page() {
        let mut app = app();
        let mut canvas = Canvas::new(132, 1);
        assert_eq!(app.io_overview(&mut canvas, Rect::new(0, 0, 132, 1)), 1);
        let text = canvas.to_plain_text();
        assert!(text.contains("NET") && text.contains("DISK"), "{text}");
        assert!(!text.contains("LAT"), "latency is opt-in");
        app.layout.set(Tile::Network, false);
        app.layout.set(Tile::Disk, false);
        assert_eq!(app.io_overview(&mut canvas, Rect::new(0, 0, 132, 1)), 0);
    }
}
