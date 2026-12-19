//! Small painter-level widgets. All draw directly with `Painter` (no layout passes), so a row costs a
//! handful of shapes.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke,
    StrokeKind, pos2,
    text::{LayoutJob, TextFormat, TextWrapping},
    vec2,
};
use hogwatch_core::Severity;

use super::theme::{self, alpha};

/// Area sparkline: soft gradient fill under a 1.5 px line. Downsamples to <= 1 point per 2 px via
/// max-per-bucket (preserving spikes) and pre-allocates mesh buffers to avoid reallocations.
pub fn sparkline(p: &Painter, rect: Rect, data: &[f32], max: f32, color: Color32) {
    if data.len() < 2 || rect.width() < 4.0 {
        return;
    }
    let max = max.max(1e-6);
    let max_pts = (rect.width() * 0.5).ceil().max(2.0) as usize;
    let y_of = |v: f32| rect.bottom() - (v / max).clamp(0.0, 1.0) * (rect.height() - 1.0);

    let pts: Vec<Pos2> = if data.len() <= max_pts {
        let n = data.len();
        let dx = rect.width() / (n - 1) as f32;
        data.iter()
            .enumerate()
            .map(|(i, &v)| pos2(rect.left() + i as f32 * dx, y_of(v)))
            .collect()
    } else {
        let dx = rect.width() / (max_pts - 1) as f32;
        let len = data.len();
        (0..max_pts)
            .map(|i| {
                let s0 = i * len / max_pts;
                let s1 = ((i + 1) * len / max_pts).max(s0 + 1).min(len);
                let mut peak = 0.0f32;
                for &v in &data[s0..s1] {
                    if v > peak {
                        peak = v;
                    }
                }
                pos2(rect.left() + i as f32 * dx, y_of(peak))
            })
            .collect()
    };

    let n = pts.len();
    let mut mesh = Mesh::default();
    mesh.vertices.reserve(n * 2);
    mesh.indices.reserve((n - 1) * 6);
    let top = alpha(color, 0.28);
    let bottom = alpha(color, 0.02);
    for (i, pt) in pts.iter().enumerate() {
        mesh.colored_vertex(*pt, top);
        mesh.colored_vertex(pos2(pt.x, rect.bottom()), bottom);
        if i > 0 {
            let b = (i as u32) * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b + 1, b);
        }
    }
    p.add(Shape::mesh(mesh));
    p.add(Shape::line(pts, Stroke::new(1.5_f32, color)));
}

/// Horizontal meter: rounded track with a filled portion `frac` in 0..=1.
pub fn meter(p: &Painter, rect: Rect, frac: f32, color: Color32) {
    let r = CornerRadius::same((rect.height() / 2.0) as u8);
    p.rect_filled(rect, r, theme::track());
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let w = (rect.width() * f).max(rect.height());
        p.rect_filled(
            Rect::from_min_size(rect.min, vec2(w, rect.height())),
            r,
            color,
        );
    }
}

/// A small pill label anchored on the left: colored text on a faint fill. Returns its rect.
pub fn chip(p: &Painter, left_center: Pos2, text: &str, color: Color32) -> Rect {
    let font = theme::semibold(10.5);
    let galley = p.layout_no_wrap(text.to_owned(), font, color);
    let size = galley.size() + vec2(12.0, 4.0);
    let rect = Rect::from_min_size(pos2(left_center.x, left_center.y - size.y / 2.0), size);
    p.rect_filled(rect, CornerRadius::same(5), alpha(color, 0.14));
    p.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0_f32, alpha(color, 0.30)),
        StrokeKind::Inside,
    );
    p.galley(rect.min + vec2(6.0, 2.0), galley, color);
    rect
}

/// A small pill label measured first and anchored on the right edge (`right_center`).
pub fn chip_right(p: &Painter, right_center: Pos2, text: &str, color: Color32) -> Rect {
    let font = theme::semibold(10.5);
    let galley = p.layout_no_wrap(text.to_owned(), font, color);
    let size = galley.size() + vec2(12.0, 4.0);
    let rect = Rect::from_min_size(
        pos2(right_center.x - size.x, right_center.y - size.y / 2.0),
        size,
    );
    p.rect_filled(rect, CornerRadius::same(5), alpha(color, 0.14));
    p.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0_f32, alpha(color, 0.30)),
        StrokeKind::Inside,
    );
    p.galley(rect.min + vec2(6.0, 2.0), galley, color);
    rect
}

/// A right-anchored severity count pill with a geometric triangle/dot glyph painted directly
/// (no symbol font needed, exact measured width for any digit count).
pub fn severity_badge_right(p: &Painter, right_center: Pos2, sev: Severity, count: usize) -> Rect {
    let color = theme::severity_color(sev);
    let font = theme::semibold(10.5);
    let galley = p.layout_no_wrap(count.to_string(), font, color);
    let icon_w = 11.0;
    let size = vec2(galley.size().x + icon_w + 12.0, galley.size().y + 4.0);
    let rect = Rect::from_min_size(
        pos2(right_center.x - size.x, right_center.y - size.y / 2.0),
        size,
    );
    p.rect_filled(rect, CornerRadius::same(5), alpha(color, 0.14));
    p.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0_f32, alpha(color, 0.30)),
        StrokeKind::Inside,
    );
    let ic = pos2(rect.left() + 9.0, rect.center().y);
    if sev == Severity::Critical {
        p.add(Shape::convex_polygon(
            vec![
                ic + vec2(0.0, -3.5),
                ic + vec2(3.5, 3.0),
                ic + vec2(-3.5, 3.0),
            ],
            color,
            Stroke::NONE,
        ));
    } else {
        p.circle_filled(ic, 3.0, color);
    }
    p.galley(
        pos2(rect.left() + 6.0 + icon_w, rect.top() + 2.0),
        galley,
        color,
    );
    rect
}

/// Single-line text elided with "…" to `max_width`. Returns the drawn rect.
pub fn text_elided(
    p: &Painter,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Rect {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping {
        max_width: max_width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = p.layout_job(job);
    let rect = anchor.anchor_size(pos, galley.size());
    p.galley(rect.min, galley, color);
    rect
}

/// Number color: dim when ~idle, full text when moderate, metric color when heavy.
pub fn heat(frac: f32, metric: Color32) -> Color32 {
    let p = theme::pal();
    if frac < 0.002 {
        p.text3
    } else if frac < 0.05 {
        p.text2
    } else if frac < 0.15 {
        p.text
    } else {
        metric
    }
}

/// Chevron for expandable rows.
pub fn chevron(p: &Painter, center: Pos2, open: bool, color: Color32) {
    let s = 3.5;
    let pts = if open {
        vec![
            center + vec2(-s, -s * 0.5),
            center + vec2(s, -s * 0.5),
            center + vec2(0.0, s * 0.7),
        ]
    } else {
        vec![
            center + vec2(-s * 0.5, -s),
            center + vec2(-s * 0.5, s),
            center + vec2(s * 0.7, 0.0),
        ]
    };
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// The default hog, or the airceo one while that theme is active. Packages and shortcuts
/// always carry the default artwork.
pub fn app_icon_for(airceo: bool) -> egui::IconData {
    let png: &[u8] = if airceo {
        include_bytes!("../../../assets/hogwatch-airceo.png")
    } else {
        include_bytes!("../../../assets/hogwatch.png")
    };
    #[cfg(target_arch = "wasm32")]
    return decode(png).expect("embedded Hogwatch icon");
    #[cfg(not(target_arch = "wasm32"))]
    eframe::icon_data::from_png_bytes(png).expect("embedded Hogwatch icon")
}

/// eframe decodes window icons only where there are windows.
#[cfg(target_arch = "wasm32")]
fn decode(bytes: &[u8]) -> Option<egui::IconData> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    (info.color_type == png::ColorType::Rgba).then_some(egui::IconData {
        rgba,
        width: info.width,
        height: info.height,
    })
}

pub fn app_icon() -> egui::IconData {
    app_icon_for(super::theme::airceo_logo())
}

/// Cache one texture per artwork and egui context. No file I/O or repeated
/// image decoding when switching dashboards, themes or display scale.
pub fn hog_logo(painter: &Painter, rect: Rect) {
    let ctx = painter.ctx();
    let airceo = super::theme::airceo_logo();
    let id = egui::Id::unique(("hogwatch-logo", airceo));
    let existing = ctx.data(|data| data.get_temp::<egui::TextureHandle>(id));
    let texture = existing.unwrap_or_else(|| {
        let icon = app_icon_for(airceo);
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        );
        let texture = ctx.load_texture(
            "Hogwatch",
            image,
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
        );
        ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    });
    painter.image(
        texture.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn logo_is_square_with_a_transparent_background() {
        let default = super::app_icon_for(false);
        let airceo = super::app_icon_for(true);
        for icon in [&default, &airceo] {
            assert_eq!((icon.width, icon.height), (128, 128));
            assert_eq!(icon.rgba.len(), 128 * 128 * 4);
            assert_eq!(icon.rgba[3], 0);
            assert_eq!(icon.rgba[(64 * 128 + 64) * 4 + 3], 255);
        }
        assert_ne!(default.rgba, airceo.rgba, "airceo has its own colors");
    }

    #[test]
    fn only_the_airceo_theme_switches_the_logo() {
        use hogwatch_engine::theme::{Theme, builtin_themes};
        for t in builtin_themes() {
            super::super::theme::set_active(&t);
            assert_eq!(
                super::super::theme::airceo_logo(),
                t.id == "airceo",
                "{}",
                t.id
            );
        }
        super::super::theme::set_active(&Theme::hog());
    }
}
