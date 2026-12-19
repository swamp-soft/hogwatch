//! The Memory page (F9): RAM, file cache, kernel memory, commit, pagefiles or swap with paging
//! rates, and GPU memory per adapter, each with history. The numbers and words come from
//! `hogwatch_engine::memory::view`; this module only lays them out.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Margin, Rect, RichText, Stroke, StrokeKind, Ui, pos2, vec2,
};
use hogwatch_engine::fmt;
use hogwatch_engine::memory::Snapshot;
use hogwatch_engine::memory::view::{self, Kind, Section};
use hogwatch_engine::model::Frame;

use super::{theme, widgets};

/// Narrowest section card before the grid drops a column.
const MIN_CARD: f32 = 300.;
const GAP: f32 = 12.;
const CHART_H: f32 = 38.;

fn colors(kind: Kind) -> (Color32, Color32) {
    match kind {
        Kind::Memory => (theme::ram(), theme::vram()),
        Kind::Paging => (theme::ram(), theme::warn()),
        Kind::Gpu => (theme::vram(), theme::gpu()),
    }
}

/// Columns for a page `width` wide: as many as fit at [`MIN_CARD`], at most three.
pub(super) fn columns(width: f32) -> usize {
    (((width + GAP) / (MIN_CARD + GAP)).floor() as usize).clamp(1, 3)
}

pub(super) fn show(ui: &mut egui::Ui, f: &Frame, paused: bool, interval: f32) {
    let frame = egui::Frame::new()
        .fill(theme::bg())
        .inner_margin(Margin::symmetric(16, 12));
    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        let samples = f.memory.as_ref().map_or(0, |m| {
            m.series(hogwatch_engine::memory::series::RAM_USED).len()
        });
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Memory").font(theme::semibold(19.)));
            let status = if paused { "Paused" } else { "Live" };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "  {status}  ·  every {interval}s  ·  {}  ·  F9 or Esc closes",
                        fmt::spark_window(samples, interval)
                    ))
                    .size(12.)
                    .color(theme::text2()),
                )
                .truncate(),
            );
        });
        ui.add_space(8.);
        let Some(snapshot) = f.memory.as_deref() else {
            ui.label(
                RichText::new("Waiting for the first memory sample.")
                    .size(13.)
                    .color(theme::text2()),
            );
            return;
        };
        egui::ScrollArea::vertical()
            .id_salt("memory-page")
            .auto_shrink([false, false])
            .show(ui, |ui| grid(ui, snapshot));
    });
}

fn grid(ui: &mut Ui, s: &Snapshot) {
    let sections = view::sections(s);
    let width = ui.available_width();
    let cols = columns(width);
    let card_w = ((width - GAP * (cols - 1) as f32) / cols as f32).floor();
    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    for row in sections.chunks(cols) {
        ui.horizontal_top(|ui| {
            for section in row {
                ui.allocate_ui_with_layout(
                    vec2(card_w, 0.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| card(ui, s, section, card_w),
                );
            }
        });
    }
}

fn card(ui: &mut Ui, s: &Snapshot, section: &Section, width: f32) {
    let (primary, secondary) = colors(section.kind);
    egui::Frame::new()
        .fill(theme::card())
        .stroke(Stroke::new(1.0f32, theme::border()))
        .corner_radius(10.)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            // Margins and the stroke, so the card is exactly `width` wide.
            let inner = (width - 30.).max(0.);
            ui.set_width(inner);
            ui.spacing_mut().item_spacing = vec2(6., 3.);
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(8., 14.), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, primary);
                ui.add(
                    egui::Label::new(
                        RichText::new(&section.title)
                            .font(theme::semibold(12.5))
                            .color(theme::text2()),
                    )
                    .truncate(),
                );
            });
            ui.label(
                RichText::new(&section.value)
                    .font(theme::semibold(23.))
                    .color(theme::text()),
            );
            if !section.detail.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(&section.detail)
                            .size(12.)
                            .color(theme::text3()),
                    )
                    .truncate(),
                );
            }
            if let Some(level) = section.meter {
                let (r, _) = ui.allocate_exact_size(vec2(inner, 6.), egui::Sense::hover());
                widgets::meter(&ui.painter_at(r), r.shrink2(vec2(0., 1.)), level, primary);
            }
            chart(ui, s, section, inner, primary, secondary);
            for (label, value) in &section.rows {
                row(ui, label, value, inner);
            }
            if let Some(note) = section.note {
                ui.add_space(2.);
                ui.label(RichText::new(note).size(11.).color(theme::text3()));
            }
        });
}

fn chart(ui: &mut Ui, s: &Snapshot, section: &Section, width: f32, a: Color32, b: Color32) {
    let lines: Vec<_> = section
        .charts
        .iter()
        .filter(|c| s.series(&c.series).len() > 1)
        .collect();
    if lines.is_empty() {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(width, CHART_H + 4.), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let plot = Rect::from_min_max(rect.min + vec2(0., 2.), rect.max - vec2(0., 2.));
    p.rect_filled(plot, CornerRadius::same(4), theme::track());
    p.rect_stroke(
        plot,
        CornerRadius::same(4),
        Stroke::new(1.0f32, theme::border()),
        StrokeKind::Inside,
    );
    for c in &lines {
        let color = if c.secondary { b } else { a };
        widgets::sparkline(&p, plot.shrink(2.), s.series(&c.series), c.max, color);
    }
    if lines.len() > 1 {
        let mut x = plot.right() - 6.;
        for c in lines.iter().rev() {
            let color = if c.secondary { b } else { a };
            let t = p.text(
                pos2(x, plot.top() + 8.),
                Align2::RIGHT_CENTER,
                c.label,
                theme::body(10.5),
                color,
            );
            x = t.left() - 10.;
        }
    }
}

fn row(ui: &mut Ui, label: &str, value: &str, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 18.), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let value_rect = p.text(
        pos2(rect.right(), rect.center().y),
        Align2::RIGHT_CENTER,
        value,
        theme::body(12.5),
        theme::text(),
    );
    widgets::text_elided(
        &p,
        pos2(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::body(12.5),
        theme::text2(),
        (value_rect.left() - rect.left() - 10.).max(0.),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use egui::{FullOutput, Pos2, RawInput, Shape};
    use hogwatch_engine::memory::{Detail, GpuMemory, Ram, Rates, Swap, series};

    fn texts(out: &FullOutput) -> Vec<(String, Rect)> {
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    fn frame() -> Frame {
        let detail = Detail {
            ram: Ram {
                total: 32 << 30,
                available: 20 << 30,
                used: 12 << 30,
            },
            cache: [("cached", 6 << 30), ("standby", 5 << 30)].into(),
            kernel: [("paged_pool", 1 << 30)].into(),
            swap: vec![Swap {
                label: "C:".into(),
                size: 8 << 30,
                used: 1 << 30,
                peak: None,
            }],
            gpus: vec![GpuMemory {
                name: "Test adapter".into(),
                dedicated_used: Some(2 << 30),
                dedicated_total: Some(8 << 30),
                ..GpuMemory::default()
            }],
            rates: Rates {
                page_in_bytes: Some(2e6),
                hard_faults: Some(12.),
                ..Rates::default()
            },
            ..Detail::default()
        };
        let line: Arc<[f32]> = Arc::from([1e6f32, 2e6, 1.5e6].as_slice());
        Frame {
            memory: Some(Arc::new(Snapshot {
                detail,
                history: [
                    (series::PAGE_IN.to_owned(), line.clone()),
                    (series::RAM_USED.to_owned(), line),
                ]
                .into(),
            })),
            ..Frame::default()
        }
    }

    #[test]
    fn columns_follow_the_width() {
        assert_eq!(columns(320.), 1);
        assert_eq!(columns(700.), 2);
        assert_eq!(columns(1400.), 3);
        assert_eq!(columns(4000.), 3);
    }

    #[test]
    fn page_renders_every_section_inside_narrow_and_wide_windows() {
        let f = frame();
        for size in [vec2(720., 520.), vec2(1240., 820.)] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let input = || RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            // The first pass sizes the grid; the second is what a user sees.
            let _ = theme::headless(&ctx, input(), |ui| show(ui, &f, false, 1.));
            let out = theme::headless(&ctx, input(), |ui| show(ui, &f, false, 1.));
            let shown = texts(&out);
            for needle in [
                "Memory",
                "RAM",
                "File cache",
                "Kernel",
                "Commit",
                "Test adapter",
            ] {
                let (_, rect) = shown
                    .iter()
                    .find(|(t, _)| t == needle)
                    .unwrap_or_else(|| panic!("{needle} at {size:?}: {shown:?}"));
                assert!(screen.contains_rect(*rect), "{needle} {rect:?}");
            }
            assert!(shown.iter().any(|(t, _)| t == "2.00 MB/s"), "paging rate");
            assert!(shown.iter().all(|(t, _)| !t.contains('\\')), "no paths");
        }
    }

    #[test]
    fn page_explains_a_missing_sample() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let out = theme::headless(&ctx, RawInput::default(), |ui| {
            show(ui, &Frame::default(), true, 2.)
        });
        assert!(texts(&out).iter().any(|(t, _)| t.contains("Waiting")));
    }
}
