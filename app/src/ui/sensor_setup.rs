//! One coverage notice and one explicit helper action for both desktop views.
use super::theme;
use eframe::egui::{self, Align, Context, Margin, RichText, Stroke};
use hogwatch_engine::dashboard::Tile;
use hogwatch_engine::sensors::setup::{self, GROUPS, Setup};
use hogwatch_engine::sensors::{HelperStatus, Monitor};

pub(super) fn notice(
    ui: &mut egui::Ui,
    gap: &str,
    monitor: &Monitor,
    setup: &mut Setup,
    room: bool,
    paused: bool,
) {
    let ctx = &ui.ctx().clone();
    let panel = if room {
        egui::Panel::bottom("room-hardware-gap")
    } else {
        egui::Panel::top("hardware-gap")
    };
    let scale = if room {
        (ctx.content_rect().width() / 2048.).clamp(1., 2.)
    } else {
        1.
    };
    let inset = (6. * scale) as i8;
    panel
        .exact_size(38. * scale)
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(theme::panel())
                .inner_margin(Margin::symmetric(16, inset)),
        )
        .show(ui, |ui| {
            let status = if paused {
                "Paused"
            } else if setup.pending() {
                "Connecting…"
            } else {
                monitor.dashboard.helper.label()
            };
            ui.horizontal_centered(|ui| {
                ui.label(
                    RichText::new(status)
                        .font(theme::semibold(13. * scale))
                        .color(theme::warn()),
                );
                ui.separator();
                ui.label(
                    RichText::new(format!("{gap} unavailable"))
                        .font(theme::body(13. * scale))
                        .color(theme::text()),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let offline = monitor.dashboard.helper == HelperStatus::Offline
                        && !paused && !setup.pending();
                    let button = if offline {
                        egui::Button::new(
                            RichText::new("Connect helper…   F4")
                                .font(theme::semibold(13. * scale))
                                .color(theme::bg()),
                        ).fill(theme::cpu())
                    } else {
                        egui::Button::new(
                            RichText::new("Sensor setup   F4")
                                .font(theme::semibold(13. * scale))
                                .color(theme::cpu()),
                        )
                    };
                    if ui.add(button)
                        .on_hover_text("Review sensor sources and helper availability. Opening setup never requests administrator access.")
                        .clicked()
                    {
                        setup.open();
                    }
                });
            });
        });
}

/// Return true only for a click on the enabled confirmation. The caller
/// owns the live/QA boundary. No rendering path can start a helper itself.
pub(super) fn dialog(ctx: &Context, monitor: &Monitor, setup: &mut Setup, paused: bool) -> bool {
    let mut approved = false;
    let d = &monitor.dashboard;
    let mut close = false;
    let response = egui::Modal::new(egui::Id::unique("sensor-setup"))
        .frame(
            egui::Frame::new()
                .fill(theme::card())
                .inner_margin(18)
                .corner_radius(10)
                .stroke(Stroke::new(1.0f32, theme::border())),
        )
        .show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 80.).clamp(420., 612.));
            ui.spacing_mut().item_spacing.y = 7.;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Sensor setup")
                        .font(theme::semibold(19.))
                        .color(theme::text()),
                );
                let status = if paused {
                    "Paused"
                } else if d.samples == 0 || monitor.unavailable {
                    monitor.status()
                } else {
                    d.helper.label()
                };
                ui.label(
                    RichText::new(format!("{status}   ·   {} channels", d.count(None)))
                        .color(theme::text2()),
                );
            });
            ui.separator();
            let can_start = setup.can_start(d, paused);
            let offline = d.helper == HelperStatus::Offline;
            let msg = if monitor.unavailable {
                "The sensor provider timed out. Hogwatch will retry."
            } else {
                setup.message(d, paused)
            };
            let height = (ctx.content_rect().height() - 175.).clamp(160., 480.);
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.;
                    if offline {
                        let title = if setup.pending() {
                            "Connecting to the helper…"
                        } else if setup.program().is_none() {
                            "No paired helper in this installation"
                        } else {
                            "Windows sensor helper"
                        };
                        ui.label(
                            RichText::new(title)
                                .font(theme::semibold(14.))
                                .color(theme::cpu()),
                        );
                        ui.label(RichText::new(msg).color(theme::text()));
                        if can_start && let Some(file) = setup.program() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(file.to_string_lossy())
                                        .font(theme::mono(12.))
                                        .color(theme::text2()),
                                )
                                .wrap(),
                            );
                        }
                        ui.separator();
                    }
                    egui::Grid::new("coverage")
                        .num_columns(4)
                        .min_col_width(62.)
                        .spacing([22., 5.])
                        .show(ui, |ui| {
                            for text in ["Group", "Current", "Count", "Source"] {
                                ui.label(
                                    RichText::new(text)
                                        .font(theme::semibold(12.))
                                        .color(theme::text2()),
                                );
                            }
                            ui.end_row();
                            for g in GROUPS {
                                let c = d.representative(g);
                                ui.label(Tile::Sensor(g).title());
                                if let Some(c) = c {
                                    ui.label(
                                        RichText::new(g.format(c.reading.value))
                                            .font(theme::mono(13.))
                                            .color(super::sensors::color(g)),
                                    );
                                } else {
                                    ui.colored_label(theme::text2(), "Unavailable");
                                }
                                ui.label(d.count(Some(g)).to_string());
                                ui.label(c.map_or("—", |v| v.reading.source));
                                ui.end_row();
                            }
                        });
                    ui.add_space(5.);
                    let counts = setup::sources(d)
                        .into_iter()
                        .map(|(s, n)| format!("{s}  {n}"))
                        .collect::<Vec<_>>();
                    if !counts.is_empty() {
                        ui.label(
                            RichText::new(counts.join("    ·    "))
                                .color(theme::text2())
                                .size(12.),
                        );
                    }
                    ui.separator();
                    if !offline {
                        ui.label(RichText::new(msg).color(theme::text()));
                    }
                    if d.samples > 0 {
                        for note in setup::notes(d) {
                            ui.label(RichText::new(note).size(12.).color(theme::text2()));
                        }
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Monitoring only. Fan and power settings stay unchanged.")
                        .size(12.)
                        .color(theme::text2()),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    close = ui.button("Close").clicked();
                    if offline {
                        let mut button = egui::Button::new(
                            RichText::new("Start helper")
                                .font(theme::semibold(13.))
                                .color(if can_start {
                                    theme::bg()
                                } else {
                                    theme::text2()
                                }),
                        );
                        if can_start {
                            button = button.fill(theme::cpu());
                        }
                        approved = ui
                            .add_enabled(can_start, button)
                            .on_hover_text(
                                "Ask Windows to start only the paired helper as administrator.",
                            )
                            .on_disabled_hover_text(msg)
                            .clicked();
                    }
                });
            });
        });
    if response.should_close() || close {
        setup.close();
    }
    approved && setup.is_open()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Pos2, RawInput, Rect, Shape, vec2};

    #[test]
    fn both_views_open_setup_without_elevation_and_escape_preserves_the_view() {
        for (size, room) in [
            (vec2(720., 520.), false),
            (vec2(1240., 820.), false),
            (vec2(720., 520.), true),
            (vec2(3840., 2160.), true),
        ] {
            let ctx = Context::default();
            theme::install_fonts(&ctx);
            let mut m = Monitor::default();
            m.dashboard.samples = 1;
            m.dashboard.helper = HelperStatus::Offline;
            let mut s = Setup::default();
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut frame = |events| {
                theme::headless(
                    &ctx,
                    RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        notice(ui, "CPU and board temperatures", &m, &mut s, room, false);
                        if s.is_open() {
                            assert!(!dialog(ui.ctx(), &m, &mut s, false));
                        }
                        assert!(!s.pending());
                    },
                )
            };
            let find = |out: &egui::FullOutput, title: &str| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text().contains(title) => {
                        Some(Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
            };
            let initial = frame(vec![]);
            let button = find(&initial, "Connect helper").unwrap();
            assert!(
                screen.contains_rect(button),
                "button {button:?} in {size:?}, room {room}"
            );
            assert!(!button.intersects(find(&initial, "board temperatures").unwrap()));
            for pressed in [true, false] {
                let pos = button.center();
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
            let out = frame(vec![]);
            for label in [
                "Sensor setup",
                "Motherboard",
                "Close",
                "Start helper",
                "CPU temperature",
                "Monitoring only",
            ] {
                assert!(
                    screen.contains_rect(
                        find(&out, label).unwrap_or_else(|| panic!("Missing {label}"))
                    )
                );
            }
            frame(vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            assert!(!s.is_open());
        }
    }
}
