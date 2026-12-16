//! Hardware inventory is separate from the sensor time series. Only live
//! readings update between refreshes. Opening a specification never elevates.
use super::{theme, widgets};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Grid, Key, Layout, Margin, Rect, RichText, Sense, Stroke,
    Ui, pos2, vec2,
};
use hogwatch_engine::hardware::{Inspector, Page, Section, short_brand};
use hogwatch_engine::model::Frame;
use hogwatch_engine::sensors::{Group, Monitor};

pub(super) fn key(ctx: &egui::Context, reader: &mut Inspector) {
    let Some(page) = reader.page else { return };
    ctx.input(|i| {
        if i.key_pressed(Key::Escape) || i.key_pressed(Key::F6) {
            reader.page = None;
        } else if i.key_pressed(Key::R) {
            reader.refresh();
        } else if i.key_pressed(Key::ArrowLeft) {
            reader.page = Some(page.step(true));
        } else if i.key_pressed(Key::ArrowRight) {
            reader.page = Some(page.step(false));
        } else {
            let keys = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
            ];
            if let Some(index) = keys.iter().position(|k| i.key_pressed(*k)) {
                reader.page = Some(Page::ALL[index]);
            }
        }
    });
}

pub(super) fn show(
    ctx: &egui::Context,
    reader: &mut Inspector,
    frame: &Frame,
    sensors: &Monitor,
    paused: bool,
) {
    let Some(mut page) = reader.page else { return };
    let shell = egui::Frame::new()
        .fill(theme::bg())
        .inner_margin(Margin::symmetric(16, 12));
    egui::CentralPanel::default().frame(shell).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Hardware")
                    .font(theme::semibold(21.))
                    .color(theme::text()),
            );
            let state = if reader.busy() {
                "Reading…".into()
            } else if let Some(at) = reader.updated {
                format!("Snapshot · {}s ago", at.elapsed().as_secs())
            } else {
                "Unavailable".into()
            };
            ui.label(
                RichText::new(state)
                    .font(theme::body(12.))
                    .color(theme::text2()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Back   Esc").clicked() {
                    reader.page = None;
                }
                if ui
                    .add_enabled(!reader.busy(), egui::Button::new("Refresh   R"))
                    .clicked()
                {
                    reader.refresh();
                }
            });
        });
        ui.add_space(7.);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6., 4.);
            for (i, p) in Page::ALL.into_iter().enumerate() {
                let label = if ui.max_rect().width() >= 760. {
                    format!(" {}   {} ", i + 1, p.label())
                } else {
                    p.label().to_string()
                };
                if ui
                    .selectable_label(page == p, RichText::new(label).font(theme::semibold(13.)))
                    .on_hover_text(format!("Open {} ({})", p.label(), i + 1))
                    .clicked()
                {
                    page = p;
                    reader.page = Some(p);
                }
            }
        });
        ui.add_space(9.);
        if let Some(choice) = ribbon(ui, frame, sensors, paused) {
            reader.page = Some(choice);
            page = choice;
        }
        if let Some(error) = reader.error {
            ui.colored_label(theme::warn(), error);
        }
        ui.add_space(7.);
        let Some(data) = &reader.data else {
            if reader.error.is_none() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading processor, firmware and device properties…");
                });
            }
            return;
        };
        let sections = data.sections(page);
        let columns = (ui.available_width() / 460.).floor().clamp(1., 3.) as usize;
        let n = sections.len().min(columns).max(1);
        egui::ScrollArea::vertical()
            .id_salt(("hardware", page as u8, n))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 12.;
                ui.columns(n, |columns| {
                    let mut heights = [0usize; 3];
                    for (i, section) in sections.iter().enumerate() {
                        let col = (0..n).min_by_key(|&j| heights[j]).unwrap_or_default();
                        let ui = &mut columns[col];
                        card(ui, section, (page as u8, i));
                        ui.add_space(9.);
                        heights[col] += section.fields.len() + 2;
                    }
                });
            });
    });
}

fn card(ui: &mut Ui, s: &Section, id: (u8, usize)) {
    egui::Frame::new()
        .fill(theme::card())
        .corner_radius(8)
        .stroke(Stroke::new(1_f32, theme::border()))
        .inner_margin(Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(&s.title)
                    .font(theme::semibold(16.))
                    .color(theme::text()),
            );
            ui.add_space(4.);
            ui.separator();
            ui.add_space(4.);
            let w = ui.available_width();
            let label_width = (w * 0.34).clamp(98., 139.);
            let value_width = (w - label_width - 12.).max(64.);
            Grid::new(("hardware-fields", id))
                .num_columns(2)
                .spacing(vec2(12., 5.))
                .min_col_width(0.)
                .min_row_height(17.)
                .show(ui, |ui| {
                    for (k, v) in &s.fields {
                        ui.allocate_ui_with_layout(
                            vec2(label_width, 17.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_min_width(label_width);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(k)
                                            .font(theme::body(12.5))
                                            .color(theme::text2()),
                                    )
                                    .wrap(),
                                );
                            },
                        );
                        let fg = if k == "Unavailable"
                            || (k == "Failure predicted" && v == "Yes")
                            || (k == "Warning flags" && v != "0x00")
                            || (k == "OS health" && v != "Healthy")
                        {
                            theme::warn()
                        } else {
                            theme::text()
                        };
                        ui.allocate_ui_with_layout(
                            vec2(value_width, 17.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(v).font(theme::body(14.)).color(fg),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                            },
                        );
                        ui.end_row();
                    }
                });
        });
}

fn ribbon(ui: &mut Ui, f: &Frame, sensors: &Monitor, paused: bool) -> Option<Page> {
    let w = ui.available_width();
    let columns = if w >= 820. { 4 } else { 2 };
    let gap = 9.;
    let width = ((w - gap * (columns as f32 - 1.)) / columns as f32).floor();
    let d = &sensors.dashboard;
    let temp = |group| d.peak(group).map(|s| group.format(s.reading.value));
    let cpu = format!("{:.0}%", f.cpu * 100.);
    let gpu = f.gpu.available.then(|| format!("{:.0}%", f.gpu.util));
    let ram = (f.mem.phys_total > 0).then(|| {
        format!(
            "{:.0}%",
            100. * f.mem.phys_total.saturating_sub(f.mem.phys_avail) as f64
                / f.mem.phys_total as f64
        )
    });
    let vram = (f.gpu.available && f.gpu.vram_total > 0).then(|| {
        format!(
            "{:.0}%",
            100. * f.gpu.vram_used as f64 / f.gpu.vram_total as f64
        )
    });
    let chip = if f.gpu.adapter_name.is_empty() {
        "Graphics"
    } else {
        &f.gpu.adapter_name
    };
    let items = [
        (
            "CPU",
            short_brand(),
            Some(cpu),
            temp(Group::Cpu),
            theme::cpu(),
            &f.history.cpu,
        ),
        (
            "GPU",
            chip,
            gpu,
            temp(Group::Gpu),
            theme::gpu(),
            &f.history.gpu,
        ),
        (
            "RAM",
            "Physical memory",
            ram,
            None,
            theme::ram(),
            &f.history.ram,
        ),
        (
            "VRAM",
            "Dedicated memory",
            vram,
            None,
            theme::vram(),
            &f.history.vram,
        ),
    ];
    let mut selected = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for ((k, name, load, heat, col, hist), page) in items.into_iter()
            .zip([Page::Cpu, Page::Gpu, Page::Memory, Page::Gpu]).take(columns)
        {
            let (rect, resp) = ui.allocate_exact_size(vec2(width, 72.), Sense::click());
            let p = ui.painter_at(rect);
            let fill = if resp.hovered() { theme::card_hi() } else { theme::panel() };
            p.rect_filled(rect, 8., fill);
            let put = |y: f32, label: &str, font: FontId, color: Color32, max: f32| {
                widgets::text_elided(
                    &p, pos2(rect.left() + 12., rect.top() + y), Align2::LEFT_CENTER,
                    label, font, color, max
                );
            };
            let mut text = format!("{k}   {}", load.as_deref().unwrap_or("—"));
            let status = match (load.is_some(), heat.is_some(), paused) {
                (false, false, _) => "N/A",
                (_, _, true) => "PAUSED",
                (false, true, _) => "TEMP",
                _ => "LIVE",
            };
            if let Some(v) = heat {
                text.push_str("   ");
                text.push_str(&v);
            }
            put(17., &text, theme::semibold(14.), col, width - 71.);
            p.text(pos2(rect.right() - 12., rect.top() + 17.), Align2::RIGHT_CENTER,
                status, theme::semibold(10.), theme::text2());
            put(38., name, theme::body(12.), theme::text(), width - 24.);
            if load.is_some() {
                widgets::sparkline(
                    &p, Rect::from_min_max(rect.left_top() + vec2(10., 51.), rect.right_bottom() - vec2(10., 4.)),
                    hist, 1., col
                );
            } else {
                put(56., "Usage counter unavailable", theme::body(11.), theme::text2(), width - 24.);
            }
            let tip = format!(
                "Open {}. The history shows system usage. Temperatures show the highest reading in each group.",
                page.label()
            );
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked() {
                selected = Some(page);
            }
        }
    });
    selected
}
