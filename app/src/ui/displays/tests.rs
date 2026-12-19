use super::*;
use egui::{Event, FullOutput, Pos2, RawInput, Shape};
use hogwatch_engine::displays::Area;

fn snapshot() -> Inventory {
    let screen = |number, name: &str, x, y, width, height| Display {
        number,
        name: name.to_owned(),
        active: true,
        primary: Some(number == 2),
        bounds: Some(Area {
            x,
            y,
            width,
            height,
        }),
        signal: Some([width, height]),
        ..Default::default()
    };
    Inventory {
        displays: vec![
            screen(1, "North", 1920, -450, 3840, 2160),
            screen(2, "West", 0, 0, 1920, 1080),
        ],
        ..Default::default()
    }
}

#[test]
fn map_preserves_offsets_and_avoids_overlapping_mirror_targets() {
    let mut data = snapshot();
    let mut mirrored = data.displays[1].clone();
    mirrored.number = 3;
    data.displays.push(mirrored);
    let view = Rect::from_min_size(pos2(70., 52.), vec2(600., 260.));
    let screens = projected(&data, view);
    assert_eq!(screens.len(), 2);
    let [(1, right), (2, left)] = screens[..] else {
        panic!("missing display")
    };
    assert!(view.contains_rect(left) && view.contains_rect(right));
    assert!(left.top() > right.top());
    assert!((left.right() - right.left()).abs() < 0.01);
    assert!((left.width() * 2. - right.width()).abs() < 0.01);
}

fn text_rect(output: &FullOutput, label: &str) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                Some(Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing control {label}"))
}

#[test]
fn map_selection_and_placement_use_independent_targets() {
    for (w, h) in [(684., 365.), (817., 812.), (1204., 672.)] {
        for room in [false, true] {
            let ctx = egui::Context::default();
            theme::apply(&ctx, &hogwatch_engine::theme::Theme::midnight());
            let mut view = DisplayView::capture(snapshot());
            let mut prefs = Preferences::default();
            // The menu may flip above its button into the header area.
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(w + 36., h + 155.));
            let mut draw = |view: &mut DisplayView, events| {
                let mut requested = None;
                let out = theme::headless(
                    &ctx,
                    RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                                left: 18,
                                right: 18,
                                top: 120,
                                bottom: 35,
                            }))
                            .show(ui, |ui| {
                                requested = view.show(ui, &mut prefs, room, [900., 675.]);
                            });
                    },
                );
                (out, requested)
            };
            let mut click = |view: &mut DisplayView, label| {
                // Give the grid and scroll area a full layout pass before hit testing.
                draw(view, vec![]);
                let (out, _) = draw(view, vec![]);
                let rect = text_rect(&out, label);
                assert!(screen.contains_rect(rect), "{label} outside {screen:?}");
                let pos = rect.center();
                let mut result = None;
                for pressed in [true, false] {
                    result = draw(
                        view,
                        vec![
                            Event::PointerMoved(pos),
                            Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    )
                    .1;
                }
                result
            };
            assert!(click(&mut view, "1").is_none());
            assert_eq!(view.selected, Some(1));
            assert!(click(&mut view, "2").is_none());
            assert_eq!(view.selected, Some(2));
            if h < 555. {
                assert!(click(&mut view, "Window placement").is_none());
                assert!(view.placement_tab);
            }
            let plan = click(&mut view, "Move now").expect("placement preview");
            assert_eq!(plan.display, if room { 1 } else { 2 });
            // With the default egui dropdown height, the last entry was
            // clipped at the bottom. All seven choices must be reachable.
            let active = if room { "Work area" } else { "Center" };
            assert!(click(&mut view, active).is_none());
            draw(&mut view, vec![]);
            let (menu, _) = draw(&mut view, vec![]);
            for choice in Position::ALL {
                let label = choice.label();
                let visible = menu.shapes.iter().any(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => {
                        let rect = Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect.expand(1.).contains_rect(rect) && screen.contains_rect(rect)
                    }
                    _ => false,
                });
                assert!(visible, "{label} clipped at {w}x{h}");
            }
            assert_eq!(
                prefs,
                Preferences::default(),
                "preview must not change preferences"
            );
        }
    }
}
