//! The I/O view: network and disk throughput first, then operation rates, latency probes, TCP
//! health and Wi-Fi link quality. The tiles above the process table share the same samples.
//! Probe targets are named by role; only a target the user typed is shown as typed.
use super::{theme, widgets};
use eframe::egui::{
    self, Align2, Color32, Margin, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use hogwatch_engine::dashboard::{Layout, Tile};
use hogwatch_engine::iostats::{
    self, Dashboard, Disk, Health, Interface, Monitor, Probe, Role, Tcp, Wifi, probe,
};

fn down() -> Color32 {
    theme::cpu()
}

fn up() -> Color32 {
    theme::gpu()
}

fn read() -> Color32 {
    theme::ram()
}

fn write() -> Color32 {
    theme::vram()
}

fn health(h: Health) -> Color32 {
    match h {
        Health::Poor => theme::crit(),
        Health::Fair => theme::warn(),
        Health::Good => theme::text(),
        Health::Unknown => theme::text2(),
    }
}

const DASH: &str = "–";

fn or_dash<T>(v: Option<T>, f: impl FnOnce(T) -> String) -> String {
    v.map_or_else(|| DASH.into(), f)
}

fn pct(v: f32) -> String {
    format!("{v:.1}%")
}

fn latency_line(d: &Dashboard) -> Option<String> {
    let part = |role: Role, name: &str| {
        let p = d.probe(role)?;
        Some(format!("{name} {}", or_dash(p.stats.rtt.avg, iostats::ms)))
    };
    let parts: Vec<String> = [part(Role::Gateway, "gw"), part(Role::DnsResolver, "DNS")]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join("   "))
}

/// Round trips with losses left out, for a trend line.
fn replies(p: &Probe) -> Vec<f32> {
    p.history.iter().flatten().copied().collect()
}

fn peak(lines: &[(&[f32], Color32)]) -> f32 {
    lines
        .iter()
        .flat_map(|(h, _)| h.iter())
        .fold(0f32, |m, v| m.max(*v))
}

/// One overview tile. Returns true when clicked.
#[allow(clippy::too_many_arguments)]
fn card(
    ui: &mut Ui,
    w: f32,
    height: f32,
    accent: Color32,
    title: &str,
    value: &str,
    detail: &str,
    lines: &[(&[f32], Color32)],
    tip: &str,
) -> bool {
    let (r, response) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let p = ui.painter_at(r);
    let fill = if response.hovered() {
        theme::card_hi()
    } else {
        theme::card()
    };
    p.rect(
        r,
        8.,
        fill,
        Stroke::new(1.0f32, theme::border()),
        StrokeKind::Inside,
    );
    let tall = height > 45.;
    let inset = if w < 130. { 8. } else { 12. };
    let x = r.left() + inset;
    let title_y = if tall { r.top() + 15. } else { r.center().y };
    p.circle_filled(pos2(x + 2.5, title_y), 2.5, accent);
    widgets::text_elided(
        &p,
        pos2(x + 11., title_y),
        Align2::LEFT_CENTER,
        title,
        theme::semibold(12.),
        theme::text2(),
        if tall { w - 2. * inset - 10. } else { 70. },
    );
    if tall {
        let value_y = title_y + 22.;
        let text = widgets::text_elided(
            &p,
            pos2(x, value_y),
            Align2::LEFT_CENTER,
            value,
            theme::semibold(if w < 260. { 14. } else { 17. }),
            theme::text(),
            w - 2. * inset,
        );
        let trend = egui::Rect::from_min_max(
            pos2(text.right() + 10., value_y - 10.),
            pos2(r.right() - inset, value_y + 9.),
        );
        if trend.width() >= 38. {
            let max = peak(lines).max(1e-3) * 1.08;
            for (history, color) in lines {
                widgets::sparkline(&p, trend, history, max, *color);
            }
        }
        widgets::text_elided(
            &p,
            pos2(x, r.bottom() - 16.),
            Align2::LEFT_CENTER,
            detail,
            theme::body(11.5),
            theme::text2(),
            w - 2. * inset,
        );
    } else {
        widgets::text_elided(
            &p,
            pos2(r.right() - inset, title_y),
            Align2::RIGHT_CENTER,
            value,
            theme::semibold(13.),
            theme::text(),
            (w - 2. * inset - 82.).max(40.),
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip)
        .clicked()
}

fn tile(ui: &mut Ui, t: Tile, io: &Monitor, w: f32, height: f32) -> bool {
    let d = &io.dashboard;
    // Before two samples there is no rate yet; after that a missing total means no source.
    let waiting = || {
        if d.samples >= 2 && !io.unavailable {
            DASH.to_owned()
        } else {
            io.status().to_owned()
        }
    };
    match t {
        Tile::Network => {
            let detail = d.busiest().map_or_else(
                || "No active interface".to_owned(),
                |i| {
                    let mut s = format!("{} · {}", i.name, i.media.label());
                    if let Some(link) = i.link_bps {
                        s += &format!(" · {}", iostats::link(link));
                    }
                    s
                },
            );
            card(
                ui,
                w,
                height,
                down(),
                "Network",
                &d.network_line().unwrap_or_else(waiting),
                &detail,
                &[(&d.rx_history, down()), (&d.tx_history, up())],
                "Throughput of the physical interfaces, down and up.\nClick for the I/O page (F8).",
            )
        }
        Tile::Disk => {
            let t = d.totals;
            let detail = match (t.disk_read_iops, t.disk_write_iops) {
                (Some(r), Some(w)) => format!(
                    "{} / {} IOPS read / write",
                    iostats::ops(r),
                    iostats::ops(w)
                ),
                _ => format!("{} disks", d.disks.len()),
            };
            card(
                ui,
                w,
                height,
                read(),
                "Disk",
                &d.disk_line().unwrap_or_else(waiting),
                &detail,
                &[(&d.read_history, read()), (&d.write_history, write())],
                "Read and write throughput of every disk.\nClick for the I/O page (F8).",
            )
        }
        Tile::Latency => {
            let gateway = d.probe(Role::Gateway);
            let history = gateway.map(replies).unwrap_or_default();
            let detail = gateway.map_or_else(
                || "Probing the gateway and DNS resolver".to_owned(),
                |p| {
                    format!(
                        "loss {} · jitter {}",
                        or_dash(p.stats.loss_pct, pct),
                        or_dash(p.stats.jitter_ms, iostats::ms)
                    )
                },
            );
            let accent = gateway.map_or(theme::text2(), |p| health(p.health()));
            card(
                ui,
                w,
                height,
                accent,
                "Latency",
                &latency_line(d).unwrap_or_else(waiting),
                &detail,
                &[(&history, accent)],
                "Round trip to the gateway and DNS resolver, one small probe a second each.\nClick for the I/O page (F8).",
            )
        }
        _ => false,
    }
}

/// The I/O tiles above the process table. Returns true when one is clicked.
pub(super) fn overview(ui: &mut egui::Ui, layout: &Layout, io: &Monitor, compact: bool) -> bool {
    let tiles: Vec<Tile> = Tile::IO
        .into_iter()
        .filter(|t| layout.enabled(*t))
        .collect();
    if tiles.is_empty() {
        return false;
    }
    egui::Panel::top("io-overview")
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(theme::bg())
                .inner_margin(Margin::symmetric(16, 4)),
        )
        .show(ui, |ui| {
            let gap = if compact { 5. } else { 8. };
            let height = if compact { 40. } else { 76. };
            let mut clicked = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let w = ((ui.available_width() + gap) / tiles.len() as f32 - gap).floor();
                for t in &tiles {
                    clicked |= tile(ui, *t, io, w, height);
                }
            });
            clicked
        })
        .inner
}

/// What the page asks the window to do with the saved layout.
pub(super) enum Action {
    Stay,
    Add(String),
    Remove(usize),
}

/// Page state that outlives a frame: the target being typed and why the last one was refused.
#[derive(Debug, Default)]
pub(super) struct Page {
    pub draft: String,
    pub error: Option<String>,
}

fn section(ui: &mut Ui, title: &str, summary: Option<String>) {
    ui.add_space(10.);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(theme::semibold(15.))
                .color(theme::text()),
        );
        if let Some(summary) = summary {
            ui.label(RichText::new(summary).size(13.).color(theme::text2()));
        }
    });
    ui.add_space(4.);
}

fn cell(ui: &mut Ui, text: impl Into<String>, color: Color32) -> egui::Response {
    ui.label(RichText::new(text.into()).size(12.5).color(color))
}

/// The first column of a table: a name and a dimmer second line, one line each, cut with an
/// ellipsis rather than wrapped, so rows keep one height.
fn name_cell(ui: &mut Ui, name: &str, sub: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.set_width(190.);
        ui.add(egui::Label::new(RichText::new(name).size(12.5).color(color)).truncate());
        if !sub.is_empty() {
            ui.add(egui::Label::new(RichText::new(sub).size(11.).color(theme::text2())).truncate());
        }
    });
}

fn head(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(theme::text2()));
}

fn trend(ui: &mut Ui, lines: &[(&[f32], Color32)]) {
    let (r, _) = ui.allocate_exact_size(vec2(110., 16.), Sense::hover());
    let max = peak(lines).max(1e-3) * 1.08;
    for (history, color) in lines {
        widgets::sparkline(ui.painter(), r, history, max, *color);
    }
}

fn empty(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(theme::text2()));
}

fn interfaces(ui: &mut Ui, list: &[Interface]) {
    if list.is_empty() {
        empty(ui, "No active network interface.");
        return;
    }
    egui::Grid::new("io-network")
        .striped(true)
        .spacing(vec2(14., 4.))
        .show(ui, |ui| {
            for h in [
                "Interface",
                "Down",
                "Up",
                "Packets ↓ / ↑",
                "Used",
                "Link",
                "MTU",
                "Errors · drops",
                "Trend",
            ] {
                head(ui, h);
            }
            ui.end_row();
            for i in list {
                let color = if i.virtual_ {
                    theme::text2()
                } else {
                    theme::text()
                };
                name_cell(ui, &i.name, i.media.label(), color);
                cell(ui, or_dash(i.rx_bps, iostats::bits), down());
                cell(ui, or_dash(i.tx_bps, iostats::bits), up());
                cell(
                    ui,
                    format!(
                        "{} / {}",
                        or_dash(i.rx_pps, iostats::ops),
                        or_dash(i.tx_pps, iostats::ops)
                    ),
                    theme::text(),
                );
                cell(ui, or_dash(i.utilization_pct, pct), theme::text());
                cell(ui, or_dash(i.link_bps, iostats::link), theme::text2());
                cell(ui, or_dash(i.mtu, |m| m.to_string()), theme::text2());
                let trouble = i.errors() + i.drops() > 0;
                cell(
                    ui,
                    format!("{} · {}", i.errors(), i.drops()),
                    if trouble {
                        theme::warn()
                    } else {
                        theme::text2()
                    },
                )
                .on_hover_text("Errors and drops since the page opened or stats were reset");
                trend(ui, &[(&i.rx_history, down()), (&i.tx_history, up())]);
                ui.end_row();
            }
        });
}

fn disks(ui: &mut Ui, list: &[Disk]) {
    if list.is_empty() {
        empty(ui, "No disk counters. The OS reported no physical disks.");
        return;
    }
    egui::Grid::new("io-disks")
        .striped(true)
        .spacing(vec2(14., 4.))
        .show(ui, |ui| {
            for h in [
                "Disk",
                "Read",
                "Write",
                "IOPS r / w",
                "Latency r / w",
                "Busy",
                "Queue",
                "Trend",
            ] {
                head(ui, h);
            }
            ui.end_row();
            for d in list {
                let mut sub = if d.model.is_some() {
                    d.device.clone()
                } else {
                    String::new()
                };
                if let Some(kind) = d.kind {
                    if !sub.is_empty() {
                        sub += " · ";
                    }
                    sub += kind;
                }
                name_cell(ui, d.label(), &sub, theme::text());
                cell(ui, or_dash(d.read_bps, iostats::bytes), read());
                cell(ui, or_dash(d.write_bps, iostats::bytes), write());
                cell(
                    ui,
                    format!(
                        "{} / {}",
                        or_dash(d.read_iops, iostats::ops),
                        or_dash(d.write_iops, iostats::ops)
                    ),
                    theme::text(),
                );
                cell(
                    ui,
                    format!(
                        "{} / {}",
                        or_dash(d.read_latency_ms, iostats::ms),
                        or_dash(d.write_latency_ms, iostats::ms)
                    ),
                    theme::text(),
                );
                cell(ui, or_dash(d.busy_pct, pct), theme::text());
                cell(
                    ui,
                    or_dash(d.queue_depth, |q| q.to_string()),
                    theme::text2(),
                );
                trend(
                    ui,
                    &[(&d.read_history, read()), (&d.write_history, write())],
                );
                ui.end_row();
            }
        });
}

fn latency(ui: &mut Ui, d: &Dashboard, layout: &Layout, page: &mut Page) -> Action {
    let mut action = Action::Stay;
    if d.probes.is_empty() && d.samples > 0 {
        empty(
            ui,
            "Probing the gateway and DNS resolver. The first round trips arrive within a few seconds.",
        );
    }
    if !d.probes.is_empty() {
        egui::Grid::new("io-latency")
            .striped(true)
            .spacing(vec2(14., 4.))
            .show(ui, |ui| {
                for h in [
                    "Target",
                    "Last",
                    "Average",
                    "p95",
                    "Min · max",
                    "Jitter",
                    "Loss",
                    "Trend",
                    "",
                ] {
                    head(ui, h);
                }
                ui.end_row();
                for p in &d.probes {
                    let s = &p.stats;
                    let color = health(p.health());
                    let method = p.method.map_or("waiting", |m| m.label());
                    name_cell(ui, &p.label, method, theme::text());
                    cell(ui, or_dash(s.rtt.last, iostats::ms), theme::text());
                    cell(ui, or_dash(s.rtt.avg, iostats::ms), color);
                    cell(ui, or_dash(s.rtt.p95, iostats::ms), theme::text());
                    cell(
                        ui,
                        format!(
                            "{} · {}",
                            or_dash(s.rtt.min, iostats::ms),
                            or_dash(s.rtt.max, iostats::ms)
                        ),
                        theme::text2(),
                    );
                    cell(ui, or_dash(s.jitter_ms, iostats::ms), theme::text());
                    cell(
                        ui,
                        format!("{} of {}", or_dash(s.loss_pct, pct), s.sent),
                        if s.loss_pct.is_some_and(|l| l > 0.) {
                            color
                        } else {
                            theme::text()
                        },
                    );
                    trend(ui, &[(&replies(p), color)]);
                    let index = layout.probe_targets().iter().position(|t| *t == p.label);
                    match index {
                        Some(i) if p.role == Role::Custom => {
                            if ui.small_button("Remove").clicked() {
                                action = Action::Remove(i);
                            }
                        }
                        _ => {
                            ui.label("");
                        }
                    }
                    ui.end_row();
                }
            });
    }
    ui.add_space(6.);
    ui.horizontal(|ui| {
        let full = layout.probe_targets().len() >= probe::MAX_CUSTOM;
        let field = ui.add_enabled(
            !full,
            egui::TextEdit::singleline(&mut page.draft)
                .align(egui::Align2::LEFT_CENTER)
                .hint_text("IP address or host name")
                .desired_width(228.),
        );
        let submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (ui
            .add_enabled(!full && !page.draft.trim().is_empty(), egui::Button::new("Add target"))
            .clicked()
            || submit)
            && !page.draft.trim().is_empty()
        {
            action = Action::Add(page.draft.trim().to_owned());
        }
        let note = if full {
            "Six added targets at most."
        } else {
            "Up to six of your own. Typed targets are probed while this page or the Latency tile shows."
        };
        ui.label(RichText::new(note).size(11.5).color(theme::text2()));
    });
    if let Some(error) = &page.error {
        ui.label(RichText::new(error).size(12.).color(theme::warn()));
    }
    action
}

fn tcp(ui: &mut Ui, t: Option<&Tcp>) {
    let Some(t) = t else {
        empty(ui, "Measuring…");
        return;
    };
    ui.horizontal_wrapped(|ui| {
        let item = |ui: &mut Ui, name: &str, value: String, warn: bool| {
            ui.label(RichText::new(name).size(12.).color(theme::text2()));
            ui.label(RichText::new(value).size(12.5).color(if warn {
                theme::warn()
            } else {
                theme::text()
            }));
            ui.add_space(10.);
        };
        item(
            ui,
            "Segments out",
            format!("{}/s", iostats::ops(t.out_segs_per_s)),
            false,
        );
        item(
            ui,
            "Retransmitted",
            or_dash(t.retrans_pct, pct),
            t.retrans_pct.is_some_and(|r| r >= 2.),
        );
        if let Some(r) = t.resets_sent_per_s {
            item(ui, "Resets sent", format!("{r:.1}/s"), false);
        }
        item(
            ui,
            "Connections reset",
            format!("{:.1}/s", t.estab_resets_per_s),
            false,
        );
        item(
            ui,
            "Failed connects",
            format!("{:.1}/s", t.attempt_fails_per_s),
            false,
        );
    });
}

fn wifi(ui: &mut Ui, list: &[Wifi]) {
    egui::Grid::new("io-wifi")
        .striped(true)
        .spacing(vec2(14., 4.))
        .show(ui, |ui| {
            for h in [
                "Radio",
                "Signal",
                "Quality",
                "Rate ↓ / ↑",
                "Channel",
                "Band",
                "PHY",
            ] {
                head(ui, h);
            }
            ui.end_row();
            for w in list {
                cell(ui, &w.interface, theme::text());
                cell(
                    ui,
                    or_dash(w.signal_dbm, |s| format!("{s} dBm")),
                    theme::text(),
                );
                cell(
                    ui,
                    or_dash(w.quality_pct, |q| format!("{q}%")),
                    theme::text(),
                );
                let mbps = |v: Option<f32>| or_dash(v, |v| format!("{v:.0}"));
                cell(
                    ui,
                    format!("{} / {} Mb/s", mbps(w.rx_mbps), mbps(w.tx_mbps)),
                    theme::text(),
                );
                cell(ui, or_dash(w.channel, |c| c.to_string()), theme::text2());
                cell(ui, w.band.unwrap_or(DASH), theme::text2());
                cell(ui, w.phy.unwrap_or(DASH), theme::text2());
                ui.end_row();
            }
        });
}

/// The full I/O page.
pub(super) fn show(
    ui: &mut egui::Ui,
    io: &mut Monitor,
    layout: &Layout,
    page: &mut Page,
    paused: bool,
) -> Action {
    let frame = egui::Frame::new()
        .fill(theme::bg())
        .inner_margin(Margin::symmetric(16, 12));
    egui::CentralPanel::default()
        .frame(frame)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new("I/O").font(theme::semibold(19.)));
                let status = if paused { "Paused" } else { io.status() };
                ui.label(
                    RichText::new(format!("  {status}  ·  {}", io.dashboard.sample_label()))
                        .size(12.)
                        .color(theme::text2()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let reset = ui.add_enabled(
                        io.dashboard.samples > 0,
                        egui::Button::new("Reset stats"),
                    );
                    if reset
                        .on_hover_text("Start fresh trends and error counts from the current sample")
                        .clicked()
                    {
                        io.dashboard.reset();
                    }
                });
            });
            let d = &io.dashboard;
            ui.add_space(4.);
            ui.horizontal_wrapped(|ui| {
                let big = |ui: &mut Ui, text: String, color: Color32| {
                    ui.label(RichText::new(text).font(theme::semibold(22.)).color(color));
                };
                let t = d.totals;
                big(ui, format!("↓ {}", or_dash(t.net_rx_bps, iostats::bits)), down());
                big(ui, format!("↑ {}", or_dash(t.net_tx_bps, iostats::bits)), up());
                ui.add_space(18.);
                big(ui, format!("R {}", or_dash(t.disk_read_bps, iostats::bytes)), read());
                big(ui, format!("W {}", or_dash(t.disk_write_bps, iostats::bytes)), write());
            });
            let mut action = Action::Stay;
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let physical = d.physical().count();
                    section(
                        ui,
                        "Network",
                        Some(format!(
                            "{physical} physical, {} virtual. Totals count physical interfaces only.",
                            d.interfaces.len() - physical
                        )),
                    );
                    interfaces(ui, &d.interfaces);
                    let t = d.totals;
                    section(
                        ui,
                        "Disks",
                        match (t.disk_read_iops, t.disk_write_iops) {
                            (Some(r), Some(w)) => Some(format!(
                                "{} read, {} write operations a second",
                                iostats::ops(r),
                                iostats::ops(w)
                            )),
                            _ => None,
                        },
                    );
                    disks(ui, &d.disks);
                    section(
                        ui,
                        "Latency",
                        Some("One 32-byte probe a second per target, only while asked. Addresses of the gateway and resolver are never shown.".into()),
                    );
                    action = latency(ui, d, layout, page);
                    section(ui, "TCP", Some("All connections on this machine".into()));
                    tcp(ui, d.tcp.as_ref());
                    if !d.wifi.is_empty() {
                        section(ui, "Wi-Fi", Some("Network names and access point addresses are never read".into()));
                        wifi(ui, &d.wifi);
                    }
                });
            action
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, FullOutput, Pos2, RawInput, Rect, Shape};

    fn find_text(frame: &FullOutput, text: &str) -> Option<Rect> {
        frame.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text().contains(text) => {
                Some(Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    }

    #[test]
    fn the_page_and_tiles_render_and_take_a_typed_target() {
        for size in [vec2(720., 520.), vec2(1240., 820.)] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let mut io = Monitor::default();
            let mut page = Page::default();
            let mut layout = Layout::default();
            layout.set(Tile::Latency, true);
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut clicked = false;
            let mut added = None;
            let mut frame = |events, page: &mut Page| {
                let input = RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                theme::headless(&ctx, input, |ui| {
                    clicked |= overview(ui, &layout, &io, false);
                    if let Action::Add(t) = show(ui, &mut io, &layout, page, false) {
                        added = Some(t);
                    }
                })
            };
            let _ = frame(vec![], &mut page);
            let output = frame(vec![], &mut page);
            for text in [
                "Reading counters",
                "No active network interface",
                "Latency",
                "Add target",
            ] {
                assert!(find_text(&output, text).is_some(), "{text} at {size:?}");
            }
            // A typed target goes to the window to validate and save.
            page.draft = "192.0.2.1".into();
            let output = frame(vec![], &mut page);
            let button = find_text(&output, "Add target").unwrap();
            assert!(screen.contains_rect(button));
            for pressed in [true, false] {
                frame(
                    vec![
                        Event::PointerMoved(button.center()),
                        Event::PointerButton {
                            pos: button.center(),
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    &mut page,
                );
            }
            assert!(!clicked);
            assert_eq!(added.as_deref(), Some("192.0.2.1"));
        }
    }
}
