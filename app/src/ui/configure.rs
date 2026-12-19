//! Preferences are edited on a separate surface so keyboard input can never
//! reach the process table or a termination action behind it.
use super::{displays::DisplayView, theme};
use eframe::egui::{self, Align, Layout as Flow, Margin, RichText, Stroke, Ui, vec2};
use hogwatch_engine::dashboard::{Layout, Panel, Start, Tile};
use hogwatch_engine::displays::{Inventory, Plan};
use hogwatch_engine::model::Frame;
use hogwatch_engine::sensors::{Channel, Group, Monitor};

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum Page {
    Tiles,
    Names,
    Room,
    Displays,
}

#[derive(Debug)]
pub(super) struct Editor {
    pub layout: Layout,
    pub compact: bool,
    page: Page,
    screens: DisplayView,
    edits: std::collections::HashMap<(String, String), String>,
    error: Option<String>,
}

pub(super) enum Outcome {
    Editing,
    Apply,
    Place(Plan),
    Cancel,
}

impl Editor {
    pub fn editing_sensors(&self) -> bool {
        matches!(self.page, Page::Tiles | Page::Names)
    }

    pub fn new(layout: &Layout, compact: bool) -> Self {
        Self {
            layout: layout.clone(),
            compact,
            page: Page::Tiles,
            screens: DisplayView::default(),
            edits: Default::default(),
            error: None,
        }
    }

    pub fn save(&mut self, original: &Layout) -> bool {
        match self.layout.save_edits(original) {
            Ok(()) => true,
            Err(e) => {
                self.error = Some(format!("Could not save layout. {e}"));
                false
            }
        }
    }

    pub fn displays(&mut self, capture: Option<Inventory>) {
        self.page = Page::Displays;
        if let Some(data) = capture {
            self.screens = DisplayView::capture(data);
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        f: &Frame,
        monitor: &Monitor,
        paused: bool,
        room: bool,
        size: [f32; 2],
    ) -> Outcome {
        let mut outcome = Outcome::Editing;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::bg()).inner_margin(Margin::symmetric(18, 12))).show(ui, |ui| {
            let wide = ui.available_width() >= 880.;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Configure dashboard").font(theme::semibold(19.)).color(theme::text()));
                ui.with_layout(Flow::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::selectable(true, "Apply changes")).clicked() {
                        outcome = Outcome::Apply;
                    }
                    if ui.button("Cancel").on_hover_text("Discard edits (Esc)").clicked() {
                        outcome = Outcome::Cancel;
                    }
                });
            });
            if let Some(error) = &self.error {
                ui.colored_label(theme::crit(), error);
            }
            ui.add_space(6.);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.page, Page::Tiles, "Overview tiles");
                ui.selectable_value(&mut self.page, Page::Names, "Channels & names");
                ui.selectable_value(&mut self.page, Page::Room, "Situation Room");
                ui.selectable_value(&mut self.page, Page::Displays, "Displays").on_hover_text("Monitor details and window placement (F3)");
                if !wide || self.page == Page::Displays {
                    return;
                }
                ui.with_layout(Flow::right_to_left(Align::Center), |ui| {
                    let status = if paused { "Paused" } else { monitor.status() };
                    ui.label(RichText::new(format!("{status}   ·   {} readings", monitor.dashboard.count(None))).color(theme::text2()).size(12.));
                });
            });
            ui.add_space(6.);
            ui.separator();
            if self.page == Page::Displays {
                if let Some(plan) = self.screens.show(ui, &mut self.layout.displays, room, size) {
                    outcome = Outcome::Place(plan);
                }
                return;
            }
            if self.page == Page::Room {
                self.room_settings(ui, f, monitor);
                return;
            }
            self.options(ui,wide);
            ui.add_space(5.);
            let frame = egui::Frame::new().fill(theme::card()).stroke(Stroke::new(1.0f32, theme::border())).corner_radius(8.).inner_margin(Margin::symmetric(10, 6));
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().auto_shrink([false, true]).id_salt(("configure", self.page)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.;
                    if self.page == Page::Names {
                        if monitor.dashboard.count(None) == 0 {
                            ui.label("No live channels to name. See Overview tiles for availability.");
                        }
                        for c in monitor.dashboard.rows() {
                            ui.push_id((&c.reading.id, &c.reading.name), |ui| self.channel(ui, c));
                        }
                    } else {
                        for tile in Tile::all() {
                            ui.push_id(tile, |ui| self.tile(ui, tile, f, monitor, paused));
                        }
                    }
                });
            });
        });
        outcome
    }

    fn options(&mut self, ui: &mut Ui, wide: bool) {
        if self.page == Page::Names {
            ui.label(RichText::new("Pin one reading per tile. A blank label restores the original name. Names stay local.").color(theme::text2()).size(12.5));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Reset names & pins").clicked() {
                    self.layout.reset_names();
                    self.edits.clear();
                }
                if !self.layout.needs_sensors() {
                    ui.label("Enable a sensor tile to show it on the dashboard.");
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Show").color(theme::text2()));
                for (title, resources, sensors) in [
                    ("All available", true, true),
                    ("Processes only", true, false),
                    ("Hardware only", false, true),
                ] {
                    if ui.button(title).clicked() {
                        self.layout.preset(resources, sensors);
                    }
                }
                ui.add_space(8.);
                ui.checkbox(&mut self.compact, "Compact cards");
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Open on").color(theme::text2()));
                for start in Start::ALL {
                    ui.selectable_value(&mut self.layout.start, start, start.label());
                }
                if wide {
                    ui.add_space(10.);
                    ui.label(
                        RichText::new("Situation Room opens on desktop only.")
                            .color(theme::text3())
                            .size(12.),
                    );
                }
            });
            ui.add_space(3.);
            let hint = if self.layout.fan_count() == 0 {
                "Checked tiles appear when data is available. Open Sensors to see all channels."
            } else {
                "Fan alerts keep the sensor reader active. Manage them in the Situation Room."
            };
            ui.label(RichText::new(hint).color(theme::text2()).size(12.5));
        }
    }

    fn room_settings(&mut self, ui: &mut Ui, f: &Frame, m: &Monitor) {
        ui.add_space(5.);
        ui.label(RichText::new("Choose panels for the room. Overview tiles control the resource cards and hardware groups.").color(theme::text2()));
        ui.label("R opens the room. F11 toggles full screen. Unlock management to review processes and fan alerts.");
        ui.add_space(8.);
        egui::ScrollArea::vertical().show(ui, |ui| {
            for panel in Panel::ALL {
                let mut on = self.layout.panel(panel);
                ui.horizontal_wrapped(|ui| {
                    ui.set_min_height(38.);
                    if ui.checkbox(&mut on, RichText::new(panel.title()).font(theme::semibold(14.))).changed() {
                        self.layout.set_panel(panel, on);
                    }
                    let msg = match panel {
                        Panel::Agents => "Activity by agent. Collapses when empty if other workloads are enabled.",
                        Panel::Workloads => "Other process groups competing for CPU and memory.",
                        Panel::Hardware if !self.layout.needs_sensors() => "Enable sensor tiles in Overview to show this panel.",
                        Panel::Hardware if self.layout.sensors(&m.dashboard).is_empty() => "No selected readings yet. Check availability in Overview.",
                        Panel::Hardware => "Temperature, fan and power channels from the enabled groups.",
                        Panel::Cores if f.per_core.is_empty() => "No per-processor counters from the operating system.",
                        Panel::Cores => "Live load on each logical processor.",
                        Panel::Alerts => "Process and sensor warnings. The header always shows the count.",
                    };
                    ui.label(RichText::new(msg).color(theme::text2()).size(13.));
                });
                ui.separator();
            }
            if ui.button("Show all panels").clicked() {
                for panel in Panel::ALL {
                    self.layout.set_panel(panel, true);
                }
            }
            ui.add_space(10.);
            let note = "Room view shows apps and sensor names. It hides command lines, paths and session titles.";
            ui.label(RichText::new(note).color(theme::text2()));
        });
    }

    fn tile(&mut self, ui: &mut Ui, tile: Tile, f: &Frame, monitor: &Monitor, paused: bool) {
        let d = &monitor.dashboard;
        let wide = ui.available_width() > 825.;
        let first = if wide { 218. } else { 167. };
        let mut on = self.layout.enabled(tile);
        let why = tile.reason(f, monitor);
        let mut value = String::new();
        let mut detail = why.unwrap_or_default().to_owned();
        let mut missing_pin = false;
        if why.is_none() {
            let (v, msg) = match tile {
                Tile::Cpu => (
                    format!("{:.1}%", f.cpu * 100.),
                    format!("{} logical processors", f.logical_cpus),
                ),
                Tile::Memory => (
                    hogwatch_engine::fmt::bytes(f.mem.phys_total.saturating_sub(f.mem.phys_avail)),
                    format!(
                        "{} physical memory",
                        hogwatch_engine::fmt::bytes(f.mem.phys_total)
                    ),
                ),
                Tile::Gpu => (format!("{:.0}%", f.gpu.util), f.gpu.adapter_name.clone()),
                Tile::Vram => (
                    hogwatch_engine::fmt::bytes(f.gpu.vram_used),
                    format!(
                        "{} dedicated",
                        hogwatch_engine::fmt::bytes(f.gpu.vram_total)
                    ),
                ),
                Tile::Network => (
                    "Down / up".into(),
                    "Throughput of the physical interfaces. Opens the I/O page (F8).".into(),
                ),
                Tile::Disk => (
                    "Read / write".into(),
                    "Throughput and operations per second of every disk.".into(),
                ),
                Tile::Latency => (
                    "Sends probes".into(),
                    "Round trip and loss to the gateway and DNS resolver. One small probe a second each, only while shown.".into(),
                ),
                Tile::Paging => {
                    let t = f
                        .memory
                        .as_deref()
                        .map(hogwatch_engine::memory::view::paging_tile)
                        .unwrap_or_default();
                    (t.value, t.detail)
                }
                Tile::Sensor(g) => {
                    match self.layout.selected(d, g) {
                        Some(c) => {
                            let count = d.count(Some(g));
                            let primary = if self.layout.pinned(g) {
                                "Pinned"
                            } else if g.is_power() {
                                "Auto"
                            } else if g == Group::Fan && self.layout.warning(c) {
                                "Warning"
                            } else if g == Group::Fan {
                                "Fastest"
                            } else {
                                "Hottest"
                            };
                            (
                                g.format(c.reading.value),
                                format!(
                                    "{primary} of {count}   ·   {}   ·   {}",
                                    self.layout.name(&c.reading),
                                    c.reading.source
                                ),
                            )
                        }
                        None => {
                            missing_pin = true;
                            ("Pin offline".into(), "The pinned channel is absent. Clear the pin to use another reading.".into())
                        }
                    }
                }
            };
            value = v;
            detail = msg;
        }
        if why.is_some() {
            value = if monitor.dashboard.samples == 0
                && !monitor.unavailable
                && matches!(tile, Tile::Sensor(_))
            {
                if paused {
                    detail = "Resume to check this sensor.".into();
                    "Paused"
                } else {
                    "Checking"
                }
            } else {
                "Unavailable"
            }
            .into();
        }
        ui.horizontal(|ui| {
            ui.set_min_height(28.);
            let x = ui.cursor().min.x;
            if ui
                .checkbox(
                    &mut on,
                    RichText::new(tile.title()).font(theme::semibold(13.)),
                )
                .changed()
            {
                self.layout.set(tile, on);
            }
            ui.add_space((x + first - ui.cursor().min.x).max(0.));
            let accent = if missing_pin {
                theme::warn()
            } else if why.is_some() || !on {
                theme::text3()
            } else {
                theme::gpu()
            };
            ui.label(
                RichText::new(value)
                    .color(accent)
                    .font(theme::semibold(12.)),
            );
            ui.add_space((x + first + if wide { 126. } else { 92. } - ui.cursor().min.x).max(0.));
            if let Tile::Sensor(group) = tile
                && self.layout.pinned(group)
                && ui.small_button("Unpin").clicked()
            {
                self.layout.pin(group, None);
            }
            let text = RichText::new(&detail).color(theme::text2()).size(12.5);
            if why.is_some() || missing_pin {
                ui.add(egui::Label::new(text).wrap());
            } else {
                ui.add(egui::Label::new(text).truncate())
                    .on_hover_text(&detail);
            }
        });
        ui.separator();
    }

    fn channel(&mut self, ui: &mut Ui, c: &Channel) {
        let r = &c.reading;
        let mut pinned = self.layout.is_pin(r);
        let alias = self
            .edits
            .entry((r.id.clone(), r.name.clone()))
            .or_insert_with(|| self.layout.alias(r).unwrap_or_default().to_owned());
        let wide = ui.available_width() >= 860.;
        ui.horizontal(|ui| {
            ui.set_min_height(40.);
            let total = ui.available_width();
            if ui
                .checkbox(&mut pinned, "Pin")
                .on_hover_text("Use this channel for its dashboard tile")
                .changed()
            {
                self.layout.pin(r.group, pinned.then_some(r));
                if pinned {
                    self.layout.set(Tile::Sensor(r.group), true);
                }
            }
            let w = if wide { total * 0.32 } else { total * 0.30 };
            ui.allocate_ui_with_layout(
                vec2(total - w - 185., 38.),
                Flow::top_down(Align::Min),
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&r.name).font(theme::semibold(13.)))
                            .truncate(),
                    )
                    .on_hover_text(&r.name);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}   ·   {}",
                                Tile::Sensor(r.group).title(),
                                r.source
                            ))
                            .size(11.5)
                            .color(theme::text2()),
                        )
                        .truncate(),
                    );
                },
            );
            ui.add_sized(
                vec2(92., 24.),
                egui::Label::new(RichText::new(r.group.format(r.value)).font(theme::mono(12.))),
            );
            if ui
                .add(
                    egui::TextEdit::singleline(alias)
                        .align(egui::Align2::LEFT_CENTER)
                        .hint_text("Local name")
                        .char_limit(36)
                        .desired_width(w + 8.),
                )
                .changed()
            {
                self.layout.rename(r, alias);
            }
        });
        ui.separator();
    }
}
