//! Read-only thermal dashboard. Table rows and overview cards share the same samples.
use super::{theme, widgets};
use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Painter, Rect, RichText, Sense, Stroke, StrokeKind,
    pos2, vec2,
};
use hogwatch_engine::dashboard::{Layout, Tile};
use hogwatch_engine::sensors::{Channel, Dashboard, Group, Monitor};

pub(super) fn color(group: Group) -> Color32 {
    match group {
        Group::Cpu | Group::CpuPower => theme::cpu(),
        Group::Gpu | Group::GpuPower => theme::gpu(),
        Group::Board => theme::ram(),
        Group::Fan | Group::Psu => theme::vram(),
        _ => theme::text2(),
    }
}

fn label(p: &Painter, rect: Rect, text: &str, font: FontId, fg: Color32) {
    widgets::text_elided(
        p,
        rect.left_center(),
        Align2::LEFT_CENTER,
        text,
        font,
        fg,
        rect.width(),
    );
}

// The same tile selection is used above the process table and detail view.
// At minimum window size keep every reading reachable, even with ten groups.
fn band(
    ui: &mut egui::Ui,
    layout: &Layout,
    cards: &[&Channel],
    compact: bool,
    selected: Option<Group>,
) -> Option<(Group, String)> {
    if cards.is_empty() {
        return None;
    }
    let gap = if compact { 5. } else { 8. };
    let max_cols = ((ui.available_width() + gap) / (85. + gap)).floor().max(1.) as usize;
    let rows = cards.len().div_ceil(max_cols);
    let per_row = cards.len().div_ceil(rows);
    let height = band_height(compact || rows > 1);
    let mut picked = None;
    for row in cards.chunks(per_row) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let w = ((ui.available_width() + gap) / row.len() as f32 - gap).floor();
            for &c in row {
                if let Some(pick) = band_card(ui, c, layout, selected, w, height) {
                    picked = Some(pick);
                }
            }
        });
    }
    picked
}

fn band_height(short: bool) -> f32 {
    if short { 40. } else { 76. }
}

/// Stands in for the cards until the first sample, at the height of a single row of them.
fn pending_band(ui: &mut egui::Ui, status: &str, compact: bool) {
    let size = vec2(ui.available_width(), band_height(compact));
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect(
        r,
        8.,
        theme::card(),
        Stroke::new(1.0f32, theme::border()),
        StrokeKind::Inside,
    );
    label(
        &p,
        r.shrink2(vec2(12., 0.)),
        status,
        theme::body(12.),
        theme::text2(),
    );
}

fn band_card(
    ui: &mut egui::Ui,
    c: &Channel,
    layout: &Layout,
    selected: Option<Group>,
    w: f32,
    height: f32,
) -> Option<(Group, String)> {
    let s = &c.reading;
    let (r, response) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let p = ui.painter_at(r);
    let g = s.group;
    let warning = layout.warning(c);
    let accent = if warning { theme::warn() } else { color(g) };
    let active = selected == Some(g);
    let fill = if active {
        theme::row_sel()
    } else if response.hovered() {
        theme::card_hi()
    } else {
        theme::card()
    };
    p.rect(
        r,
        8.,
        fill,
        Stroke::new(
            1.0f32,
            if active || warning {
                accent
            } else {
                theme::border()
            },
        ),
        StrokeKind::Inside,
    );
    let short = w < 130.;
    let inset = if short { 8. } else { 12. };
    let x = r.left() + inset;
    let y = r.top() + if height > 45. { 15. } else { 11. };
    let grouped = w > 199. && height < 45.;
    let heading = match g {
        Group::Cpu if !grouped && w >= 142. => hogwatch_engine::hardware::short_brand(),
        Group::Cpu => "CPU temp",
        Group::Gpu => "GPU temp",
        Group::Board => "Board",
        Group::Fan => "Fans",
        Group::Drive => "Storage",
        Group::Other => "Other",
        Group::CpuPower => "CPU power",
        Group::GpuPower => "GPU power",
        Group::Psu => "PSU power",
        Group::Power => "Other power",
    };
    let title_y = if grouped { r.center().y } else { y };
    p.circle_filled(pos2(x + 2.5, title_y), 2.5, accent);
    widgets::text_elided(
        &p,
        pos2(x + 11., title_y),
        Align2::LEFT_CENTER,
        heading,
        theme::semibold(if short { 10.5 } else { 12. }),
        theme::text2(),
        w - 2. * inset - 10. - if grouped { 82. } else { 0. },
    );
    let value = g.format(s.value);
    let sz = if height > 45. {
        if short { 16. } else { 19. }
    } else {
        13.
    };
    let value_y = if height > 45. { y + 22. } else { y + 16. };
    let text = widgets::text_elided(
        &p,
        if grouped {
            pos2(r.right() - inset, title_y)
        } else {
            pos2(x, value_y)
        },
        if grouped {
            Align2::RIGHT_CENTER
        } else {
            Align2::LEFT_CENTER
        },
        &value,
        theme::semibold(sz),
        if warning { accent } else { theme::text() },
        if grouped { 80. } else { w - 2. * inset },
    );
    if height > 45. {
        let trend = Rect::from_min_max(
            pos2(text.right() + 10., value_y - 10.),
            pos2(r.right() - inset, value_y + 9.),
        );
        if trend.width() >= 38. {
            widgets::sparkline(&p, trend, &c.history, c.max.max(1.) * 1.08, accent);
        }
        widgets::text_elided(
            &p,
            pos2(x, r.bottom() - 16.),
            Align2::LEFT_CENTER,
            layout.name(s),
            theme::body(11.5),
            theme::text2(),
            w - 2. * inset,
        );
    }
    let tip = format!(
        "{}   ·   {}\n{}   ·   {}\nMin {}    Avg {}    Max {}\nClick to inspect this group",
        Tile::Sensor(g).title(),
        value,
        s.name,
        s.source,
        g.format(c.min),
        g.format(c.average()),
        g.format(c.max)
    );
    if response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip)
        .clicked()
    {
        return Some((g, s.id.clone()));
    }
    None
}

pub(super) fn overview(
    ui: &mut egui::Ui,
    layout: &Layout,
    monitor: &Monitor,
    compact: bool,
    selected: Option<Group>,
) -> Option<(Group, String)> {
    let cards = layout.sensors(&monitor.dashboard);
    // The first sample lands a moment after the window opens. Hold the strip's place until
    // then, so the process table does not move under the pointer.
    let pending = layout.needs_sensors() && monitor.waiting();
    if cards.is_empty() && !pending {
        return None;
    }
    egui::Panel::top("sensor-overview")
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(theme::bg())
                .inner_margin(Margin::symmetric(16, 4)),
        )
        .show(ui, |ui| {
            if cards.is_empty() {
                pending_band(ui, monitor.status(), compact);
                return None;
            }
            band(ui, layout, &cards, compact, selected)
        })
        .inner
}

pub(super) enum DockAction {
    Stay,
    Close,
    Expand,
}

pub(super) fn dock(
    ui: &mut egui::Ui,
    group: Group,
    d: &Dashboard,
    layout: &Layout,
    focus: &mut Option<String>,
) -> DockAction {
    let mut action = DockAction::Stay;
    egui::Panel::right("sensor-inspector")
        .resizable(false)
        .exact_size(330.)
        .frame(
            egui::Frame::new()
                .fill(theme::panel())
                .inner_margin(Margin::symmetric(12, 12)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(Tile::Sensor(group).title())
                        .font(theme::semibold(16.))
                        .color(theme::text()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("×")
                        .on_hover_text("Close inspector (Esc)")
                        .clicked()
                    {
                        action = DockAction::Close;
                    }
                    if ui.button("Expand").clicked() {
                        action = DockAction::Expand;
                    }
                });
            });
            let rows = || d.rows().filter(|c| c.reading.group == group);
            let selected = rows()
                .find(|c| Some(&c.reading.id) == focus.as_ref())
                .or_else(|| layout.selected(d, group));
            let Some(current) = selected else {
                ui.label("The selected sensor is offline. Check Configure for details.");
                return;
            };
            ui.add_space(6.);
            history(ui, current, layout);
            ui.add_space(3.);
            ui.columns(3, |cols| {
                for (col, (title, v)) in cols.iter_mut().zip([
                    ("MIN", current.min),
                    ("AVG", current.average()),
                    ("MAX", current.max),
                ]) {
                    col.label(RichText::new(title).size(11.).color(theme::text3()));
                    col.label(
                        RichText::new(group.format(v))
                            .font(theme::semibold(13.))
                            .color(theme::text()),
                    );
                }
            });
            ui.add_space(4.);
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt(("inspect", group))
                .show(ui, |ui| {
                    for c in rows() {
                        let s = &c.reading;
                        let (r, hit) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 43.), Sense::click());
                        let p = ui.painter_at(r);
                        if s.id == current.reading.id || hit.hovered() {
                            p.rect_filled(
                                r,
                                6.,
                                if hit.hovered() {
                                    theme::row_hover()
                                } else {
                                    theme::row_sel()
                                },
                            );
                        }
                        let x = r.left() + 9.;
                        widgets::text_elided(
                            &p,
                            pos2(x, r.top() + 13.),
                            Align2::LEFT_CENTER,
                            layout.name(s),
                            theme::semibold(13.),
                            theme::text(),
                            r.width() - 111.,
                        );
                        p.text(
                            pos2(x, r.top() + 30.),
                            Align2::LEFT_CENTER,
                            s.source,
                            theme::body(11.5),
                            theme::text2(),
                        );
                        p.text(
                            pos2(r.right() - 9., r.center().y),
                            Align2::RIGHT_CENTER,
                            group.format(s.value),
                            theme::mono(12.),
                            if layout.warning(c) {
                                theme::warn()
                            } else {
                                color(group)
                            },
                        );
                        if hit.on_hover_text(&s.name).clicked() {
                            *focus = Some(s.id.clone());
                        }
                    }
                });
        });
    action
}

fn row_height(space: f32, count: usize) -> f32 {
    // Keep the last visible sensor whole before scrolling. Prefer 48 px,
    // compacting a few pixels when that lets the next row fit.
    let n = (space / 48.).ceil().max(1.);
    if count < n as usize {
        return 48.;
    }
    let rows = if space / n >= 42. {
        n
    } else {
        (n - 1.).max(1.)
    };
    (space / rows).floor().clamp(42., 52.)
}

fn row(
    ui: &mut egui::Ui,
    channel: Option<&Channel>,
    height: f32,
    alt: bool,
    selected: bool,
    layout: &Layout,
) -> bool {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(r, 4., theme::row_sel());
    } else if channel.is_some() && response.hovered() {
        p.rect_filled(r, 4., theme::row_hover());
    } else if alt {
        p.rect_filled(r, 4., theme::row_alt());
    }
    let wide = r.width() >= 880.;
    let y = r.center().y;
    let x = r.left() + 10.;
    let step = if wide { 108. } else { 88. };
    let right = r.right() - 12.;
    let stats_right = if wide { right - 145. } else { right };
    let now = stats_right - 3. * step;
    let name_x = x + 76.;
    let Some(c) = channel else {
        for (x, title) in [(x, "GROUP"), (name_x, "SENSOR  /  PROVIDER")] {
            p.text(
                pos2(x, y),
                Align2::LEFT_CENTER,
                title,
                theme::semibold(10.5),
                theme::text3(),
            );
        }
        for (i, title) in ["NOW", "MIN", "AVG", "MAX"].iter().enumerate() {
            p.text(
                pos2(now + i as f32 * step, y),
                Align2::RIGHT_CENTER,
                title,
                theme::semibold(10.5),
                theme::text3(),
            );
        }
        if wide {
            p.text(
                pos2(right, y),
                Align2::RIGHT_CENTER,
                "TREND",
                theme::semibold(10.5),
                theme::text3(),
            );
        }
        return false;
    };
    let s = &c.reading;
    let accent = color(s.group);
    let fg = if s.critical.is_some_and(|v| s.value >= v) {
        theme::crit()
    } else if layout.warning(c) {
        theme::warn()
    } else {
        accent
    };
    p.text(
        pos2(x, y),
        Align2::LEFT_CENTER,
        s.group.label(),
        theme::semibold(12.),
        accent,
    );
    let width = now - name_x - step - 6.;
    label(
        p,
        Rect::from_min_size(pos2(name_x, y - 18.), vec2(width, 18.)),
        layout.name(s),
        theme::semibold(13.),
        theme::text(),
    );
    let mut info = s.source.to_owned();
    if s.alarm {
        info.push_str("  ·  Alarm");
    }
    if let Some(limit) = layout.fan_minimum(s) {
        let status = if layout.low_fan(c).is_some() {
            "LOW"
        } else {
            "Min"
        };
        info.push_str(&format!("  ·  {status} {limit} rpm"));
    }
    if let Some(limit) = s.high {
        info.push_str(&format!("  ·  High {}", s.group.format(limit)));
    }
    if let Some(limit) = s.critical {
        info.push_str(&format!("  ·  Critical {}", s.group.format(limit)));
    }
    label(
        p,
        Rect::from_min_size(pos2(name_x, y + 1.), vec2(width, 17.)),
        &info,
        theme::body(11.5),
        if layout.warning(c) {
            fg
        } else {
            theme::text3()
        },
    );
    for (i, v) in [s.value, c.min, c.average(), c.max].iter().enumerate() {
        p.text(
            pos2(now + i as f32 * step, y),
            Align2::RIGHT_CENTER,
            s.group.format(*v),
            theme::mono(if wide { 13. } else { 11.5 }),
            if i == 0 { fg } else { theme::text2() },
        );
    }
    if wide {
        widgets::sparkline(
            p,
            Rect::from_min_size(pos2(right - 115., y - 13.), vec2(115., 26.)),
            &c.history,
            c.max.max(1.) * 1.08,
            accent,
        );
    }
    response
        .on_hover_text(format!("{}\n{}\nClick to inspect history", s.name, info))
        .clicked()
}

fn history(ui: &mut egui::Ui, c: &Channel, layout: &Layout) {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 142.), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 8., theme::card());
    let accent = color(c.reading.group);
    let title = Rect::from_min_size(
        r.min + vec2(14., 9.),
        vec2(r.width() - if r.width() < 500. { 115. } else { 280. }, 20.),
    );
    label(
        p,
        title,
        layout.name(&c.reading),
        theme::semibold(13.),
        theme::text(),
    );
    let bounds = Rect::from_min_max(r.min + vec2(84., 42.), r.max - vec2(18., 16.));
    let data = &c.history;
    let low = data.iter().copied().fold(f32::INFINITY, f32::min);
    let high = data.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let pad = ((high - low) * 0.1).max(if c.reading.group == Group::Fan {
        50.
    } else {
        1.
    });
    let bottom = if low >= 0. {
        (low - pad).max(0.)
    } else {
        low - pad
    };
    let top = high + pad;
    for ratio in [0., 0.5, 1.] {
        let y = bounds.bottom() - bounds.height() * ratio;
        p.hline(bounds.x_range(), y, Stroke::new(1.0f32, theme::border()));
        p.text(
            pos2(bounds.left() - 10., y),
            Align2::RIGHT_CENTER,
            c.reading.group.format(bottom + ratio * (top - bottom)),
            theme::body(11.),
            theme::text2(),
        );
    }
    let values: Vec<_> = data.iter().map(|v| v - bottom).collect();
    widgets::sparkline(p, bounds, &values, top - bottom, accent);
    let mut index = data.len() - 1;
    if let Some(pos) = response.hover_pos().filter(|p| bounds.contains(*p)) {
        index =
            (((pos.x - bounds.left()) / bounds.width()) * (data.len() - 1) as f32).round() as usize;
    }
    let frac = if data.len() > 1 {
        index as f32 / (data.len() - 1) as f32
    } else {
        1.
    };
    let point = pos2(
        bounds.left() + bounds.width() * frac,
        bounds.bottom() - (bounds.height() - 1.) * values[index] / (top - bottom),
    );
    p.vline(point.x, bounds.y_range(), Stroke::new(1.0f32, accent));
    p.circle_filled(point, 3., accent);
    let value = c.reading.group.format(data[index]);
    p.text(
        pos2(r.right() - 16., title.center().y),
        Align2::RIGHT_CENTER,
        if r.width() < 500. {
            value
        } else {
            format!("Reading {} of {}    {value}", index + 1, data.len())
        },
        theme::semibold(12.),
        accent,
    );
}

pub(super) fn show(
    ui: &mut egui::Ui,
    monitor: &mut Monitor,
    paused: bool,
    focus: &mut Option<String>,
    layout: &Layout,
    setup: &mut hogwatch_engine::sensors::setup::Setup,
    specs: &mut hogwatch_engine::hardware::Inspector,
) {
    let ctx = &ui.ctx().clone();
    let frame = egui::Frame::new()
        .fill(theme::bg())
        .inner_margin(Margin::symmetric(16, 12));
    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Hardware sensors").font(theme::semibold(19.)));
            let status = if paused { "Paused" } else { monitor.status() };
            let count = monitor.dashboard.sample_label();
            ui.label(
                RichText::new(format!("  {status}  ·  {count}"))
                    .size(12.)
                    .color(theme::text2()),
            );
            if ui.available_width() > 500. {
                ui.add_sized(
                    vec2((ui.available_width() - 310.).min(340.), 22.),
                    egui::Label::new(
                        RichText::new(hogwatch_engine::hardware::short_brand())
                            .font(theme::semibold(13.))
                            .color(theme::cpu()),
                    )
                    .truncate(),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("Sources")
                    .on_hover_text("Sensor setup and live sources (F4)")
                    .clicked()
                {
                    setup.open();
                }
                if ui.button("Specs  F6").clicked() {
                    specs.open(hogwatch_engine::hardware::Page::Overview);
                }
                let reset = ui.add_enabled(
                    monitor.dashboard.samples > 0,
                    egui::Button::new("Reset stats"),
                );
                if reset
                    .on_hover_text("Start a fresh range with the current sample")
                    .clicked()
                {
                    monitor.dashboard.reset();
                }
            });
        });
        ui.add_space(6.);
        let d = &mut monitor.dashboard;
        let cards = layout.sensors(d);
        let picked = band(
            ui,
            layout,
            &cards,
            ctx.content_rect().height() < 650.,
            d.filter,
        );
        if let Some((g, id)) = picked {
            *focus = Some(id);
            d.filter = Some(g);
        }
        ui.add_space(6.);
        if d.count(None) == 0 {
            if d.samples > 0 {
                let [title, help] = d.empty_guidance();
                ui.add_space(10.);
                egui::Frame::new()
                    .fill(theme::card())
                    .stroke(Stroke::new(1.0f32, theme::border()))
                    .corner_radius(9.)
                    .inner_margin(Margin::symmetric(18, 20))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(title)
                                .font(theme::semibold(15.))
                                .color(theme::text()),
                        );
                        ui.add_space(3.);
                        ui.label(RichText::new(help).size(13.).color(theme::text2()));
                        if layout.sensor_gap(d, true).is_none()
                            && let Some(hint) = d.hint()
                        {
                            ui.label(RichText::new(hint).size(13.).color(theme::text2()));
                        }
                    });
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for group in std::iter::once(None).chain(Group::ALL.into_iter().map(Some)) {
                let count = d.count(group);
                if count == 0 {
                    continue;
                }
                let title = group.map_or("All", Group::label);
                if ui
                    .selectable_value(&mut d.filter, group, format!("{title}  {count}"))
                    .changed()
                {
                    *focus = None;
                }
            }
            if ui.available_size_before_wrap().x > 185. {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("Click a row to inspect history")
                            .size(12.)
                            .color(theme::text2()),
                    );
                });
            }
        });
        if layout.sensor_gap(d, true).is_none()
            && let Some(hint) = d.hint()
        {
            ui.label(RichText::new(hint).size(12.).color(theme::text2()));
        }
        ui.add_space(8.);
        ui.spacing_mut().item_spacing.y = 0.;
        row(ui, None, 30., false, false, layout);
        ui.separator();
        let room = ui.available_height();
        let selected = d.filtered().find(|c| Some(&c.reading.id) == focus.as_ref());
        let selected = if room >= 320. {
            selected
                .or_else(|| d.peak(d.filter.unwrap_or(Group::Gpu)))
                .or_else(|| d.filtered().next())
        } else {
            selected
        };
        let graph = room >= 320. && selected.is_some();
        let height = if graph { room - 154. } else { room };
        let row_h = row_height(height, d.count(d.filter));
        egui::ScrollArea::vertical()
            .id_salt(("hardware-readings", d.filter))
            .max_height((height / row_h).floor().max(1.) * row_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, c) in d.filtered().enumerate() {
                    let active = selected.is_some_and(|s| s.reading.id == c.reading.id);
                    if row(ui, Some(c), row_h, i % 2 == 0, active, layout) {
                        *focus = if active && !graph {
                            None
                        } else {
                            Some(c.reading.id.clone())
                        };
                    }
                    if active && !graph {
                        history(ui, c, layout);
                    }
                }
            });
        if graph && let Some(c) = selected {
            ui.add_space(12.);
            history(ui, c, layout);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, FullOutput, Pos2, RawInput, Shape};

    fn find_text(frame: &FullOutput, text: &str) -> Option<Rect> {
        frame.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text().contains(text) => {
                Some(Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    }

    #[test]
    fn dashboard_fits_eight_fans_above_the_chart() {
        let room = 358.;
        assert!(row_height(room, 8) * 8. <= room);
        assert_eq!(row_height(room, 6), 48.);
        for h in 160..1200 {
            assert!((42.0..=52.0).contains(&row_height(h as f32, 256)));
        }
    }

    /// The space the strip takes above the process table.
    fn strip_height(layout: &Layout, monitor: &Monitor, compact: bool) -> f32 {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut top = 0.;
        // The second pass uses the panel size remembered from the first, as the app does.
        for _ in 0..2 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1240., 820.))),
                ..Default::default()
            };
            let _ = theme::headless(&ctx, input, |ui| {
                overview(ui, layout, monitor, compact, None);
                top = ui.available_rect_before_wrap().top();
            });
        }
        top
    }

    #[test]
    fn the_strip_holds_its_place_until_the_first_sample() {
        let mut layout = Layout::default();
        let mut monitor = Monitor::default();
        // The height of a row of cards plus the panel margins.
        for compact in [false, true] {
            let cards = band_height(compact) + 8.;
            assert_eq!(strip_height(&layout, &monitor, compact), cards);
        }
        // A failed provider, or a machine without sensors, gives the space back.
        monitor.unavailable = true;
        assert_eq!(strip_height(&layout, &monitor, false), 0.);
        monitor.unavailable = false;
        monitor.dashboard.samples = 1;
        assert_eq!(strip_height(&layout, &monitor, false), 0.);
        // With every sensor tile off there is nothing to wait for.
        monitor.dashboard.samples = 0;
        for group in Group::ALL {
            layout.set(Tile::Sensor(group), false);
        }
        assert_eq!(strip_height(&layout, &monitor, false), 0.);
    }

    #[test]
    fn sources_and_reset_are_accessible_without_hardware() {
        for size in [vec2(720., 520.), vec2(1240., 820.)] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let mut monitor = Monitor::default();
            monitor.dashboard.samples = 4;
            let mut focus = None;
            let mut setup = hogwatch_engine::sensors::setup::Setup::default();
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut frame = |events| {
                let input = RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                theme::headless(&ctx, input, |ui| {
                    show(
                        ui,
                        &mut monitor,
                        false,
                        &mut focus,
                        &Layout::default(),
                        &mut setup,
                        &mut Default::default(),
                    );
                    if setup.is_open() {
                        super::super::sensor_setup::dialog(ui.ctx(), &monitor, &mut setup, false);
                    }
                })
            };
            let mut output = frame(vec![]);
            for (button, expected) in [("Reset stats", "1 sample"), ("Sources", "Sensor setup")] {
                let rect = find_text(&output, button).unwrap();
                assert!(screen.contains_rect(rect));
                let pos = rect.center();
                for pressed in [true, false] {
                    frame(vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]);
                }
                output = frame(vec![]);
                assert!(
                    find_text(&output, expected).is_some(),
                    "{button} did not reveal {expected}"
                );
            }
            let note = find_text(&output, "Monitoring only").unwrap();
            assert!(
                screen.contains_rect(note),
                "Source details outside the viewport"
            );
        }
    }
}
