//! Desktop topology and launch preferences share the same read-only inventory
//! as --displays. Only the host may request a move of the current viewport.
use super::{theme, widgets};
use eframe::egui::{
    self, Align, Align2, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use hogwatch_engine::clock::Instant;
use hogwatch_engine::displays::{
    Destination, Display, Inventory, Panel, Plan, Position, Preferences, Rule,
};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[cfg(test)]
mod tests;

// Include every placement and panel type at the desktop's normal row height.
// egui still constrains the popup when the viewport has less space.
const MENU_HEIGHT: f32 = 300.;

#[derive(Debug, Default)]
pub(super) struct DisplayView {
    inventory: Option<Inventory>,
    selected: Option<u32>,
    capture: bool,
    placement_tab: bool,
    inflight: Option<Receiver<Inventory>>,
    refreshed: Option<Instant>,
}

impl DisplayView {
    pub fn capture(inventory: Inventory) -> Self {
        Self {
            inventory: Some(inventory),
            capture: true,
            ..Default::default()
        }
    }

    fn poll(&mut self, ctx: &egui::Context, force: bool) {
        if self.capture {
            return;
        }
        if let Some(rx) = self.inflight.as_ref() {
            match rx.try_recv() {
                Ok(snapshot) => {
                    self.inventory = Some(snapshot);
                    self.inflight = None;
                    self.refreshed = Some(Instant::now());
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.inflight = None;
                    self.unavailable();
                }
            }
        }
        let period = Duration::from_secs(5);
        if force || self.refreshed.is_none_or(|last| last.elapsed() >= period) {
            #[cfg(target_arch = "wasm32")]
            {
                self.inventory = Some(Inventory::probe());
                self.refreshed = Some(Instant::now());
            }
            #[cfg(not(target_arch = "wasm32"))]
            self.start(ctx);
        }
        ctx.request_repaint_after(period);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::sync_channel(1);
        let wake = ctx.clone();
        let task = std::thread::Builder::new()
            .name("displays".into())
            .spawn(move || {
                let data = Inventory::probe();
                if tx.send(data).is_ok() {
                    wake.request_repaint();
                }
            });
        if task.is_ok() {
            self.inflight = Some(rx);
        } else {
            self.unavailable();
        }
    }

    fn unavailable(&mut self) {
        self.refreshed = Some(Instant::now());
        self.inventory = Some(Inventory {
            note: Some("The display reader stopped. Use Refresh to try again.".into()),
            ..Default::default()
        });
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        prefs: &mut Preferences,
        room: bool,
        size: [f32; 2],
    ) -> Option<Plan> {
        self.poll(ui.ctx(), false);
        let mut refresh = false;
        let mut move_to = None;
        let Some(data) = self.inventory.as_ref() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading display information…");
            });
            return None;
        };
        let active = data.displays.iter().filter(|d| d.active).count();
        let placeable = data.displays.iter().any(Display::can_place);
        let compact = placeable && ui.available_height() < 555.;
        let small = ui.available_width() < 790.;
        ui.horizontal(|ui| {
            if compact {
                ui.selectable_value(&mut self.placement_tab, false, "Display map");
                ui.selectable_value(&mut self.placement_tab, true, "Window placement");
                muted(ui, &format!("{active} active"));
            } else {
                heading(ui, "Display map");
                muted(ui, &format!("{active} active   ·   {}", data.backend));
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if self.capture {
                    muted(ui, "Saved snapshot");
                } else {
                    refresh = ui
                        .add_enabled(self.inflight.is_none(), egui::Button::new("Refresh"))
                        .clicked();
                    if self.inflight.is_some() {
                        ui.spinner();
                    } else if !small || !compact {
                        muted(ui, "Updates every 5 s");
                    }
                }
            });
        });
        if let Some(note) = &data.note {
            muted(ui, note);
        }
        if data.displays.is_empty() {
            ui.add_space(10.);
            surface(ui, |ui| {
                heading(ui, "No displays reported");
                muted(
                    ui,
                    "Monitoring still works. Window placement follows the desktop environment.",
                );
            });
        } else {
            let here = current(ui.ctx(), data);
            let selected = self
                .selected
                .filter(|n| data.get(*n).is_some())
                .or(here)
                .or_else(|| {
                    data.displays
                        .iter()
                        .find(|d| d.primary == Some(true))
                        .map(|d| d.number)
                })
                .unwrap_or(data.displays[0].number);
            let mut next = selected;
            ui.add_space(4.);
            let show_rules = placeable && (!compact || self.placement_tab);
            egui::ScrollArea::vertical()
                .id_salt(("display-panels", compact && self.placement_tab))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !compact || !self.placement_tab {
                        ui.columns(2, |cols| {
                            surface(&mut cols[0], |ui| {
                                if placeable {
                                    map(ui, data, &mut next);
                                }
                                for d in &data.displays {
                                    if row(ui, d, selected == d.number, here == Some(d.number)) {
                                        next = d.number;
                                    }
                                }
                            });
                            if let Some(d) = data.get(selected) {
                                surface(&mut cols[1], |ui| detail(ui, d, prefs));
                            }
                        });
                        ui.add_space(8.);
                    }
                    if show_rules {
                        surface(ui, |ui| {
                            move_to = placements(ui, data, prefs, room, size);
                        });
                    }
                    ui.add_space(6.);
                });
            self.selected = Some(next);
            if next != selected {
                ui.ctx().request_repaint();
            }
        }
        if refresh {
            self.poll(ui.ctx(), true);
        }
        move_to
    }
}

fn surface(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme::card())
        .stroke(Stroke::new(1.0f32, theme::border()))
        .corner_radius(9.)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.;
            contents(ui);
        });
}

fn heading(ui: &mut Ui, label: &str) {
    ui.label(
        RichText::new(label)
            .font(theme::semibold(16.))
            .color(theme::text()),
    );
}
fn muted(ui: &mut Ui, label: &str) {
    ui.label(
        RichText::new(label)
            .font(theme::body(12.5))
            .color(theme::text2()),
    );
}

fn current(ctx: &egui::Context, data: &Inventory) -> Option<u32> {
    let rect = ctx.input(|i| i.viewport().outer_rect.map(|r| r * i.pixels_per_point()))?;
    data.displays
        .iter()
        .filter_map(|d| {
            let a = d.bounds?;
            let r = Rect::from_min_size(
                pos2(a.x as f32, a.y as f32),
                vec2(a.width as f32, a.height as f32),
            );
            let area = r.intersect(rect);
            area.is_positive().then(|| (d.number, area.area()))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(number, _)| number)
}

/// Project the entire virtual desktop at one scale. Never assume that the
/// primary monitor is the leftmost device or that both have a common top.
fn projected(data: &Inventory, view: Rect) -> Vec<(u32, Rect)> {
    let mut screens = Vec::new();
    let mut desktop = Rect::NOTHING;
    for d in data.displays.iter().filter(|d| d.can_place()) {
        let Some(a) = d.bounds else { continue };
        let r = Rect::from_min_size(
            pos2(a.x as f32, a.y as f32),
            vec2(a.width as f32, a.height as f32),
        );
        if !r.is_positive() || screens.iter().any(|(_, area)| *area == r) {
            continue;
        }
        desktop = desktop.union(r);
        screens.push((d.number, r));
    }
    if !desktop.is_positive() {
        return vec![];
    }
    let scale = (view.width() / desktop.width()).min(view.height() / desktop.height());
    for (_, r) in &mut screens {
        *r = Rect::from_min_size(
            view.center() + (r.min - desktop.center()) * scale,
            r.size() * scale,
        );
    }
    screens
}

fn map(ui: &mut Ui, data: &Inventory, selected: &mut u32) {
    let h = (ui.available_width() * 0.39).clamp(145., 330.);
    let (overview, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let p = ui.painter_at(overview);
    p.rect_filled(overview, 6., theme::panel());
    for (number, r) in projected(data, overview.shrink(8.)) {
        let Some(d) = data.get(number) else { continue };
        let hit = ui
            .interact(r, ui.make_persistent_id(("screen", number)), Sense::click())
            .on_hover_text(d.label())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if hit.clicked() {
            *selected = number;
        }
        let active = number == *selected;
        let color = if active {
            theme::cpu()
        } else if hit.hovered() {
            theme::text2()
        } else {
            theme::border()
        };
        let rect = r.shrink(3f32.min(r.width() / 8.).min(r.height() / 8.));
        p.rect(
            rect,
            5.,
            if active {
                theme::row_sel()
            } else {
                theme::card_hi()
            },
            Stroke::new(if active { 2.0f32 } else { 1.0f32 }, color),
            StrokeKind::Inside,
        );
        let captions = rect.width() >= 118. && rect.height() >= 76.;
        let center = rect.center();
        if rect.width() >= 22. && rect.height() > 20. {
            let font_size = if captions {
                23.
            } else {
                (rect.height() * 0.6).min(19.)
            };
            let shift = if captions { 12. } else { 0. };
            p.text(
                center - vec2(0., shift),
                Align2::CENTER_CENTER,
                number.to_string(),
                theme::semibold(font_size),
                if active { theme::cpu() } else { theme::text() },
            );
            if captions {
                widgets::text_elided(
                    &p,
                    center + vec2(0., 13.),
                    Align2::CENTER_CENTER,
                    &d.name,
                    theme::semibold(12.5),
                    theme::text(),
                    rect.width() - 12.,
                );
            }
        }
        if d.primary == Some(true) && rect.width() > 36. {
            p.hline(
                rect.center().x - 13. ..=rect.center().x + 13.,
                rect.bottom() - 5.,
                Stroke::new(2.5f32, theme::gpu()),
            );
        }
    }
}

fn resolution([w, h]: [u32; 2]) -> String {
    format!("{w} × {h}")
}
fn hz(v: f64) -> String {
    format!("{v} Hz")
}

fn row(ui: &mut Ui, d: &Display, selected: bool, here: bool) -> bool {
    let (rect, hit) = ui.allocate_exact_size(vec2(ui.available_width(), 54.), Sense::click());
    let p = ui.painter_at(rect);
    let bg = if selected {
        theme::row_sel()
    } else if hit.hovered() {
        theme::row_hover()
    } else {
        theme::card()
    };
    p.rect_filled(rect, 6., bg);
    if selected {
        p.rect_filled(
            Rect::from_min_size(rect.min + vec2(0., 9.), vec2(3., 36.)),
            2.,
            theme::cpu(),
        );
    }
    let right = rect.right() - 10.;
    let left = rect.left() + 12.;
    let top = rect.top() + 16.;
    let sub = rect.top() + 37.;
    let a = if d.primary == Some(true) {
        "Primary"
    } else if d.active {
        "Active"
    } else {
        "Connected"
    };
    let status = if here {
        format!("{a}  ·  Here")
    } else {
        a.to_owned()
    };
    let status_color = if d.primary == Some(true) {
        theme::gpu()
    } else {
        theme::text2()
    };
    let badge = p.text(
        pos2(right, top),
        Align2::RIGHT_CENTER,
        status,
        theme::semibold(12.),
        status_color,
    );
    widgets::text_elided(
        &p,
        pos2(left, top),
        Align2::LEFT_CENTER,
        &d.label(),
        theme::semibold(14.),
        theme::text(),
        (badge.left() - left - 8.).max(1.),
    );
    let signal = d
        .signal
        .or_else(|| d.bounds.map(|b| [b.width, b.height]))
        .map(resolution);
    let detail = signal
        .into_iter()
        .chain(d.connection.iter().cloned())
        .collect::<Vec<_>>()
        .join("   ·   ");
    let label = d
        .refresh_hz
        .map(hz)
        .unwrap_or_else(|| "Rate unavailable".into());
    let rate = p.text(
        pos2(right, sub),
        Align2::RIGHT_CENTER,
        label,
        theme::semibold(13.),
        if d.has_faster_mode() {
            theme::warn()
        } else {
            theme::text()
        },
    );
    widgets::text_elided(
        &p,
        pos2(left, sub),
        Align2::LEFT_CENTER,
        &detail,
        theme::body(12.5),
        theme::text2(),
        (rate.left() - left - 8.).max(1.),
    );
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn detail(ui: &mut Ui, d: &Display, prefs: &mut Preferences) {
    let narrow = ui.available_width() < 410.;
    heading(ui, &d.name);
    let maker = d.manufacturer.as_deref().unwrap_or("Unknown manufacturer");
    let model = match (&d.manufacturer_id, &d.product_code) {
        (Some(id), Some(code)) => format!("   ·   {id}{code}"),
        _ => String::new(),
    };
    let connection = d.connection.as_deref().unwrap_or("Connection unavailable");
    muted(ui, &format!("{maker}{model}   ·   {connection}"));
    ui.separator();
    let rate = d
        .refresh_hz
        .map(hz)
        .unwrap_or_else(|| "Rate unavailable".into());
    ui.horizontal_wrapped(|ui| {
        let label = d
            .signal
            .map(resolution)
            .unwrap_or_else(|| "Signal unavailable".into());
        ui.label(
            RichText::new(label)
                .font(theme::semibold(20.))
                .color(theme::text()),
        );
        ui.add_space(6.);
        ui.label(
            RichText::new(rate)
                .font(theme::semibold(20.))
                .color(if d.has_faster_mode() {
                    theme::warn()
                } else {
                    theme::cpu()
                }),
        );
    });
    let mut fields = Vec::new();
    if !d.available_hz.is_empty() {
        let mut rates = d
            .available_hz
            .iter()
            .take(14)
            .map(f64::to_string)
            .collect::<Vec<_>>()
            .join(if narrow { " " } else { "  " });
        if d.available_hz.len() > 14 {
            rates.push_str("  …");
        }
        fields.push(("Modes (Hz)", rates));
    }
    fields.push(("Color", d.color_description()));
    if let Some(status) = d.hdr_label() {
        fields.push(("HDR", status.to_owned()));
    }
    if let Some(b) = d.bounds {
        let mut desktop = format!("{}×{}", b.width, b.height);
        if let Some(p) = d.scale_percent {
            desktop.push_str(&format!(" · {p}%"));
        }
        if let Some(rot) = d.rotation_degrees {
            desktop.push_str(&format!(" · {rot}°"));
        }
        fields.push(("Desktop", desktop));
        fields.push(("Origin", format!("({}, {})", b.x, b.y)));
        if let Some(a) = d.work_area {
            fields.push(("Work area", resolution([a.width, a.height])));
        }
    }
    if let Some(size) = d.preferred {
        fields.push(("Preferred", resolution(size)));
    }
    if let (Some([x, y]), Some(diag)) = (d.physical_mm, d.diagonal_inches()) {
        let mut size = format!("{diag:.1} in · {x}×{y} mm");
        if let Some([w, h]) = d.preferred
            && !narrow
            && diag > 0.
        {
            size.push_str(&format!(" · {:.0} ppi", (w as f32).hypot(h as f32) / diag));
        }
        fields.push(("Panel size", size));
    }
    let allowed = (ui.available_width() - if narrow { 105. } else { 126. }).max(140.);
    egui::Grid::new("display-details")
        .spacing(if narrow { [9., 3.] } else { [14., 7.] })
        .min_row_height(if narrow { 17. } else { 23. })
        .min_col_width(if narrow { 79. } else { 91. })
        .max_col_width(allowed)
        .num_columns(2)
        .show(ui, |ui| {
            for (key, value) in fields {
                muted(ui, key);
                ui.label(
                    RichText::new(value)
                        .font(theme::body(13.))
                        .color(theme::text()),
                );
                ui.end_row();
            }
            muted(ui, "Panel type");
            ui.horizontal_wrapped(|ui| {
                let mut choice = prefs.panel(d);
                let prior = choice;
                let auto = d.panel.map_or("Unreported", Panel::label);
                if d.model_key().is_some() {
                    egui::ComboBox::from_id_salt(("panel-type", d.number))
                        .height(MENU_HEIGHT)
                        .width(if narrow { 100. } else { 125. })
                        .selected_text(choice.map_or(auto, Panel::label))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut choice, None, format!("Auto · {auto}"));
                            for panel in Panel::ALL {
                                ui.selectable_value(&mut choice, Some(panel), panel.label());
                            }
                        });
                    if prior != choice {
                        prefs.set_panel(d, choice);
                    }
                    let source = if choice.is_some() {
                        "Local setting"
                    } else {
                        d.panel_source.as_deref().unwrap_or("Optional local label")
                    };
                    let compact = match source {
                        "Samsung model specification" => "Model spec",
                        "Optional local label" => "Set locally",
                        other => other,
                    };
                    ui.label(
                        RichText::new(if narrow { compact } else { source })
                            .font(theme::body(12.5))
                            .color(theme::text2()),
                    )
                    .on_hover_text(source);
                } else {
                    muted(ui, auto);
                }
            });
            ui.end_row();
        });
    if d.has_faster_mode()
        && let Some(&max) = d.available_hz.last()
    {
        ui.label(
            RichText::new(format!("Up to {} offered at this resolution.", hz(max)))
                .color(theme::warn())
                .font(theme::semibold(12.5)),
        );
    }
}

fn placements(
    ui: &mut Ui,
    data: &Inventory,
    prefs: &mut Preferences,
    room: bool,
    size: [f32; 2],
) -> Option<Plan> {
    let mut move_to = None;
    heading(ui, "Window placement");
    muted(
        ui,
        "Automatic uses the primary display for the dashboard and the largest other screen for the room.",
    );
    ui.add_space(2.);
    for is_room in [false, true] {
        let rule = if is_room {
            &mut prefs.room
        } else {
            &mut prefs.dashboard
        };
        ui.push_id(is_room, |ui| {
            if let Some(p) = rule_row(ui, data, rule, is_room, room == is_room, size) {
                move_to = Some(p);
            }
        });
    }
    muted(
        ui,
        "Apply saves both placements. Move now previews this window.",
    );
    move_to
}

fn rule_row(
    ui: &mut Ui,
    data: &Inventory,
    rule: &mut Rule,
    room: bool,
    can_move: bool,
    size: [f32; 2],
) -> Option<Plan> {
    let mut action = None;
    let label = if room { "Situation Room" } else { "Dashboard" };
    ui.horizontal_wrapped(|ui| {
        ui.set_min_height(29.);
        ui.allocate_ui_with_layout(
            vec2(116., 25.),
            egui::Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(116.);
                ui.label(
                    RichText::new(label)
                        .font(theme::semibold(13.))
                        .color(theme::text()),
                );
            },
        );
        let choice = match &rule.monitor {
            Destination::Screen { .. } => data
                .plan(rule, room, size)
                .filter(|p| !p.fallback)
                .map(|p| format!("Display {}", p.display))
                .unwrap_or_else(|| "Offline".into()),
            other => other.label(),
        };
        egui::ComboBox::from_id_salt("destination")
            .height(MENU_HEIGHT)
            .width(136.)
            .selected_text(choice)
            .show_ui(ui, |ui| {
                for m in [
                    Destination::Auto,
                    Destination::Primary,
                    Destination::Secondary,
                    Destination::Largest,
                ] {
                    ui.selectable_value(&mut rule.monitor, m.clone(), m.label());
                }
                ui.separator();
                for d in data.displays.iter().filter(|d| d.can_place()) {
                    ui.selectable_value(&mut rule.monitor, Destination::for_display(d), d.label());
                }
            });
        egui::ComboBox::from_id_salt("place")
            .height(MENU_HEIGHT)
            .width(117.)
            .selected_text(rule.position.label())
            .show_ui(ui, |ui| {
                for p in Position::ALL {
                    ui.selectable_value(&mut rule.position, p, p.label());
                }
            });
        if let Some(p) = data.plan(rule, room, size) {
            let result = format!(
                "#{}   ·   {} × {}",
                p.display, p.outer.width, p.outer.height
            );
            ui.add_sized(
                [134., 24.],
                egui::Label::new(
                    RichText::new(result)
                        .font(theme::body(12.5))
                        .color(theme::text2()),
                ),
            );
            if can_move && ui.button("Move now").clicked() {
                action = Some(p);
            }
            if p.fallback {
                warning(ui, "Display offline. Using automatic placement.");
            }
            if p.expanded {
                warning(ui, "Half too small at this scale. Using the work area.");
            }
        }
    });
    action
}

fn warning(ui: &mut Ui, message: &str) {
    ui.label(
        RichText::new(message)
            .color(theme::warn())
            .font(theme::body(12.5)),
    );
}
