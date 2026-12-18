use super::*;
use hogwatch_engine::sensors::{Channel, Group as Probe};

fn workload_detail(f: &Frame, g: &Group) -> String {
    let n = g.members.len();
    let mut detail = format!("{n} process{}", if n == 1 { "" } else { "es" });
    if let Some(program) = g.hosted_program() {
        return format!("{program}   ·   {detail}");
    }
    if g.agent.is_none() {
        detail.push_str("   ·   ");
        detail.push_str(fmt::kind_name(g.kind));
        return detail;
    }
    let mut counts = Vec::<(&str, usize)>::new();
    for &idx in &g.members {
        let proc = &f.procs[idx];
        if proc.tool == hogwatch_core::ToolKind::Other
            || matches!(proc.role, hogwatch_core::Role::Agent(_))
        {
            continue;
        }
        let tool = fmt::tool_name(proc.tool);
        if let Some((_, count)) = counts.iter_mut().find(|(name, _)| *name == tool) {
            *count += 1;
        } else {
            counts.push((tool, 1));
        }
    }
    counts.sort_unstable_by_key(|&(tool, count)| (std::cmp::Reverse(count), tool));
    for (tool, count) in counts.iter().take(2) {
        detail.push_str(&format!("   ·   {tool} ×{count}"));
    }
    detail
}

/// A scroll area per panel keeps overflow local. Use the sampled group key for
/// selection, never the changing position of a row in the sorted list.
fn list(
    ui: &mut Ui,
    rect: Rect,
    panel: Panel,
    h: f32,
    n: usize,
    mut draw: impl FnMut(&mut Ui, Rect, usize),
) {
    if rect.height() < 1. || rect.width() < 1. {
        return;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(panel).max_rect(rect));
    child.set_clip_rect(child.clip_rect().intersect(rect));
    child.spacing_mut().item_spacing.y = 0.;
    egui::ScrollArea::vertical()
        .id_salt(("room-list", panel))
        .auto_shrink([false, false])
        .show_rows(&mut child, h, n, |ui, rows| {
            for i in rows {
                let (r, _) = ui.allocate_exact_size(
                    vec2((ui.available_width() - 5.).max(1.), h),
                    Sense::hover(),
                );
                draw(ui, r, i);
            }
        });
}

/// Reserve complete rows when the list overflows. A fixed row height can
/// strand half an alert or a single power reading below a split-screen fold.
fn row_height(space: f32, n: usize, min: f32, max: f32) -> f32 {
    let visible = (space / min).floor().max(1.).min(n.max(1) as f32);
    (space / visible).clamp(min, max)
}

fn inset(r: Rect, k: f32) -> Rect {
    r.shrink2(vec2(12. * k, 3. * k))
}

fn row_bg(p: &Painter, r: Rect, i: usize, hover: bool, active: bool) {
    if active || hover || i.is_multiple_of(2) {
        p.rect_filled(
            r,
            5.,
            if active {
                theme::row_sel()
            } else if hover {
                theme::row_hover()
            } else {
                theme::row_alt()
            },
        );
    }
}

fn quiet(p: &Painter, r: Rect, s: &str, k: f32) {
    widgets::text_elided(
        p,
        r.center(),
        Align2::CENTER_CENTER,
        s,
        theme::body(15. * k),
        theme::text2(),
        r.width() - 12.,
    );
}

impl Board<'_, '_> {
    pub(super) fn resource(&self, tile: Tile, r: Rect) {
        let k = self.k;
        let f = self.view.frame;
        let p = self.ui.painter_at(r);
        let m = &f.mem;
        let gpu = &f.gpu;
        let (color, title, value, detail, hist) = match tile {
            Tile::Cpu => (
                theme::cpu(),
                "PROCESSOR",
                format!("{:.1}%", f.cpu * 100.),
                if r.width() / k >= 365. {
                    format!(
                        "{} · {:.1}/{} threads busy",
                        hogwatch_engine::hardware::short_brand(),
                        f.cpu * f.logical_cpus as f32,
                        f.logical_cpus
                    )
                } else {
                    hogwatch_engine::hardware::short_brand().to_owned()
                },
                &f.history.cpu,
            ),
            Tile::Memory => (
                theme::ram(),
                "MEMORY",
                fmt::bytes(m.phys_total.saturating_sub(m.phys_avail)),
                format!("{} available", fmt::bytes(m.phys_avail)),
                &f.history.ram,
            ),
            Tile::Gpu => (
                theme::gpu(),
                "GRAPHICS",
                format!("{:.1}%", gpu.util),
                gpu.adapter_name.clone(),
                &f.history.gpu,
            ),
            Tile::Vram => (
                theme::vram(),
                "VIDEO MEMORY",
                fmt::bytes(gpu.vram_used),
                format!("{} dedicated", fmt::bytes(gpu.vram_total)),
                &f.history.vram,
            ),
            Tile::Paging | Tile::Sensor(_) | Tile::Network | Tile::Disk | Tile::Latency => return,
        };
        let short = r.height() / k < 150.;
        p.rect(
            r,
            9.,
            theme::card(),
            Stroke::new(1.0f32, theme::border()),
            StrokeKind::Inside,
        );
        let x = r.left() + 18. * k;
        let y = r.top() + 21. * k;
        p.rect_filled(
            Rect::from_center_size(pos2(x + 2. * k, y), vec2(4. * k, 14. * k)),
            1.,
            color,
        );
        let title = p.text(
            pos2(x + 13. * k, y),
            Align2::LEFT_CENTER,
            title,
            theme::semibold(12.5 * k),
            theme::text2(),
        );
        let end = r.right() - 18. * k;
        if end - title.right() > 125. * k && !hist.is_empty() {
            let peak = hist.iter().copied().fold(0.0f32, f32::max);
            p.text(
                pos2(end, y),
                Align2::RIGHT_CENTER,
                format!("Peak {:.0}%", peak * 100.),
                theme::mono(12.5 * k),
                color,
            );
        }
        let width = r.width() - 36. * k;
        let value_y = r.top() + if short { 46. * k } else { 59. * k };
        let val = widgets::text_elided(
            &p,
            pos2(x, value_y),
            Align2::LEFT_CENTER,
            &value,
            theme::semibold(if short { 27. * k } else { 38. * k }),
            theme::text(),
            width,
        );
        let sub_y = if short {
            r.top() + 72. * k
        } else {
            r.top() + 94. * k
        };
        widgets::text_elided(
            &p,
            pos2(x, sub_y),
            Align2::LEFT_CENTER,
            &detail,
            theme::body(14. * k),
            theme::text2(),
            width,
        );
        if tile == Tile::Cpu && end - val.right() > 100. * k && !f.per_core.is_empty() {
            let bars = f.per_core.len().min(32);
            let dx = ((end - val.right() - 15. * k) / bars as f32).min(8. * k);
            for (i, chunk) in f
                .per_core
                .chunks(f.per_core.len().div_ceil(bars))
                .enumerate()
            {
                let value = chunk.iter().copied().fold(0.0f32, f32::max).clamp(0., 1.);
                let bottom = value_y + 12. * k;
                let bx = end - (bars - i) as f32 * dx;
                let mut bar =
                    Rect::from_min_max(pos2(bx, bottom - 25. * k), pos2(bx + dx * 0.7, bottom));
                p.rect_filled(bar, 1., theme::track());
                bar.min.y = bottom - (25. * k * value).max(1.);
                p.rect_filled(bar, 1., color);
            }
        }
        let chart = Rect::from_min_max(pos2(x, sub_y + 14. * k), pos2(end, r.bottom() - 10. * k));
        if chart.height() > 4. {
            for i in 0..=8 {
                let x = chart.left() + chart.width() * i as f32 / 8.;
                p.vline(x, chart.y_range(), Stroke::new(1.0f32, theme::border()));
            }
            for frac in [0., 0.5, 1.] {
                p.hline(
                    chart.x_range(),
                    chart.top() + frac * chart.height(),
                    Stroke::new(1.0f32, theme::border()),
                );
            }
            widgets::sparkline(&p, chart, hist, 1., color);
            if let Some(&last) = hist.last() {
                let y = chart.bottom() - last.clamp(0., 1.) * (chart.height() - 1.);
                p.circle_filled(pos2(end, y), 3. * k, color);
            }
        }
    }

    pub(super) fn workloads(&mut self, kind: Panel, r: Rect) {
        let k = self.k;
        let f = self.view.frame;
        let p = self.ui.painter_at(r);
        let agent = kind == Panel::Agents;
        let mut groups: Vec<_> = f
            .groups
            .iter()
            .filter(|g| (g.kind == OwnerKind::Agent) == agent)
            .collect();
        let ram = self.room.sort_memory;
        groups.sort_unstable_by(|a, b| {
            (if ram {
                b.mem.cmp(&a.mem)
            } else {
                b.cpu.total_cmp(&a.cpu)
            })
            .then_with(|| a.key.cmp(&b.key))
        });
        let cpu = groups.iter().fold(0.0_f32, |total, g| total + g.cpu);
        let mem = groups.iter().map(|g| g.mem).sum::<u64>();
        let count = groups.iter().map(|g| g.members.len()).sum::<usize>();
        let status = if r.width() < 535. * k {
            format!(
                "{} groups  ·  {count} procs  ·  {cpu:.1} cores  ·  {}",
                groups.len(),
                fmt::bytes(mem)
            )
        } else {
            format!(
                "{} groups   /   {count} processes   /   {cpu:.1} cores   /   {}",
                groups.len(),
                fmt::bytes(mem)
            )
        };
        let mut body = panel(&p, r, k, kind.title(), &status);
        if groups.is_empty() {
            quiet(
                &p,
                body,
                if agent {
                    "No active agents detected"
                } else {
                    "No other workloads"
                },
                k,
            );
            return;
        }
        let mut head = inset(body, k);
        head.max.y = head.min.y + 31. * k;
        head.max.x -= 5.;
        let trend = if head.width() > 585. * k {
            129. * k
        } else {
            0.
        };
        let gpu = if f.gpu.per_process() && head.width() > 490. * k {
            72. * k
        } else {
            0.
        };
        let mem_w = if head.width() > 400. * k {
            110. * k
        } else {
            88. * k
        };
        let cpu_w = if head.width() > 435. * k {
            108. * k
        } else {
            80. * k
        };
        let cols = |r: Rect| {
            let w = r.width();
            let m = w - trend - gpu;
            let a = m - mem_w - cpu_w;
            [
                area(r, 0., a - 9. * k),
                area(r, a, m - mem_w),
                area(r, m - mem_w, m),
                area(r, m, m + gpu),
                area(r, m + gpu + 15. * k, w),
            ]
        };
        let fields = cols(head);
        for (i, title) in [
            if agent { "AGENT   /   ID" } else { "WORKLOAD" },
            if ram { "CORES" } else { "CORES ↓" },
            if ram { "MEMORY ↓" } else { "MEMORY" },
            "GPU",
            "CPU HISTORY",
        ]
        .into_iter()
        .enumerate()
        {
            if fields[i].width() <= 0. {
                continue;
            }
            if matches!(i, 1 | 2)
                && self
                    .ui
                    .interact(fields[i], Id::unique((kind, "sort", i)), Sense::click())
                    .on_hover_text("Sort both workload lists")
                    .clicked()
            {
                self.room.sort_memory = i == 2;
            }
            text(
                &p,
                fields[i],
                title,
                theme::semibold(11.5 * k),
                if (i == 1 && !ram) || (i == 2 && ram) {
                    theme::cpu()
                } else {
                    theme::text3()
                },
                i > 0,
            );
        }
        body.min.y = head.bottom() + 2. * k;
        let row_h = if body.height() < 245. * k {
            43. * k
        } else {
            51. * k
        };
        let fit = (body.height() / row_h).floor().max(1.);
        let height = (body.height() / fit).min(62. * k);
        let focus = &mut self.room.focus;
        list(self.ui, body, kind, height, groups.len(), |ui, rect, i| {
            let g = groups[i];
            let hit = ui.interact(rect, ui.scope_id().with(("group", g.key)), Sense::click());
            let p = ui.painter_at(rect);
            row_bg(&p, rect, i, hit.hovered(), *focus == Some(g.key));
            if hit
                .on_hover_text(format!("Select {}   ·   {:016x}", label(g), g.key))
                .clicked()
            {
                *focus = if *focus == Some(g.key) {
                    None
                } else {
                    Some(g.key)
                };
            }
            let fields = cols(inset(rect, k));
            let name = fields[0];
            let cy = name.center().y;
            let color = g
                .agent
                .map_or_else(|| theme::owner_color(g.kind), theme::agent_color);
            p.rect_filled(
                Rect::from_center_size(pos2(name.left() + 2. * k, cy), vec2(4. * k, 28. * k)),
                2.,
                color,
            );
            let title = if agent {
                format!("{}    ·    {:06x}", label(g), g.key & 0xffffff)
            } else {
                label(g)
            };
            let left = name.left() + 12. * k;
            let w = name.right() - left;
            widgets::text_elided(
                &p,
                pos2(left, cy - 9. * k),
                Align2::LEFT_CENTER,
                &title,
                theme::semibold(15. * k),
                theme::text(),
                w,
            );
            let prefix = if g.worst.is_some_and(|s| s >= Severity::Warn) {
                "!   "
            } else {
                ""
            };
            let subtitle = format!("{prefix}{}", workload_detail(f, g));
            widgets::text_elided(
                &p,
                pos2(left, cy + 10. * k),
                Align2::LEFT_CENTER,
                &subtitle,
                theme::body(12. * k),
                if prefix.is_empty() {
                    theme::text2()
                } else {
                    theme::warn()
                },
                w,
            );
            for (j, value, fraction, color) in [
                (
                    1,
                    format!("{:.2}", g.cpu),
                    g.cpu / f.logical_cpus.max(1) as f32,
                    theme::cpu(),
                ),
                (
                    2,
                    fmt::bytes(g.mem),
                    g.mem as f32 / f.mem.phys_total.max(1) as f32,
                    theme::ram(),
                ),
            ] {
                let cell = fields[j];
                text(
                    &p,
                    cell.translate(vec2(0., -4. * k)),
                    &value,
                    theme::mono(14.5 * k),
                    theme::text(),
                    true,
                );
                widgets::meter(
                    &p,
                    Rect::from_min_max(
                        pos2(cell.left() + 12. * k, cy + 10. * k),
                        pos2(cell.right(), cy + 13. * k),
                    ),
                    fraction,
                    color,
                );
            }
            if gpu > 0. {
                text(
                    &p,
                    fields[3],
                    &fmt::pct(g.gpu),
                    theme::mono(14. * k),
                    theme::text2(),
                    true,
                );
            }
            if trend > 0. {
                let max = g.spark.iter().copied().fold(1.0f32, f32::max);
                widgets::sparkline(
                    &p,
                    fields[4].shrink2(vec2(1., 6. * k)),
                    &g.spark,
                    max,
                    color,
                );
            }
        });
    }

    pub(super) fn cores(&mut self, r: Rect) {
        let k = self.k;
        let p = self.ui.painter_at(r);
        let f = self.view.frame;
        let n = f.per_core.len();
        let status = format!(
            "{:.1} idle / {n}",
            (1. - f.cpu).clamp(0., 1.) * f.logical_cpus as f32
        );
        let body = panel(&p, r, k, Panel::Cores.title(), &status).shrink(5. * k);
        if n == 0 {
            return;
        }
        let ideal = (((n as f32 * body.width() / body.height()) * 0.82)
            .sqrt()
            .round() as usize)
            .max(1);
        let max_cols = (body.width() / (74. * k)).floor().max(1.) as usize;
        let cols = if n == 16 && max_cols >= 4 {
            4
        } else {
            ideal.clamp(1, max_cols).min(n)
        };
        let rows = n.div_ceil(cols);
        let h = row_height(body.height(), rows, 39. * k, f32::MAX);
        list(self.ui, body, Panel::Cores, h, rows, |ui, line, row| {
            let p = ui.painter_at(line);
            let w = line.width() / cols as f32;
            for (col, v) in f.per_core.iter().skip(row * cols).take(cols).enumerate() {
                let v = v.clamp(0., 1.);
                let rect = area(line, col as f32 * w, (col + 1) as f32 * w).shrink(3. * k);
                let colr = if v >= 0.95 {
                    theme::warn()
                } else {
                    theme::cpu()
                };
                p.rect_filled(rect, 5., theme::alpha(colr, 0.045 + v * 0.16));
                let count = format!("{:02}", row * cols + col);
                let slim = rect.height() < 56. * k;
                p.text(
                    pos2(rect.left() + 8. * k, rect.top() + 12. * k),
                    Align2::LEFT_CENTER,
                    count,
                    theme::mono(11.5 * k),
                    theme::text2(),
                );
                p.text(
                    pos2(
                        rect.right() - 8. * k,
                        rect.center().y + if slim { -k } else { 4. * k },
                    ),
                    Align2::RIGHT_CENTER,
                    format!("{:.0}%", v * 100.),
                    theme::semibold(if slim { 14. * k } else { 20. * k }),
                    theme::text(),
                );
                widgets::meter(
                    &p,
                    Rect::from_min_max(
                        pos2(rect.left() + 8. * k, rect.bottom() - 10. * k),
                        pos2(rect.right() - 8. * k, rect.bottom() - 6. * k),
                    ),
                    v,
                    colr,
                );
            }
        });
    }

    pub(super) fn alerts(&mut self, r: Rect) {
        let k = self.k;
        let p = self.ui.painter_at(r);
        let f = self.view.frame;
        let mut rows: Vec<_> = f
            .alerts
            .iter()
            .filter(|a| a.severity >= Severity::Warn)
            .map(|a| {
                let g = &f.groups[a.group];
                let title = format!("{}   ·   {}", fmt::code_name(a.flag.code), label(g));
                (a.severity, title, a.flag.reason.to_string(), Some(g.key))
            })
            .collect();
        for c in self
            .view
            .monitor
            .dashboard
            .rows()
            .filter(|c| self.view.layout.warning(c))
        {
            let s = &c.reading;
            let severity = if s.critical.is_some_and(|v| s.value >= v) {
                Severity::Critical
            } else {
                Severity::Warn
            };
            rows.push((
                severity,
                self.view.layout.name(s).to_owned(),
                match self.view.layout.low_fan(c) {
                    Some(min) => format!(
                        "{}    ·    Below {min} rpm for 3 samples",
                        s.group.format(s.value)
                    ),
                    None => format!("{}    ·    {}", s.group.format(s.value), s.source),
                },
                None,
            ));
        }
        rows.sort_by_key(|v| std::cmp::Reverse(v.0));
        let critical = rows.iter().filter(|r| r.0 == Severity::Critical).count();
        let status = format!(
            "{critical} critical   /   {} warnings",
            rows.len() - critical
        );
        let body = panel(&p, r, k, Panel::Alerts.title(), &status);
        if rows.is_empty() {
            quiet(&p, body, "No active warnings", k);
            return;
        }
        let focus = &mut self.room.focus;
        list(
            self.ui,
            body,
            Panel::Alerts,
            row_height(body.height(), rows.len(), 46. * k, 61. * k),
            rows.len(),
            |ui, rect, i| {
                let (sev, title, reason, key) = &rows[i];
                let hit = ui.interact(rect, ui.scope_id().with(("alert", i, *key)), Sense::click());
                let p = ui.painter_at(rect);
                let col = theme::severity_color(*sev);
                row_bg(&p, rect, i, hit.hovered(), key.is_some() && key == focus);
                let y = rect.center().y;
                let x = rect.left() + 28. * k;
                p.circle_filled(pos2(x - 14. * k, y - 9. * k), 4. * k, col);
                for (off, txt, font, fg) in [
                    (-10., title, theme::semibold(14. * k), col),
                    (10., reason, theme::body(13. * k), theme::text2()),
                ] {
                    widgets::text_elided(
                        &p,
                        pos2(x, y + off * k),
                        Align2::LEFT_CENTER,
                        txt,
                        font,
                        fg,
                        rect.right() - x - 7. * k,
                    );
                }
                if hit.on_hover_text(reason).clicked() && key.is_some() {
                    *focus = *key;
                }
            },
        );
    }
}

impl Board<'_, '_> {
    pub(super) fn hardware(&mut self, r: Rect) {
        let k = self.k;
        let p = self.ui.painter_at(r);
        let layout = self.view.layout;
        let d = &self.view.monitor.dashboard;
        let mut body = panel(
            &p,
            r,
            k,
            Panel::Hardware.title(),
            &format!("{} readings", d.count(None)),
        );
        let row = Rect::from_min_size(body.min, vec2(body.width(), 43. * k));
        for (i, title) in ["Overview", "All channels"].into_iter().enumerate() {
            let hit_rect = area(
                row,
                4. * k + i as f32 * 111. * k,
                110. * k + i as f32 * 111. * k,
            )
            .shrink2(vec2(0., 6. * k));
            let hit = self
                .ui
                .interact(hit_rect, Id::unique(("sensors-mode", i)), Sense::click());
            let active = self.room.all_sensors == (i == 1);
            if hit.clicked() {
                self.room.all_sensors = i == 1;
            }
            if active || hit.hovered() {
                p.rect_filled(
                    hit_rect,
                    5.,
                    if active {
                        theme::row_sel()
                    } else {
                        theme::row_hover()
                    },
                );
            }
            p.text(
                hit_rect.center(),
                Align2::CENTER_CENTER,
                title,
                theme::semibold(13. * k),
                if active { theme::cpu() } else { theme::text2() },
            );
        }
        if row.width() > 380. * k {
            p.text(
                pos2(row.right() - 9. * k, row.center().y),
                Align2::RIGHT_CENTER,
                d.sample_label(),
                theme::body(12.5 * k),
                theme::text2(),
            );
        }
        let channels: Vec<_> = if self.room.all_sensors {
            d.rows().collect()
        } else {
            layout.sensors(d)
        };
        body.min.y = row.bottom();
        let selected = channels
            .iter()
            .copied()
            .find(|c| self.room.sensor.as_ref() == Some(&c.reading.id))
            .or_else(|| channels.iter().copied().find(|c| layout.warning(c)))
            .or_else(|| {
                channels
                    .iter()
                    .copied()
                    .find(|c| matches!(c.reading.group, Probe::CpuPower | Probe::GpuPower))
            })
            .or_else(|| channels.first().copied());
        if body.height() >= 280. * k
            && let Some(c) = selected
        {
            let ideal_rows = channels.len() as f32 * 74. * k + 7. * k;
            let reserve = body.height() - (channels.len() as f32 * 40. + 7.) * k;
            let graph_h = (body.height() * 0.35)
                .min(reserve)
                .clamp(134. * k, 265. * k)
                .max(body.height() - ideal_rows);
            let rect = Rect::from_min_max(pos2(body.left(), body.bottom() - graph_h), body.max);
            self.sensor_plot(rect, c);
            body.max.y = rect.top() - 7. * k;
        }
        let active = selected.map(|c| &c.reading.id);
        let height = row_height(body.height(), channels.len(), 39. * k, 75. * k);
        let selection = &mut self.room.sensor;
        list(
            self.ui,
            body,
            Panel::Hardware,
            height,
            channels.len(),
            |ui, row, i| {
                let c = channels[i];
                let s = &c.reading;
                let hit = ui.interact(row, ui.scope_id().with(&s.id), Sense::click());
                let p = ui.painter_at(row);
                row_bg(&p, row, i, hit.hovered(), Some(&s.id) == active);
                if hit
                    .on_hover_text(format!("{}   ·   {}", s.name, s.source))
                    .clicked()
                {
                    *selection = Some(s.id.clone());
                }
                let accent = if layout.warning(c) {
                    theme::warn()
                } else {
                    super::super::sensors::color(s.group)
                };
                let row = inset(row, k);
                let y = row.center().y;
                let trend = if row.width() >= 380. * k {
                    row.width() * 0.24
                } else {
                    0.
                };
                let now = row.right() - trend;
                let left = row.left();
                let width = now - left - 115. * k;
                let name = layout.name(s);
                widgets::text_elided(
                    &p,
                    pos2(left, y - 9. * k),
                    Align2::LEFT_CENTER,
                    Tile::Sensor(s.group).title(),
                    theme::semibold(15. * k),
                    theme::text(),
                    width,
                );
                widgets::text_elided(
                    &p,
                    pos2(left, y + 10. * k),
                    Align2::LEFT_CENTER,
                    name,
                    theme::body(12.5 * k),
                    theme::text2(),
                    width,
                );
                widgets::text_elided(
                    &p,
                    pos2(now, y),
                    Align2::RIGHT_CENTER,
                    &s.group.format(s.value),
                    theme::mono(16. * k),
                    accent,
                    108. * k,
                );
                if trend > 0. {
                    let rect = Rect::from_min_max(
                        pos2(now + 19. * k, y - 14. * k),
                        pos2(row.right(), y + 14. * k),
                    );
                    widgets::sparkline(&p, rect, &c.history, c.max.max(1.) * 1.06, accent);
                }
            },
        );
    }

    fn sensor_plot(&self, rect: Rect, c: &Channel) {
        let k = self.k;
        let p = self.ui.painter_at(rect);
        let s = &c.reading;
        let color = super::super::sensors::color(s.group);
        let name = self.view.layout.name(s);
        let group = s.group;
        let d = &c.history;
        p.rect_filled(rect, 6., theme::panel());
        let x = rect.left() + 14. * k;
        let end = rect.right() - 14. * k;
        let y = rect.top() + 21. * k;
        widgets::text_elided(
            &p,
            pos2(x, y),
            Align2::LEFT_CENTER,
            name,
            theme::semibold(15. * k),
            theme::text(),
            end - x - 116. * k,
        );
        p.text(
            pos2(end, y),
            Align2::RIGHT_CENTER,
            group.format(s.value),
            theme::mono(15. * k),
            color,
        );
        let chart = Rect::from_min_max(pos2(x, y + 26. * k), pos2(end, rect.bottom() - 57. * k));
        let low = d.iter().copied().fold(f32::INFINITY, f32::min);
        let high = d.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let pad = ((high - low) * 0.12).max(if group == Probe::Fan { 50. } else { 1. });
        let bottom = if low >= 0. {
            (low - pad).max(0.)
        } else {
            low - pad
        };
        let points: Vec<_> = d.iter().map(|v| v - bottom).collect();
        for i in 0..=10 {
            p.vline(
                x + chart.width() * i as f32 / 10.,
                chart.y_range(),
                Stroke::new(1.0f32, theme::border()),
            );
        }
        for i in 0..=4 {
            p.hline(
                chart.x_range(),
                chart.top() + chart.height() * i as f32 / 4.,
                Stroke::new(1.0f32, theme::border()),
            );
        }
        widgets::sparkline(&p, chart, &points, high + pad - bottom, color);
        let hit = self
            .ui
            .interact(chart, Id::unique("room-history"), Sense::hover());
        if let Some(pos) = hit.hover_pos()
            && !d.is_empty()
        {
            let i = (((pos.x - x) / chart.width()).clamp(0., 1.) * (d.len() - 1) as f32).round()
                as usize;
            p.vline(pos.x, chart.y_range(), Stroke::new(1.0f32, color));
            hit.on_hover_text(format!(
                "{} of {}    ·    {}",
                i + 1,
                d.len(),
                group.format(d[i])
            ));
        }
        let step = (end - x) / 3.;
        for (i, (title, v)) in [("MIN", c.min), ("AVG", c.average()), ("MAX", c.max)]
            .into_iter()
            .enumerate()
        {
            let x = x + i as f32 * step;
            let y = rect.bottom() - 33. * k;
            p.text(
                pos2(x, y),
                Align2::LEFT_CENTER,
                title,
                theme::semibold(11. * k),
                theme::text3(),
            );
            widgets::text_elided(
                &p,
                pos2(x, y + 17. * k),
                Align2::LEFT_CENTER,
                &group.format(v),
                theme::mono(14. * k),
                theme::text(),
                step - 3. * k,
            );
        }
    }
}
