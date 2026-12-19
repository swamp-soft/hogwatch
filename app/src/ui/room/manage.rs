//! The unlocked menu opens one short-lived management session. Exiting it
//! always re-locks. No destructive action is dispatched by this view.
use super::controls::Controller;
use super::{Frame, KillPlan, Layout, Monitor, Tile, label, theme, widgets};
use eframe::egui::{self, Align, Align2, Id, RichText, ScrollArea, Sense, Ui, pos2, vec2};
use hogwatch_engine::fmt;
use hogwatch_engine::kill::{can_kill, cannot_kill_reason, kill_plan_proc};
use hogwatch_engine::sensors::{Channel, Group as Probe};

#[derive(Debug)]
pub(in crate::ui) enum Management {
    Processes { group: usize, members: Vec<usize> },
    Fans(Box<Cooling>),
}

pub(in crate::ui) enum Outcome {
    Stay,
    Cancel,
    Confirm(KillPlan),
    Saved,
    Opened(String),
}

#[derive(Debug)]
pub(in crate::ui) struct Cooling {
    draft: Layout,
    controllers: Vec<Controller>,
    selected: Option<(usize, Option<String>)>,
    show_controls: bool,
    error: Option<String>,
}

impl Management {
    pub fn fans(layout: &Layout) -> Self {
        Self::Fans(Box::new(Cooling {
            draft: layout.clone(),
            controllers: Controller::installed(),
            show_controls: false,
            selected: None,
            error: None,
        }))
    }

    /// Read-only QA preview. All actions are disabled or discarded by the
    /// harness. Never unlock a live session from a command line option.
    pub fn preview(panel: super::super::qa::RoomPanel, f: &Frame, layout: &Layout) -> Option<Self> {
        use super::super::qa::RoomPanel;
        if panel == RoomPanel::Processes {
            let (i, _) = f
                .groups
                .iter()
                .enumerate()
                .max_by_key(|(_, g)| g.members.len())?;
            return Some(Self::processes(f, i));
        }
        let mut popup = Self::fans(layout);
        if let Self::Fans(fans) = &mut popup {
            fans.show_controls = panel == RoomPanel::Controls;
        }
        Some(popup)
    }

    /// The owner holds the corresponding frame unchanged for the whole picker.
    pub fn processes(f: &Frame, group: usize) -> Self {
        let mut members = f.groups[group].members.clone();
        members.sort_unstable_by(|&i, &j| {
            let (a, b) = (&f.procs[i], &f.procs[j]);
            b.cpu.total_cmp(&a.cpu).then(a.pid.cmp(&b.pid))
        });
        Self::Processes { group, members }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        f: &Frame,
        monitor: &Monitor,
        layout: &mut Layout,
        paused: bool,
        preview: bool,
    ) -> Outcome {
        let ctx = &ui.ctx().clone();
        let screen = ctx.content_rect();
        let height = (screen.height() - 235.).clamp(180., 520.);
        let resp = egui::Modal::new(Id::unique("room-management"))
            .frame(
                egui::Frame::new()
                    .fill(theme::card())
                    .inner_margin(20)
                    .corner_radius(12)
                    .stroke(egui::Stroke::new(1.0f32, theme::border())),
            )
            .show(ui, |ui| {
                ui.set_width((screen.width() - 100.).clamp(560., 780.));
                ui.spacing_mut().item_spacing.y = 7.;
                match self {
                    Self::Processes { group, members } => processes(ui, f, *group, members, height),
                    Self::Fans(fans) => fans.show(ui, monitor, layout, height, paused, preview),
                }
            });
        if resp.should_close() {
            Outcome::Cancel
        } else {
            resp.inner
        }
    }
}

fn processes(ui: &mut Ui, f: &Frame, group: usize, members: &[usize], height: f32) -> Outcome {
    let mut out = Outcome::Stay;
    let g = &f.groups[group];
    ui.label(
        RichText::new(format!(
            "Processes    /    {}    ·    {:06x}",
            label(g),
            g.key & 0xffffff
        ))
        .font(theme::semibold(18.))
        .color(theme::text()),
    );
    ui.label(if hogwatch_engine::WINDOWS {
        "Frozen snapshot. Choose an exact PID to review. Ending a process requires a second confirmation."
    } else {
        "Frozen snapshot. Process management is read-only on this platform."
    });
    ui.separator();
    let spacing = ui.spacing().item_spacing.y;
    let row = 43.;
    let stride = row + spacing;
    ScrollArea::vertical()
        .id_salt(("room-members", g.key))
        .max_height(((height + spacing) / stride).floor() * stride - spacing)
        .auto_shrink([false, true])
        .show_rows(ui, row, members.len(), |ui, range| {
            for &idx in &members[range] {
                let proc = &f.procs[idx];
                ui.push_id((proc.pid, proc.create_time), |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(row);
                        let width = (ui.available_width() - 167.).max(170.);
                        let (r, _) = ui.allocate_exact_size(vec2(width, row), Sense::hover());
                        let p = ui.painter_at(r);
                        widgets::text_elided(
                            &p,
                            pos2(r.left(), r.center().y - 9.),
                            Align2::LEFT_CENTER,
                            &format!("{}    ·    PID {}", proc.image, proc.pid),
                            theme::semibold(14.),
                            theme::text(),
                            width,
                        );
                        let allowed = can_kill(proc);
                        let detail = if allowed {
                            format!(
                                "{}   ·   {:.2} cores   ·   {}",
                                fmt::proc_kind_label(proc),
                                proc.cpu,
                                fmt::bytes(proc.mem)
                            )
                        } else {
                            cannot_kill_reason(proc).into()
                        };
                        widgets::text_elided(
                            &p,
                            pos2(r.left(), r.center().y + 10.),
                            Align2::LEFT_CENTER,
                            &detail,
                            theme::body(12.),
                            theme::text2(),
                            width,
                        );
                        for (tree, title) in [(false, "End PID…"), (true, "End tree…")] {
                            if ui
                                .add_enabled(allowed, egui::Button::new(title))
                                .on_disabled_hover_text(cannot_kill_reason(proc))
                                .clicked()
                            {
                                out = Outcome::Confirm(kill_plan_proc(f, idx, tree));
                            }
                        }
                    });
                });
            }
        });
    ui.separator();
    if ui.button("Close and lock").clicked() {
        return Outcome::Cancel;
    }
    out
}

impl Cooling {
    fn show(
        &mut self,
        ui: &mut Ui,
        monitor: &Monitor,
        layout: &mut Layout,
        height: f32,
        paused: bool,
        preview: bool,
    ) -> Outcome {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Fan management")
                    .font(theme::semibold(18.))
                    .color(theme::text()),
            );
            if paused {
                ui.colored_label(theme::warn(), "PAUSED");
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if self.selected.is_none() {
                    ui.selectable_value(&mut self.show_controls, true, "Cooling controls");
                    ui.selectable_value(&mut self.show_controls, false, "RPM alerts");
                }
            });
        });
        ui.separator();
        if let Some(message) = &self.error {
            ui.colored_label(theme::warn(), message);
        }
        if self.show_controls {
            return self.controls(ui, height, preview);
        }

        ui.label("Warn after 3 readings below a minimum. Leave alerts off for fans designed to stop at idle.");
        let fans = monitor
            .dashboard
            .rows()
            .filter(|c| c.reading.group == Probe::Fan);
        let mut found = 0;
        let mut watched = 0;
        ScrollArea::vertical()
            .id_salt("fan-alerts")
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for c in fans {
                    found += 1;
                    ui.push_id(&c.reading.id, |ui| self.row(ui, c));
                    if self.draft.fan_minimum(&c.reading).is_some() {
                        watched += 1;
                    }
                }
                if found == 0 {
                    ui.add_space(12.);
                    ui.strong("No fan speeds available");
                    if let Some(reason) =
                        Tile::Sensor(Probe::Fan).reason(&Frame::default(), monitor)
                    {
                        ui.label(reason);
                    }
                }
            });
        ui.separator();
        let count = self.draft.fan_count();
        ui.horizontal(|ui| {
            ui.label(format!(
                "{found} detected    ·    {watched} monitored    ·    {} offline",
                count - watched
            ));
            if count > 0 && ui.small_button("Clear all").clicked() {
                self.draft.clear_fan_minima();
            }
        });
        let mut out = Outcome::Stay;
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                out = Outcome::Cancel;
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(!preview, egui::Button::new("Save alerts and lock"))
                    .clicked()
                {
                    match self.draft.save_edits(layout) {
                        Ok(()) => {
                            *layout = self.draft.clone();
                            out = Outcome::Saved;
                        }
                        Err(e) => self.error = Some(format!("Could not save alerts. {e}")),
                    }
                }
                ui.weak("Alerts only. Fan speeds stay unchanged.");
            });
        });
        out
    }

    fn row(&mut self, ui: &mut Ui, c: &Channel) {
        let s = &c.reading;
        let mut minimum = self.draft.fan_minimum(s).unwrap_or(0);
        let mut active = minimum != 0;
        ui.horizontal(|ui| {
            let width = ui.available_width();
            let (r, resp) = ui.allocate_exact_size(vec2(width - 202., 52.), Sense::hover());
            resp.on_hover_text(format!("{}   ·   {}", s.name, s.source));
            let p = ui.painter_at(r);
            let color = if self.draft.warning(c) {
                theme::warn()
            } else {
                theme::vram()
            };
            let cy = r.center().y;
            let trend = if r.width() > 465. { 108. } else { 0. };
            let end = r.right() - trend - 8.;
            widgets::text_elided(
                &p,
                pos2(r.left(), cy - 10.),
                Align2::LEFT_CENTER,
                self.draft.name(s),
                theme::semibold(14.),
                theme::text(),
                end - r.left() - 113.,
            );
            p.text(
                pos2(end, cy - 10.),
                Align2::RIGHT_CENTER,
                s.group.format(s.value),
                theme::mono(14.),
                color,
            );
            let stat = format!(
                "Min {:.0}    ·    Avg {:.0}    ·    Max {:.0} rpm",
                c.min,
                c.average(),
                c.max
            );
            widgets::text_elided(
                &p,
                pos2(r.left(), cy + 11.),
                Align2::LEFT_CENTER,
                &stat,
                theme::body(12.),
                theme::text2(),
                end - r.left(),
            );
            if trend > 0. {
                let chart =
                    egui::Rect::from_min_size(pos2(end + 12., cy - 13.), vec2(trend - 14., 26.));
                widgets::sparkline(&p, chart, &c.history, c.max.max(1.) * 1.08, color);
            }
            if ui.checkbox(&mut active, "Below").changed() {
                minimum = if active { 300 } else { 0 };
            }
            ui.add_enabled(
                active,
                egui::DragValue::new(&mut minimum)
                    .speed(10.)
                    .range(0..=Layout::MAX_RPM)
                    .suffix(" rpm"),
            );
        });
        if minimum != self.draft.fan_minimum(s).unwrap_or(0) {
            self.draft.set_fan_minimum(s, minimum);
        }
    }

    fn controls(&mut self, ui: &mut Ui, height: f32, preview: bool) -> Outcome {
        if let Some((i, profile)) = &self.selected {
            let app = &self.controllers[*i];
            let title = match profile {
                Some(name) => format!("Request {name} in {}?", app.name),
                None => format!("Open {}?", app.name),
            };
            ui.strong(title);
            ui.label(app.program.display().to_string());
            ui.colored_label(theme::warn(),
                "The controller may immediately apply saved fan and pump settings. Check the active profile there. Avoid running two controllers for the same fan.");
            ui.label("Hogwatch cannot verify or undo changes in another application. Unsaved alert edits will be discarded.");
            let mut out = Outcome::Stay;
            let mut back = false;
            ui.horizontal(|ui| {
                back = ui.button("Back").clicked();
                let label = if profile.is_some() {
                    "Request profile"
                } else {
                    "Open controller"
                };
                if ui.add_enabled(!preview, egui::Button::new(label)).clicked() {
                    match app.launch(profile.as_deref()) {
                        Ok(()) => {
                            out = Outcome::Opened(format!(
                                "Request sent to {}. Check the controller for status.",
                                app.name
                            ))
                        }
                        Err(e) => self.error = Some(format!("Could not open {}. {e}", app.name)),
                    }
                }
            });
            if back {
                self.selected = None;
                self.error = None;
            }
            return out;
        }
        ui.label(
            "RPM sensors report speed. Use a supported controller to change cooling settings.",
        );
        ScrollArea::vertical().id_salt("controllers").max_height(height)
            .auto_shrink([false,true]).show(ui,|ui| {
                if self.controllers.is_empty() {
                    ui.strong("No supported cooling controller found in the standard install folders.");
                    ui.label(if hogwatch_engine::WINDOWS {
                        "Use firmware controls or a supported app such as Fan Control, Argus Monitor or AMD Software."
                    } else {
                        "Use firmware controls or the CoolerControl desktop app."
                    });
                }
                for (i,app) in self.controllers.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.button(format!("Open {}…",app.name)).clicked() {
                            self.selected = Some((i,None));
                        }
                        ui.weak(app.program.display().to_string());
                    });
                    if !app.profiles.is_empty() {
                        ui.strong("Saved Fan Control profiles");
                        for name in &app.profiles {
                            if ui.button(format!("{name}…")).clicked() {
                                self.selected = Some((i,Some(name.clone())));
                            }
                        }
                    }
                }
            });
        ui.separator();
        if ui.button("Close and lock").clicked() {
            Outcome::Cancel
        } else {
            Outcome::Stay
        }
    }
}
