//! Geometry in egui points. A vertical half-screen gets a different reading
//! order from a landscape display. No monitor names, DPI or pixel assumptions.
use eframe::egui::{Rect, Vec2, pos2, vec2};
use hogwatch_engine::dashboard::{Panel, Tile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    FullHd,
    Qhd,
    UltraHd,
    HalfQhd,
    HalfUltraHd,
    Wide,
    Compact,
}

#[derive(Debug)]
pub(super) struct Grid {
    pub format: Format,
    pub scale: f32,
    pub gap: f32,
    pub head: f32,
}

impl Grid {
    pub fn new(size: Vec2) -> Self {
        use Format::*;
        let (w, h) = (size.x, size.y);
        // At 150% scaling a vertical half of a 1440p desktop is about
        // 853 x 960 points before window chrome. Keep both columns in view.
        let (format, k) = if w >= 800. && h >= 840. && h > w * 1.025 {
            if w >= 1660. && h >= 1810. {
                (HalfUltraHd, (w / 1320.).min(h / 1480.))
            } else {
                (HalfQhd, (w / 1280.).min(h / 1440.))
            }
        } else if w < 940. || h < 580. {
            (Compact, 0.9)
        } else if w > h * 2.25 {
            (Wide, (h / 790.).min(w / 2400.))
        } else if w >= 3120. && h >= 1640. {
            (UltraHd, (w / 2210.).min(h / 1240.))
        } else if w >= 2180. && h >= 1170. {
            (Qhd, (w / 2048.).min(h / 1152.))
        } else {
            (FullHd, (w / 1840.).min(h / 1035.))
        };
        let scale = k.clamp(0.86, 2.4);
        Self {
            format,
            scale,
            gap: (14. * scale).round(),
            head: (52. * scale.min(1.55)).round(),
        }
    }

    pub fn plan(&self, r: Rect, tiles: &[Tile], panels: &[Panel]) -> Plan {
        let k = self.scale;
        let gap = self.gap;
        let compact = self.format == Format::Compact;
        let portrait = matches!(self.format, Format::HalfQhd | Format::HalfUltraHd);
        let short = self.format == Format::Wide || r.height() < 765. * k;
        let mut cards = Vec::new();
        let mut panes = Vec::new();
        let mut area = r;
        if !tiles.is_empty() {
            let cols = if compact && r.width() / k < 965. && tiles.len() > 2 {
                2
            } else {
                tiles.len()
            };
            let rows = tiles.len().div_ceil(cols);
            let base = if portrait && r.height() >= 1100. * k {
                174.
            } else if portrait || short || compact {
                122.
            } else {
                181.
            };
            let h = if panels.is_empty() {
                ((r.height() + gap) / rows as f32 - gap).max(base * k)
            } else {
                (base * k).round()
            };
            for chunk in tiles.chunks(cols) {
                let line = Rect::from_min_size(area.min, vec2(area.width(), h));
                cards.extend(chunk.iter().copied().zip(split(
                    line,
                    &vec![1.; chunk.len()],
                    gap,
                    true,
                )));
                area.min.y += h + gap;
            }
        }
        use Panel::*;
        let include = |p: &Panel| panels.contains(p);
        let mut total = area.bottom();
        if compact {
            for &p in panels {
                let h = if p == Hardware { 420. } else { 290. };
                let rect = Rect::from_min_size(area.min, vec2(area.width(), h * k));
                panes.push((p, rect));
                area.min.y = rect.bottom() + gap;
                total = total.max(rect.bottom());
            }
        } else if portrait || area.width() < 1320. * k {
            // Left column prioritizes agent sessions, right keeps hardware
            // visible. The processor map and alert list span the lower band.
            let left: Vec<_> = [Agents, Workloads].into_iter().filter(include).collect();
            let top_present = !left.is_empty() || include(&Hardware);
            let bottom: Vec<_> = [Cores, Alerts].into_iter().filter(include).collect();
            let (top, lower) = if !bottom.is_empty() && top_present {
                let rects = split(area, &[0.68, 0.32], gap, false);
                (rects[0], rects[1])
            } else {
                (area, area)
            };
            let left_area = if include(&Hardware) && !left.is_empty() {
                let cols = split(top, &[0.55, 0.45], gap, true);
                panes.push((Hardware, cols[1]));
                cols[0]
            } else {
                if include(&Hardware) {
                    panes.push((Hardware, top));
                }
                top
            };
            stack(&mut panes, &left, left_area, gap);
            panes.extend(bottom.iter().copied().zip(split(
                lower,
                &vec![1.; bottom.len()],
                gap,
                true,
            )));
        } else {
            let mut cols: Vec<(f32, Vec<Panel>)> = Vec::new();
            for (weight, candidates) in [
                (0.425, &[Agents, Workloads][..]),
                (0.255, &[Cores, Alerts][..]),
                (0.32, &[Hardware][..]),
            ] {
                let shown: Vec<_> = candidates.iter().copied().filter(include).collect();
                if !shown.is_empty() {
                    cols.push((weight, shown));
                }
            }
            if self.format == Format::Wide
                && cols
                    .first()
                    .is_some_and(|(_, p)| p.as_slice() == [Agents, Workloads])
            {
                cols.remove(0);
                cols.insert(0, (0.35, vec![Workloads]));
                cols.insert(0, (0.35, vec![Agents]));
            }
            let weights: Vec<_> = cols.iter().map(|(n, _)| *n).collect();
            for ((_, group), rect) in cols.into_iter().zip(split(area, &weights, gap, true)) {
                stack(&mut panes, &group, rect, gap);
            }
        }
        Plan {
            cards,
            panes,
            height: total - r.top(),
        }
    }
}

pub(super) struct Plan {
    pub cards: Vec<(Tile, Rect)>,
    pub panes: Vec<(Panel, Rect)>,
    pub height: f32,
}

fn stack(out: &mut Vec<(Panel, Rect)>, list: &[Panel], r: Rect, gap: f32) {
    let weights: Vec<_> = list
        .iter()
        .map(|p| match p {
            Panel::Agents | Panel::Cores => 1.16,
            _ => 1.,
        })
        .collect();
    out.extend(list.iter().copied().zip(split(r, &weights, gap, false)));
}

fn split(r: Rect, weights: &[f32], gap: f32, horizontal: bool) -> Vec<Rect> {
    let sum: f32 = weights.iter().sum();
    let span = if horizontal { r.width() } else { r.height() };
    let free = span - weights.len().saturating_sub(1) as f32 * gap;
    let mut offset = 0.0f32;
    weights
        .iter()
        .map(|n| {
            let start = offset.round();
            offset += free * n / sum;
            let end = offset.round();
            offset += gap;
            if horizontal {
                Rect::from_min_max(
                    pos2(r.left() + start, r.top()),
                    pos2(r.left() + end, r.bottom()),
                )
            } else {
                Rect::from_min_max(
                    pos2(r.left(), r.top() + start),
                    pos2(r.right(), r.top() + end),
                )
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wall_and_split_layouts_reflow_every_panel_combination() {
        use Format::*;
        for (w, h, kind) in [
            (3840., 2160., UltraHd),
            (1920., 2160., HalfUltraHd),
            (2560., 1440., Qhd),
            (1280., 1440., HalfQhd),
            (1024., 1152., HalfQhd),
            (960., 1080., HalfQhd),
            (853., 960., HalfQhd),
            (824., 882., HalfQhd),
            (800., 840., HalfQhd),
            (944., 590., FullHd),
            (1920., 1080., FullHd),
            (2560., 720., Wide),
            (3840., 1080., Wide),
            (720., 520., Compact),
            (1240., 820., FullHd),
        ] {
            let grid = Grid::new(vec2(w, h));
            assert_eq!(grid.format, kind);
            let bounds = Rect::from_min_max(
                pos2(grid.gap, grid.head + grid.gap),
                pos2(w - grid.gap, h - grid.gap),
            );
            for bits in 0..32 {
                let panels: Vec<_> = Panel::ALL
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| bits & (1 << i) != 0)
                    .map(|(_, p)| p)
                    .collect();
                for n in 0..=4 {
                    let plan = grid.plan(bounds, &Tile::RESOURCES[..n], &panels);
                    assert_eq!(plan.panes.len(), panels.len());
                    if matches!(kind, HalfQhd | HalfUltraHd) {
                        assert!(plan.cards.iter().all(|(_, r)| r.top() == bounds.top()));
                    }
                    let sections: Vec<_> = plan
                        .panes
                        .iter()
                        .map(|(_, r)| r)
                        .chain(plan.cards.iter().map(|(_, r)| r))
                        .collect();
                    for (i, r) in sections.iter().enumerate() {
                        assert!(r.width() > 180. && r.height() >= 100., "{kind:?} {r:?}");
                        assert!(r.bottom() <= bounds.top() + plan.height + 1.);
                        if kind != Compact {
                            assert!(bounds.expand(1.).contains_rect(**r));
                        }
                        for other in &sections[..i] {
                            assert!(!r.intersects(**other));
                        }
                    }
                }
            }
        }
    }
}
