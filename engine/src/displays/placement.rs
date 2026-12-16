//! Deterministic placement in physical desktop coordinates. This module is
//! also used by the CLI preview. It has no window-system side effects.
use super::{Display, Inventory};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub fn valid(self) -> bool {
        (1..=65535).contains(&self.width)
            && (1..=65535).contains(&self.height)
            && self.x.checked_add_unsigned(self.width).is_some()
            && self.y.checked_add_unsigned(self.height).is_some()
    }

    pub fn contains(self, other: Self) -> bool {
        self.valid()
            && other.valid()
            && self.x <= other.x
            && self.y <= other.y
            && self.x + self.width as i32 >= other.x + other.width as i32
            && self.y + self.height as i32 >= other.y + other.height as i32
    }

    fn part(mut self, pos: Position) -> Self {
        match pos {
            Position::Left => self.width /= 2,
            Position::Right => {
                self.x += (self.width / 2) as i32;
                self.width -= self.width / 2;
            }
            Position::Top => self.height /= 2,
            Position::Bottom => {
                self.y += (self.height / 2) as i32;
                self.height -= self.height / 2;
            }
            _ => {}
        }
        self
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    #[default]
    Auto,
    Primary,
    Secondary,
    Largest,
    Screen {
        number: u32,
        model: Option<String>,
    },
}

impl Destination {
    pub fn for_display(d: &Display) -> Self {
        Self::Screen {
            number: d.number,
            model: d.model_key(),
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "auto" => Self::Auto,
            "primary" => Self::Primary,
            "secondary" => Self::Secondary,
            "largest" => Self::Largest,
            _ => Self::Screen {
                number: s.parse::<u32>().ok().filter(|n| *n > 0)?,
                model: None,
            },
        })
    }

    pub fn label(&self) -> String {
        match self {
            Self::Auto => "Automatic".into(),
            Self::Primary => "Primary".into(),
            Self::Secondary => "Secondary".into(),
            Self::Largest => "Largest".into(),
            Self::Screen { number, .. } => format!("Display {number}"),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    #[default]
    Center,
    Fill,
    Left,
    Right,
    Top,
    Bottom,
    Fullscreen,
}

impl Position {
    pub const ALL: [Self; 7] = [
        Self::Center,
        Self::Fill,
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
        Self::Fullscreen,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Center => "Center",
            Self::Fill => "Work area",
            Self::Left => "Left half",
            Self::Right => "Right half",
            Self::Top => "Top half",
            Self::Bottom => "Bottom half",
            Self::Fullscreen => "Full screen",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "center" => Self::Center,
            "fill" => Self::Fill,
            "left" => Self::Left,
            "right" => Self::Right,
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            "fullscreen" => Self::Fullscreen,
            _ => return None,
        })
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub monitor: Destination,
    pub position: Position,
}

/// A full-screen plan selects the monitor first, then requests native borderless
/// full screen. Every other mode targets the available work area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub display: u32,
    pub position: Position,
    pub outer: Area,
    pub scale_percent: u32,
    pub fallback: bool,
    pub expanded: bool,
}

impl Plan {
    // The preview and native viewport target the *outer* rectangle. Use the
    // same allowance in both directions so a different window border cannot
    // grow or shrink the saved size each time the dashboard reopens.
    const BORDER: [f32; 2] = [16., 40.];

    pub fn saved_size(outer: [f32; 2]) -> [f32; 2] {
        [
            (outer[0] - Self::BORDER[0]).max(720.),
            (outer[1] - Self::BORDER[1]).max(520.),
        ]
    }
}

impl Inventory {
    fn target(&self, dest: &Destination, room: bool) -> Option<(&Display, bool)> {
        let usable = || self.displays.iter().filter(|d| d.can_place());
        let primary = usable()
            .find(|d| d.primary == Some(true))
            .or_else(|| usable().find(|d| d.bounds.is_some_and(|r| r.x == 0 && r.y == 0)))
            .or_else(|| usable().next())?;
        let by_size = |d: &&Display| {
            let r = d.bounds.unwrap_or_default();
            (
                u64::from(r.width) * u64::from(r.height),
                std::cmp::Reverse(d.number),
            )
        };
        let secondary = usable()
            .filter(|d| d.bounds != primary.bounds)
            .max_by_key(by_size);
        let automatic = if room {
            secondary.unwrap_or(primary)
        } else {
            primary
        };
        let requested = match dest {
            Destination::Auto => Some(automatic),
            Destination::Primary => Some(primary),
            Destination::Secondary => secondary,
            Destination::Largest => usable().max_by_key(by_size),
            Destination::Screen { number, model } => {
                let mut candidates = usable().filter(|d| {
                    model
                        .as_ref()
                        .is_some_and(|key| d.model_key().as_ref() == Some(key))
                });
                usable()
                    .find(|d| d.number == *number && (model.is_none() || d.model_key() == *model))
                    .or_else(|| {
                        let d = candidates.next()?;
                        candidates.next().is_none().then_some(d)
                    })
            }
        };
        Some((requested.unwrap_or(automatic), requested.is_none()))
    }

    pub fn plan(&self, rule: &Rule, room: bool, size: [f32; 2]) -> Option<Plan> {
        let (d, fallback) = self.target(&rule.monitor, room)?;
        let bounds = d.bounds?;
        let work = d
            .work_area
            .filter(|r| bounds.contains(*r))
            .unwrap_or(bounds);
        let scale = d.scale_percent.unwrap_or(100).clamp(50, 800);
        let px = |points: f32| (points * scale as f32 / 100.).round() as u32;
        // Allow space for a decorated window's border and caption.
        let min_w = px(740.);
        let min_h = px(568.);
        let mut outer = work.part(rule.position);
        let mut expanded = false;
        match rule.position {
            Position::Fullscreen => outer = bounds,
            Position::Center => {
                outer.width = px(size[0] + Plan::BORDER[0]).max(min_w).min(work.width);
                outer.height = px(size[1] + Plan::BORDER[1]).max(min_h).min(work.height);
                outer.x += ((work.width - outer.width) / 2) as i32;
                outer.y += ((work.height - outer.height) / 2) as i32;
            }
            Position::Fill => {}
            _ if outer.width < min_w || outer.height < min_h => {
                expanded = true;
                outer = work;
            }
            _ => {}
        }
        Some(Plan {
            display: d.number,
            position: rule.position,
            outer,
            scale_percent: scale,
            fallback,
            expanded,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen(n: u32, x: i32, y: i32, width: u32, height: u32) -> Display {
        let a = Area {
            x,
            y,
            width,
            height,
        };
        Display {
            active: true,
            number: n,
            name: format!("Test {n}"),
            manufacturer_id: Some("ABC".into()),
            product_code: Some("1234".into()),
            primary: Some(n == 2),
            bounds: Some(a),
            work_area: Some(Area {
                height: height - 48,
                ..a
            }),
            ..Default::default()
        }
    }
    fn inventory() -> Inventory {
        Inventory {
            displays: vec![
                screen(1, 2560, -500, 3840, 2160),
                screen(2, 0, 0, 2560, 1440),
            ],
            ..Default::default()
        }
    }
    #[test]
    fn center_size_is_stable_when_reopening_at_different_scales() {
        let mut s = inventory();
        let size = [931., 613.];
        for scale in [100, 125, 150, 175, 200] {
            s.displays[1].scale_percent = Some(scale);
            let p = s.plan(&Rule::default(), false, size).unwrap();
            let saved = Plan::saved_size(
                [p.outer.width, p.outer.height].map(|v| v as f32 * 100. / scale as f32),
            )
            .map(f32::round);
            assert_eq!(saved, size);
            assert_eq!(s.plan(&Rule::default(), false, saved).unwrap(), p);
        }
    }

    #[test]
    fn split_respects_offset_primary_taskbar_and_scaling() {
        let mut s = inventory();
        let mut rule = Rule::default();
        let size = [1240., 820.];
        assert_eq!(s.plan(&rule, false, size).unwrap().display, 2);
        assert_eq!(s.plan(&rule, true, size).unwrap().display, 1);
        rule.position = Position::Right;
        assert_eq!(
            s.plan(&rule, true, size).unwrap().outer,
            Area {
                x: 4480,
                y: -500,
                width: 1920,
                height: 2112
            }
        );
        rule.position = Position::Fullscreen;
        assert_eq!(
            s.plan(&rule, true, size).unwrap().outer,
            s.displays[0].bounds.unwrap()
        );
        s.displays[1].scale_percent = Some(150);
        rule.position = Position::Left;
        assert_eq!(s.plan(&rule, false, size).unwrap().outer.width, 1280);
        rule.position = Position::Top;
        assert!(s.plan(&rule, false, size).unwrap().expanded);
    }
    #[test]
    fn preserve_model_across_renumbering_and_handle_mirrors_and_disconnects() {
        let mut s = inventory();
        let mut rule = Rule {
            monitor: Destination::for_display(&s.displays[0]),
            ..Default::default()
        };
        let size = [1000., 700.];
        s.displays[0].number = 3;
        assert_eq!(s.plan(&rule, false, size).unwrap().display, 3);
        s.displays[0].active = false;
        assert!(s.plan(&rule, false, size).unwrap().fallback);
        s.displays[0].active = true;
        s.displays[0].bounds = s.displays[1].bounds;
        rule.monitor = Destination::Secondary;
        assert!(s.plan(&rule, true, size).unwrap().fallback);
        assert_eq!(s.plan(&rule, true, size).unwrap().display, 2);
        assert!(Inventory::default().plan(&rule, false, size).is_none());
    }
    #[test]
    fn halves_cover_odd_negative_coordinate_work_areas_without_overlap() {
        let s = Inventory {
            displays: vec![screen(1, -3001, -111, 3001, 1711)],
            ..Default::default()
        };
        let get = |position| {
            s.plan(
                &Rule {
                    position,
                    ..Default::default()
                },
                false,
                [1200., 800.],
            )
            .unwrap()
            .outer
        };
        let l = get(Position::Left);
        let r = get(Position::Right);
        assert_eq!(l.x + l.width as i32, r.x);
        assert_eq!(r.x + r.width as i32, 0);
        assert_eq!(
            get(Position::Top).height + get(Position::Bottom).height,
            1711 - 48
        );
        for position in Position::ALL {
            assert!(s.displays[0].bounds.unwrap().contains(get(position)));
        }
        assert!(!Area { x: i32::MAX, ..l }.valid());
    }
}
