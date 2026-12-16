//! Large-format dashboard. Keep display state separate from the process tree.
//! No command line or conversation names in this view. Management is locked
//! on entry, and all process actions still use the standard confirmation plan.
mod controls;
mod layout;
mod manage;
pub(super) use manage::{Management, Outcome};
mod panels;
#[cfg(test)]
mod tests;

use super::{theme, widgets};
use eframe::egui::{
    self, Align2, Color32, FontId, Id, Painter, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use hogwatch_core::{OwnerKind, Severity};
use hogwatch_engine::dashboard::{Layout, Panel, Tile};
use hogwatch_engine::fmt;
use hogwatch_engine::kill::{KillPlan, group_killable_counts, kill_plan_group};
use hogwatch_engine::model::{Frame, Group};
use hogwatch_engine::sampler::agent_name;
use hogwatch_engine::sensors::Monitor;
use layout::{Format, Grid};

#[derive(Debug, Default)]
pub(super) struct Room {
    pub open: bool,
    unlocked: bool,
    focus: Option<u64>,
    sensor: Option<String>,
    all_sensors: bool,
    sort_memory: bool,
}

pub(super) enum Action {
    Stay,
    Dashboard,
    Configure,
    Displays,
    Specs,
    Fullscreen,
    Pause,
    Theme,
    Confirm(KillPlan),
    Fans,
    Processes(usize),
}

pub(super) struct View<'a> {
    pub frame: &'a Frame,
    pub monitor: &'a Monitor,
    pub layout: &'a Layout,
    pub interval: f32,
    pub paused: bool,
    pub fullscreen: bool,
    pub theme_name: &'a str,
}

impl Room {
    pub fn lock(&mut self) {
        self.unlocked = false;
    }

    pub fn open(&mut self, open: bool) {
        self.lock();
        self.focus = None;
        self.open = open;
    }

    pub fn escape(&mut self) {
        if self.unlocked {
            self.lock();
        } else if self.focus.is_some() {
            self.focus = None;
        } else {
            self.open(false);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, view: View<'_>) -> Action {
        let grid = Grid::new(ctx.available_rect().size());
        let mut action = Action::Stay;
        let f = view.frame;
        let focus = self
            .focus
            .and_then(|key| f.groups.iter().position(|g| g.key == key));
        if focus.is_none() {
            self.focus = None;
        }
        let tiles: Vec<_> = view.layout.resources(f).collect();
        let live = view.layout.sensors(&view.monitor.dashboard);
        // Keep a live workload on screen in small rooms. A dedicated agent-only
        // layout still shows its empty state while waiting for an agent to start.
        let show_agents = !view.layout.panel(Panel::Workloads)
            || f.groups.iter().any(|g| g.kind == OwnerKind::Agent);
        let panels: Vec<_> = Panel::ALL
            .into_iter()
            .filter(|&p| {
                view.layout.panel(p)
                    && match p {
                        Panel::Agents => show_agents,
                        Panel::Hardware => !live.is_empty(),
                        Panel::Cores => !f.per_core.is_empty(),
                        _ => true,
                    }
            })
            .collect();
        let base = egui::Frame::new().fill(theme::bg());
        egui::CentralPanel::default().frame(base).show(ctx, |ui| {
            let screen = ui.max_rect();
            let head = Rect::from_min_size(screen.min, vec2(screen.width(), grid.head));
            let k = grid.scale;
            let mut top = head.bottom();
            let mut board = Board {
                ui,
                k,
                view: &view,
                room: self,
                action: &mut action,
            };
            board.header(head);
            if focus.is_some() || board.room.unlocked {
                let r =
                    Rect::from_min_size(pos2(screen.left(), top), vec2(screen.width(), 44. * k));
                board.focus_bar(r, focus);
                top = r.bottom();
            }
            let gap = grid.gap;
            let body = Rect::from_min_max(
                pos2(screen.left() + gap, top + gap),
                screen.max - vec2(gap, gap),
            );
            let plan = grid.plan(body, &tiles, &panels);
            if panels.is_empty() && tiles.is_empty() {
                let p = board.ui.painter_at(body);
                p.text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    "No visible panels. Open Configure to choose what to show.",
                    theme::semibold(16. * k),
                    theme::text2(),
                );
            }
            if grid.format == Format::Compact {
                let mut child = board.ui.new_child(egui::UiBuilder::new().max_rect(body));
                egui::ScrollArea::vertical()
                    .id_salt("room-scroll")
                    .show(&mut child, |ui| {
                        let delta = ui.cursor().min - body.min;
                        ui.set_min_height(plan.height);
                        let mut sub = Board {
                            ui,
                            k,
                            view: &view,
                            room: board.room,
                            action: board.action,
                        };
                        sub.draw(&plan, delta);
                    });
            } else {
                board.draw(&plan, egui::Vec2::ZERO);
            }
        });
        action
    }
}

struct Board<'a, 'b> {
    ui: &'a mut Ui,
    k: f32,
    view: &'a View<'b>,
    room: &'a mut Room,
    action: &'a mut Action,
}

impl Board<'_, '_> {
    fn draw(&mut self, plan: &layout::Plan, offset: egui::Vec2) {
        for &(tile, r) in &plan.cards {
            self.resource(tile, r.translate(offset));
        }
        for &(panel, r) in &plan.panes {
            let r = r.translate(offset);
            match panel {
                Panel::Agents | Panel::Workloads => self.workloads(panel, r),
                Panel::Hardware => self.hardware(r),
                Panel::Cores => self.cores(r),
                Panel::Alerts => self.alerts(r),
            }
        }
    }

    fn header(&mut self, r: Rect) {
        let k = self.k;
        let p = self.ui.painter_at(r);
        p.rect_filled(r, 0., theme::panel());
        p.hline(
            r.x_range(),
            r.bottom() - 1.,
            Stroke::new(1.0f32, theme::border()),
        );
        let cy = r.center().y;
        let x = r.left() + 22. * k;
        for (i, (height, color)) in [
            (12., theme::cpu()),
            (24., theme::ram()),
            (17., theme::gpu()),
        ]
        .into_iter()
        .enumerate()
        {
            p.rect_filled(
                Rect::from_min_size(
                    pos2(x + i as f32 * 9. * k, cy + (12. - height) * k),
                    vec2(6. * k, height * k),
                ),
                2.,
                color,
            );
        }
        let roomy = r.width() > 1085. * k;
        let title = if roomy {
            "hogwatch   /   Situation Room"
        } else {
            "Situation Room"
        };
        let label = p.text(
            pos2(x + 37. * k, cy),
            Align2::LEFT_CENTER,
            title,
            theme::semibold(20. * k),
            theme::text(),
        );
        let mut right = r.right() - 18. * k;
        let mut control = |id: &str, text: &str, col: Color32, tip: &str| {
            let font = theme::semibold(13. * k);
            let size = p.layout_no_wrap(text.into(), font.clone(), col).size();
            let toggle = if id == "lock" { 32. * k } else { 0. };
            let width = size.x + 24. * k + toggle;
            let rect = Rect::from_center_size(pos2(right - width / 2., cy), vec2(width, 33. * k));
            right = rect.left() - 7. * k;
            let hit = self
                .ui
                .interact(rect, Id::new(("room-ctrl", id)), Sense::click());
            p.rect(
                rect,
                6.,
                if hit.hovered() {
                    theme::card_hi()
                } else {
                    theme::card()
                },
                Stroke::new(1.0f32, theme::border()),
                StrokeKind::Inside,
            );
            if toggle > 0. {
                let center = pos2(rect.left() + 23. * k, cy);
                let track = Rect::from_center_size(center, vec2(25. * k, 14. * k));
                let on = self.room.unlocked;
                p.rect_filled(
                    track,
                    (7. * k).round() as u8,
                    if on { col } else { theme::text3() },
                );
                p.circle_filled(
                    center + vec2(if on { 5.5 * k } else { -5.5 * k }, 0.),
                    5. * k,
                    theme::card(),
                );
            }
            p.text(
                rect.center() + vec2(toggle / 2., 0.),
                Align2::CENTER_CENTER,
                text,
                font,
                col,
            );
            hit.on_hover_text(tip).clicked()
        };
        if control(
            "back",
            "Dashboard",
            theme::text(),
            "Return to the process dashboard (R)",
        ) {
            *self.action = Action::Dashboard;
        }
        if control(
            "full",
            if self.view.fullscreen {
                "Windowed"
            } else {
                "Full screen"
            },
            theme::text2(),
            "Toggle full screen (F11)",
        ) {
            *self.action = Action::Fullscreen;
        }
        if control(
            "settings",
            "Configure",
            theme::text2(),
            "Configure panels (F2) or open the display map (F3)",
        ) {
            *self.action = Action::Configure;
        }
        if r.width() >= 970. * k
            && control(
                "specs",
                "Specs",
                theme::text2(),
                "CPU, GPU, board, memory and storage (F6)",
            )
        {
            *self.action = Action::Specs;
        }
        if r.width() >= 1260. * k
            && control(
                "displays",
                "Displays",
                theme::text2(),
                "View monitors and place this window (F3)",
            )
        {
            *self.action = Action::Displays;
        }
        if roomy
            && control(
                "theme",
                self.view.theme_name,
                theme::text2(),
                "Cycle theme (Ctrl+T)",
            )
        {
            *self.action = Action::Theme;
        }
        if control(
            "pause",
            if self.view.paused { "Resume" } else { "Pause" },
            theme::text(),
            "Freeze or resume all readings (Space)",
        ) {
            *self.action = Action::Pause;
        }
        let unlocked = self.room.unlocked;
        if control(
            "lock",
            if unlocked { "Unlocked" } else { "Locked" },
            if unlocked {
                theme::warn()
            } else {
                theme::gpu()
            },
            if unlocked {
                "Lock management (Esc)"
            } else {
                "Unlock management in this room. Actions still require confirmation."
            },
        ) {
            if unlocked {
                self.room.lock();
            } else {
                self.room.unlocked = true;
            }
        }
        let mut x = label.right() + 26. * k;
        let f = self.view.frame;
        let warnings = f
            .alerts
            .iter()
            .filter(|a| a.severity >= Severity::Warn)
            .count()
            + self
                .view
                .monitor
                .dashboard
                .rows()
                .filter(|c| self.view.layout.warning(c))
                .count();
        let critical = f.alerts.iter().any(|a| a.severity == Severity::Critical);
        let state = if self.view.paused {
            "PAUSED".to_owned()
        } else {
            format!("LIVE   {}s", self.view.interval)
        };
        let alert = if warnings == 0 {
            "No warnings".to_owned()
        } else {
            format!("{warnings} alert{}", if warnings == 1 { "" } else { "s" })
        };
        let signal = if critical {
            theme::crit()
        } else if warnings > 0 {
            theme::warn()
        } else {
            theme::text2()
        };
        let now = fmt::local_hms();
        let status = if self.view.paused {
            theme::warn()
        } else {
            theme::gpu()
        };
        let channels = self.view.monitor.dashboard.count(None);
        let counts = format!(
            "{} processes    {} agents    {} sensors",
            f.procs.len(),
            f.groups
                .iter()
                .filter(|g| g.kind == OwnerKind::Agent)
                .count(),
            channels
        );
        for (i, (text, color)) in [
            (&alert, signal),
            (&state, status),
            (&now, theme::text()),
            (&counts, theme::text2()),
        ]
        .into_iter()
        .enumerate()
        {
            let font = if i == 2 {
                theme::mono(15. * k)
            } else {
                theme::semibold(13. * k)
            };
            let size = p.layout_no_wrap(text.clone(), font.clone(), color).size();
            if x + size.x + 16. * k > right {
                continue;
            }
            if i < 2 {
                p.circle_filled(pos2(x, cy), 3.5 * k, color);
                x += 11. * k;
            }
            let rect = p.text(pos2(x, cy), Align2::LEFT_CENTER, text, font, color);
            x = rect.right() + 24. * k;
        }
    }

    fn focus_bar(&mut self, r: Rect, focus: Option<usize>) {
        let k = self.k;
        let p = self.ui.painter_at(r);
        p.rect_filled(r, 0., theme::card());
        let y = r.center().y;
        let f = self.view.frame;
        let mut end = r.right() - 16. * k;
        let mut action = |name: &str, width: f32, enabled: bool, hint: &str| {
            let rect =
                Rect::from_center_size(pos2(end - width * k * 0.5, y), vec2(width * k, 29. * k));
            end = rect.left() - 10. * k;
            let response = self.ui.interact(
                rect,
                Id::new(("manage", name)),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let color = if enabled {
                theme::cpu()
            } else {
                theme::text3()
            };
            p.rect_filled(
                rect,
                5.,
                if enabled && response.hovered() {
                    theme::row_hover()
                } else {
                    theme::panel()
                },
            );
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                name,
                theme::semibold(12.5 * k),
                color,
            );
            response.on_hover_text(hint).clicked() && enabled
        };
        if self.room.unlocked
            && action(
                "Fans…",
                76.,
                true,
                "Review cooling options. No changes until confirmed.",
            )
        {
            *self.action = Action::Fans;
        }
        let text = if let Some(i) = focus {
            let g = &f.groups[i];
            if action("Clear", 66., true, "Clear selection") {
                self.room.focus = None;
            }
            if self.room.unlocked {
                let (eligible, _) = group_killable_counts(f, i);
                if action(
                    "End group…",
                    106.,
                    eligible > 0,
                    "Review eligible processes and descendants",
                ) {
                    *self.action = Action::Confirm(kill_plan_group(f, i, false));
                }
                if action(
                    "Processes…",
                    112.,
                    !g.members.is_empty(),
                    "Review a snapshot and choose a specific PID or process tree",
                ) {
                    *self.action = Action::Processes(i);
                }
            }
            format!(
                "{}    ·    {:016x}    ·    {} processes    ·    {:.2} cores    ·    {} memory    ·    GPU {}",
                label(g),
                g.key,
                g.members.len(),
                g.cpu,
                fmt::bytes(g.mem),
                fmt::pct(g.gpu)
            )
        } else {
            "Management unlocked. Select a workload to review process actions.".into()
        };
        widgets::text_elided(
            &p,
            pos2(r.left() + 20. * k, y),
            Align2::LEFT_CENTER,
            &text,
            theme::semibold(14. * k),
            theme::text(),
            end - r.left() - 32. * k,
        );
    }
}

fn label(g: &Group) -> String {
    g.agent.map_or_else(
        || {
            g.title
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or("Workload")
                .chars()
                .filter(|c| !c.is_control())
                .take(60)
                .collect()
        },
        |a| agent_name(a).to_owned(),
    )
}

fn panel(p: &Painter, r: Rect, k: f32, title: &str, subtitle: &str) -> Rect {
    p.rect(
        r,
        9.,
        theme::card(),
        Stroke::new(1.0f32, theme::border()),
        StrokeKind::Inside,
    );
    let y = r.top() + 27. * k;
    let x = r.left() + 18. * k;
    let label = p.text(
        pos2(x, y),
        Align2::LEFT_CENTER,
        title,
        theme::semibold(18. * k),
        theme::text(),
    );
    let right = r.right() - 17. * k;
    widgets::text_elided(
        p,
        pos2(right, y),
        Align2::RIGHT_CENTER,
        subtitle,
        theme::body(13.5 * k),
        theme::text2(),
        right - label.right() - 8. * k,
    );
    p.hline(
        r.x_range(),
        r.top() + 53. * k,
        Stroke::new(1.0f32, theme::border()),
    );
    Rect::from_min_max(
        pos2(r.left() + 9. * k, r.top() + 55. * k),
        r.max - vec2(9. * k, 9. * k),
    )
}

fn text(p: &Painter, r: Rect, label: &str, font: FontId, color: Color32, right: bool) {
    let (anchor, edge) = if right {
        (Align2::RIGHT_CENTER, r.right_center())
    } else {
        (Align2::LEFT_CENTER, r.left_center())
    };
    widgets::text_elided(p, edge, anchor, label, font, color, r.width());
}

fn area(r: Rect, left: f32, right: f32) -> Rect {
    Rect::from_min_max(
        pos2(r.left() + left, r.top()),
        pos2(r.left() + right, r.bottom()),
    )
}
