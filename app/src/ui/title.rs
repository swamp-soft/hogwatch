//! Shared title, live status and navigation for every desktop page.
use super::{chrome, theme};
use eframe::egui::{
    self, Align2, Color32, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

pub enum Symbol {
    Pin,
    Theme,
    Room,
    Displays,
    Specs,
    Sensors,
    Io,
    Dashboard,
    Configure,
    Pause,
    Play,
    Clock,
    Fullscreen,
    Windowed,
    Lock(bool),
    Back,
    Refresh,
}

fn symbol(p: &Painter, id: Symbol, c: Pos2, k: f32, color: Color32) {
    let point = |x, y| c + vec2(x, y) * k;
    let stroke = Stroke::new(1.35_f32 * k, color);
    let line = |x, y, x2, y2| {
        p.line_segment([point(x, y), point(x2, y2)], stroke);
    };
    let rect = |x, y, w, h| {
        p.rect_stroke(
            Rect::from_min_size(point(x, y), vec2(w, h) * k),
            k,
            stroke,
            StrokeKind::Middle,
        );
    };
    use Symbol::*;
    match id {
        Pin => {
            line(-4., -6., 4., -6.);
            line(-3., -6., -3., -1.);
            line(3., -6., 3., -1.);
            line(-3., -1., -5., 2.);
            line(3., -1., 5., 2.);
            line(-5., 2., 5., 2.);
            line(0., 2., 0., 7.);
        }
        Room | Dashboard => {
            rect(-7., -6., 14., 12.);
            line(-1., -6., -1., 6.);
            line(-1., -1., 7., -1.);
            if matches!(id, Room) {
                line(-7., 2., -1., 2.);
            }
        }
        Theme => {
            for (x, y, fill) in [
                (0., -3., theme::cpu()),
                (-3., 2., theme::ram()),
                (3., 2., theme::gpu()),
            ] {
                p.circle_filled(point(x, y), 3.5 * k, fill);
            }
        }
        Displays => {
            rect(-7., -6., 14., 10.);
            line(0., 4., 0., 7.);
            line(-4., 7., 4., 7.);
        }
        Specs => {
            rect(-5., -5., 10., 10.);
            rect(-2., -2., 4., 4.);
            for d in [-3., 0., 3.] {
                for side in [-1., 1.] {
                    line(d, 5. * side, d, 7. * side);
                    line(5. * side, d, 7. * side, d);
                }
            }
        }
        Sensors => {
            p.add(egui::Shape::line(
                vec![
                    point(-8., 0.),
                    point(-5., 0.),
                    point(-2., -6.),
                    point(2., 6.),
                    point(5., 0.),
                    point(8., 0.),
                ],
                stroke,
            ));
        }
        Io => {
            // Down and up arrows side by side.
            line(-3.5, -6., -3.5, 6.);
            line(-6.5, 3., -3.5, 6.);
            line(-0.5, 3., -3.5, 6.);
            line(3.5, 6., 3.5, -6.);
            line(0.5, -3., 3.5, -6.);
            line(6.5, -3., 3.5, -6.);
        }
        Configure => {
            for (y, knob) in [(-4., 2.), (4., -2.)] {
                line(-7., y, knob - 2., y);
                p.circle_stroke(point(knob, y), 2.1 * k, stroke);
                line(knob + 2., y, 7., y);
            }
        }
        Pause => {
            for x in [-3., 3.] {
                p.rect_filled(
                    Rect::from_center_size(point(x, 0.), vec2(2.4, 11.) * k),
                    0.7 * k,
                    color,
                );
            }
        }
        Play => {
            p.add(egui::Shape::convex_polygon(
                vec![point(-4., -6.), point(6., 0.), point(-4., 6.)],
                color,
                Stroke::NONE,
            ));
        }
        Clock => {
            p.circle_stroke(c, 6.5 * k, stroke);
            line(0., -4., 0., 0.);
            line(0., 0., 3., 2.);
        }
        Fullscreen | Windowed => {
            let (a, b) = if matches!(id, Fullscreen) {
                (6., 2.)
            } else {
                (2., 6.)
            };
            for i in [-1., 1.] {
                for j in [-1., 1.] {
                    line(a * i, a * j, b * i, a * j);
                    line(a * i, a * j, a * i, b * j);
                }
            }
        }
        Lock(on) => {
            let track = Rect::from_center_size(c, vec2(23., 13.) * k);
            p.rect_filled(
                track,
                (7. * k).round() as u8,
                if on { color } else { theme::text3() },
            );
            p.circle_filled(
                point(if on { 5. } else { -5. }, 0.),
                4.75 * k,
                theme::panel(),
            );
        }
        Back => {
            line(-6., 0., 7., 0.);
            line(-6., 0., 0., -6.);
            line(-6., 0., 0., 6.);
        }
        Refresh => {
            let points = (0..=20)
                .map(|i| {
                    let a = (i as f32 * 15. - 45.).to_radians();
                    point(6. * a.cos(), 6. * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(points, stroke));
            line(5., -7., 5., -3.);
            line(5., -3., 1., -3.);
        }
    }
}

pub struct Bar<'a> {
    ui: &'a mut Ui,
    rect: Rect,
    k: f32,
    left: f32,
    right: f32,
}

impl Bar<'_> {
    pub fn width(&self) -> f32 {
        self.rect.width() / self.k
    }

    pub fn button(&mut self, id: Symbol, text: &str, selected: bool, tip: &str) -> Response {
        let k = self.k;
        let cy = self.rect.center().y;
        let lock = matches!(id, Symbol::Lock(_));
        let is_unlocked = matches!(id, Symbol::Lock(true));
        let icon_width = if lock { 23. } else { 16. };
        let font = theme::semibold(13. * k);
        let galley = self.ui.painter().layout_job(egui::text::LayoutJob {
            wrap: egui::text::TextWrapping::truncate_at_width(119. * k),
            ..egui::text::LayoutJob::simple_singleline(text.into(), font, theme::text())
        });
        let pad = if text.is_empty() { 16. } else { 24. };
        let width = (icon_width + pad) * k + galley.size().x;
        let rect = Rect::from_center_size(pos2(self.right - width * 0.5, cy), vec2(width, 31. * k));
        self.right = rect.left() - 3. * k;
        let hit = self.ui.interact(
            rect,
            self.ui
                .scope_id()
                .with(("title", std::mem::discriminant(&id))),
            Sense::click(),
        );
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        let hot = hit.hovered() || hit.has_focus();
        let fg = if is_unlocked {
            theme::warn()
        } else if selected || lock {
            theme::gpu()
        } else if hot {
            theme::text()
        } else {
            theme::text2()
        };
        let p = self.ui.painter();
        if selected || hot || lock {
            let bg = if hot {
                theme::card_hi()
            } else {
                theme::alpha(fg, 0.10)
            };
            p.rect_filled(rect, (6. * k).round() as u8, bg);
        }
        let inset = if text.is_empty() { 8. } else { 9. };
        let center = pos2(rect.left() + (inset + icon_width / 2.) * k, cy);
        symbol(p, id, center, k, fg);
        if !text.is_empty() {
            p.galley_with_override_text_color(
                pos2(
                    center.x + (icon_width * 0.5 + 6.) * k,
                    cy - galley.size().y * 0.5,
                ),
                galley,
                fg,
            );
        }
        hit.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
    }

    pub fn divider(&mut self) {
        let cy = self.rect.center().y;
        self.right -= 6. * self.k;
        self.ui.painter().vline(
            self.right,
            cy - 8. * self.k..=cy + 8. * self.k,
            Stroke::new(1_f32, theme::border()),
        );
        self.right -= 9. * self.k;
    }

    // Give the sampling state priority over the clock and counters. Font
    // metrics differ across systems even at the same logical window size.
    pub fn activity(&mut self, paused: bool, interval: Option<f32>) {
        if !paused
            && let Some(seconds) = interval
            && self.status(&format!("Live   {seconds}s"), theme::gpu(), true)
        {
            return;
        }
        let (label, color) = if paused {
            ("Paused", theme::warn())
        } else {
            ("Live", theme::gpu())
        };
        if !self.status(label, color, true) && self.left + 15. * self.k <= self.right {
            let center = pos2(self.left + 4. * self.k, self.rect.center().y);
            if paused {
                symbol(self.ui.painter(), Symbol::Pause, center, self.k, color);
            } else {
                self.ui.painter().circle_filled(center, 3. * self.k, color);
            }
            self.left += 26. * self.k;
        }
    }

    pub fn status(&mut self, text: &str, color: Color32, dot: bool) -> bool {
        let font = theme::body(12.5 * self.k);
        let p = self.ui.painter();
        let label = p.layout_no_wrap(text.into(), font, color);
        let cy = self.rect.center().y;
        let end = self.left + label.size().x + (if dot { 12. } else { 0. }) * self.k;
        if end + 12. * self.k > self.right {
            return false;
        }
        if dot {
            p.circle_filled(pos2(self.left + 3. * self.k, cy), 3. * self.k, color);
            self.left += 12. * self.k;
        }
        p.galley(pos2(self.left, cy - label.size().y * 0.5), label, color);
        self.left = end + 19. * self.k;
        true
    }
}

pub fn row(ui: &mut Ui, rect: Rect, k: f32, page: &str, draw: impl FnOnce(&mut Bar<'_>)) {
    let paint = ui.painter();
    paint.rect_filled(rect, 0., theme::panel());
    paint.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1_f32, theme::border()),
    );
    let ink = chrome::Ink {
        text: theme::text2(),
        hover: theme::card_hi(),
        line: theme::border(),
        danger: theme::crit(),
        on_danger: theme::bg(),
    };
    chrome::title_bar(ui, rect, ink, None, |ui, r| {
        // Zooming the UI can reduce the available logical width below the
        // normal window minimum. Reserve the caption and management controls.
        let k = k.min((r.width() / 575.).max(0.1));
        let p = ui.painter();
        let cy = r.center().y;
        let logo = Rect::from_center_size(pos2(r.left() + 27. * k, cy), vec2(32., 32.) * k);
        super::widgets::hog_logo(p, logo);
        let mut x = logo.right() + 7. * k;
        if page.is_empty() || r.width() > 830. * k {
            let word = p.text(
                pos2(x, cy),
                Align2::LEFT_CENTER,
                "hogwatch",
                theme::semibold(17.5 * k),
                theme::text(),
            );
            x = word.right() + 15. * k;
            if !page.is_empty() {
                p.vline(
                    x,
                    cy - 9. * k..=cy + 9. * k,
                    Stroke::new(1_f32, theme::border()),
                );
                x += 15. * k;
            }
        }
        if !page.is_empty() {
            let title = p.text(
                pos2(x, cy),
                Align2::LEFT_CENTER,
                page,
                theme::semibold(16. * k),
                theme::text(),
            );
            x = title.right() + 18. * k;
        }
        let mut bar = Bar {
            ui,
            rect: r,
            k,
            left: x + 5. * k,
            right: r.right() - 4. * k,
        };
        draw(&mut bar);
        [
            Rect::from_min_max(r.min, pos2(bar.right, r.bottom())),
            Rect::NOTHING,
        ]
    });
}

pub fn panel(ui: &mut egui::Ui, page: &str, draw: impl FnOnce(&mut Bar<'_>)) {
    egui::Panel::top("header")
        .exact_size(48.)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(theme::panel()))
        .show(ui, |ui| row(ui, ui.max_rect(), 1., page, draw));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_state_adapts_to_font_metrics_before_optional_details() {
        let ctx = egui::Context::default();
        for (paused, text, seconds) in [(false, "Live", Some(0.5)), (true, "Paused", None)] {
            let _ = theme::headless(&ctx, egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let rect = ui.max_rect();
                    let label =
                        ui.painter()
                            .layout_no_wrap(text.into(), theme::body(12.5), theme::text());
                    let mut bar = Bar {
                        ui,
                        rect,
                        k: 1.,
                        left: 0.,
                        right: label.size().x + 24.,
                    };
                    bar.activity(paused, seconds);
                    assert_eq!(bar.left, label.size().x + 12. + 19.);
                    assert!(!bar.status("11:59:59", theme::text(), false));
                    bar.left = 0.;
                    bar.right = 22.;
                    bar.activity(paused, seconds);
                    assert!(bar.left > 0.);
                    bar.left = 0.;
                    bar.right = 6.;
                    bar.activity(paused, seconds);
                    assert_eq!(bar.left, 0.);
                });
            });
        }
    }
}
