//! Client-side title bar. Each app owns its header contents and declares
//! exactly which two pieces of unused space may move the window.
use eframe::egui::{
    self, Color32, CursorIcon, Id, PointerButton, Pos2, Rect, ResizeDirection as Edge, Sense,
    Stroke, StrokeKind, Ui, ViewportCommand as Cmd, pos2, vec2,
};

#[derive(Clone, Copy, Default)]
struct Mode {
    system: bool,
    native_hits: bool,
}

pub fn install(cc: &eframe::CreationContext<'_>, system: bool) {
    #[cfg(windows)]
    let native_hits = !system && windows_frame::attach(cc);
    #[cfg(not(windows))]
    let native_hits = false;
    configure(
        &cc.egui_ctx,
        egui::ViewportId::ROOT,
        system,
        Some(native_hits),
    );
}

fn frame_id(id: egui::ViewportId) -> Id {
    if id == egui::ViewportId::ROOT {
        Id::unique("window-frame")
    } else {
        Id::unique(("window-frame", id))
    }
}

/// Each viewport supplies its own decorations. The native Windows subclass
/// belongs to the root HWND for its full lifetime, including role changes.
/// Retain that capability when promoting a child to the original window.
pub(super) fn configure(
    ctx: &egui::Context,
    id: egui::ViewportId,
    system: bool,
    native_hits: Option<bool>,
) {
    ctx.data_mut(|data| {
        let mode = data.get_temp_mut_or_default::<Mode>(frame_id(id));
        mode.system = system;
        if let Some(attached) = native_hits {
            mode.native_hits = attached;
        }
    });
    #[cfg(windows)]
    if id == egui::ViewportId::ROOT {
        windows_frame::publish(None);
    }
}

pub struct Ink {
    pub text: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub danger: Color32,
    pub on_danger: Color32,
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct Regions {
    drag: [Rect; 2],
    maximize: Rect,
    scale: f32,
}

fn edge(rect: Rect, point: Pos2) -> Option<(Edge, CursorIcon)> {
    if !rect.contains(point) {
        return None;
    }
    let x = point.x - rect.left();
    let y = point.y - rect.top();
    let w = rect.width();
    let h = rect.height();
    if x.min(w - x).min(y).min(h - y) > 5.0 {
        return None;
    }
    Some(match (x < 10., x > w - 10., y < 10., y > h - 10.) {
        (true, _, true, _) => (Edge::NorthWest, CursorIcon::ResizeNwSe),
        (_, true, true, _) => (Edge::NorthEast, CursorIcon::ResizeNeSw),
        (true, _, _, true) => (Edge::SouthWest, CursorIcon::ResizeNeSw),
        (_, true, _, true) => (Edge::SouthEast, CursorIcon::ResizeNwSe),
        (true, ..) => (Edge::West, CursorIcon::ResizeHorizontal),
        (_, true, ..) => (Edge::East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (Edge::North, CursorIcon::ResizeVertical),
        _ => (Edge::South, CursorIcon::ResizeVertical),
    })
}

fn maximize(ui: &Ui, maximized: bool) {
    ui.ctx().send_viewport_cmd(Cmd::Maximized(!maximized));
}

fn client_hits(ui: &mut Ui, drag: [Rect; 2], maximized: bool) {
    let ctx = ui.ctx();
    let screen = ctx.content_rect();
    if !maximized
        && let Some((direction, cursor)) = ctx.pointer_hover_pos().and_then(|pos| edge(screen, pos))
    {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(Cmd::BeginResize(direction));
        }
        return;
    }
    for (i, rect) in drag.into_iter().enumerate() {
        if !rect.is_positive() {
            continue;
        }
        let id = Id::unique(("title-drag", i));
        let hit = ui.interact(rect, id, Sense::click_and_drag());
        if hit.double_clicked_by(PointerButton::Primary) {
            maximize(ui, maximized);
        } else if hit.drag_started_by(PointerButton::Primary) {
            ctx.send_viewport_cmd(Cmd::StartDrag);
        }
    }
}

pub fn title_bar(
    ui: &mut Ui,
    bar: Rect,
    ink: Ink,
    close_disabled_reason: Option<&str>,
    content: impl FnOnce(&mut Ui, Rect) -> [Rect; 2],
) {
    let id = frame_id(ui.ctx().viewport_id());
    let mode = ui
        .ctx()
        .data(|d| d.get_temp::<Mode>(id))
        .unwrap_or_default();
    let (fullscreen, maximized) = ui.input(|i| {
        (
            i.viewport().fullscreen == Some(true),
            i.viewport().maximized == Some(true),
        )
    });
    if mode.system || fullscreen {
        #[cfg(windows)]
        if mode.native_hits {
            windows_frame::publish(None);
        }
        content(ui, bar);
        return;
    }

    let width = if bar.width() < 750. { 40. } else { 46. };
    let start = bar.right() - width * 3.;
    let mut body = bar;
    body.max.x = start - 8.;
    let drag = content(ui, body);
    let cy = bar.center().y;
    ui.painter().vline(
        start - 1.,
        cy - 10. ..=cy + 10.,
        Stroke::new(1_f32, ink.line),
    );
    let button = |i: usize| {
        let x = start + width * i as f32;
        Rect::from_min_size(pos2(x, bar.top()), vec2(width, bar.height()))
    };
    let labels = [
        "Minimize",
        if maximized { "Restore" } else { "Maximize" },
        "Close",
    ];
    for (index, label) in labels.into_iter().enumerate() {
        let rect = button(index);
        let enabled = index != 2 || close_disabled_reason.is_none();
        let hit = ui.interact(
            rect,
            Id::unique(("window-command", index)),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        let hot = hit.hovered() || hit.has_focus() || hit.is_pointer_button_down_on();
        #[cfg(windows)]
        let hot = hot || (index == 1 && mode.native_hits && windows_frame::over_maximize());
        let mut color = ink.text;
        if !enabled {
            color = color.gamma_multiply(0.5);
        } else if hot {
            let fill = if index == 2 {
                color = ink.on_danger;
                ink.danger
            } else {
                ink.hover
            };
            ui.painter().rect_filled(rect, 0., fill);
        }
        glyph(ui, rect.center(), index, maximized, color);
        if enabled && hit.clicked() {
            match index {
                0 => ui.ctx().send_viewport_cmd(Cmd::Minimized(true)),
                1 => maximize(ui, maximized),
                _ => ui.ctx().send_viewport_cmd(Cmd::Close),
            }
        }
        hit.on_hover_text(if enabled {
            label
        } else {
            close_disabled_reason.unwrap_or(label)
        });
    }
    // A modal can overlap the header at minimum height. Its text input and
    // buttons must remain client targets, including under the snap hot spot.
    let modal = ui.ctx().memory(|memory| memory.top_modal_layer().is_some());
    if mode.native_hits {
        #[cfg(windows)]
        windows_frame::publish(Some(Regions {
            drag: if modal { [Rect::NOTHING; 2] } else { drag },
            maximize: if modal { Rect::NOTHING } else { button(1) },
            scale: ui.ctx().pixels_per_point(),
        }));
    } else if !modal {
        client_hits(ui, drag, maximized);
    }
}

fn glyph(ui: &Ui, center: Pos2, index: usize, maximized: bool, color: Color32) {
    let painter = ui.painter();
    let stroke = Stroke::new(1.2_f32, color);
    let point = |x, y| center + vec2(x, y);
    match index {
        0 => painter.hline(center.x - 5. ..=center.x + 5., center.y, stroke),
        1 if maximized => {
            painter.add(egui::Shape::line(
                vec![
                    point(-2., -3.),
                    point(-2., -5.),
                    point(5., -5.),
                    point(5., 2.),
                    point(3., 2.),
                ],
                stroke,
            ));
            painter.rect_stroke(
                Rect::from_two_pos(point(-5., -2.), point(2., 5.)),
                1.,
                stroke,
                StrokeKind::Middle,
            )
        }
        1 => painter.rect_stroke(
            Rect::from_center_size(center, vec2(10., 10.)),
            1.,
            stroke,
            StrokeKind::Middle,
        ),
        _ => {
            painter.line_segment([point(-5., -5.), point(5., 5.)], stroke);
            painter.line_segment([point(5., -5.), point(-5., 5.)], stroke)
        }
    };
}

#[cfg(windows)]
mod windows_frame {
    use super::{Edge, Regions, edge, pos2, vec2};
    use eframe::egui::Rect;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{InvalidateRect, ScreenToClient},
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                GetClientRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT,
                HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed, WM_MOUSEMOVE,
                WM_NCDESTROY, WM_NCHITTEST, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
            },
        },
    };

    // Only the root viewport is subclassed. Winit and the app render on the
    // same UI thread. Store values only, never a window handle or app pointer.
    thread_local! {
        static MAP: Cell<Option<Regions>> = const { Cell::new(None) };
        static HOT: Cell<bool> = const { Cell::new(false) };
    }
    const SUBCLASS: usize = 1;

    pub(super) fn attach(cc: &eframe::CreationContext<'_>) -> bool {
        let Ok(borrowed) = cc.window_handle() else {
            return false;
        };
        let RawWindowHandle::Win32(raw) = borrowed.as_raw() else {
            return false;
        };
        let hwnd = HWND(raw.hwnd.get() as *mut _);
        // SAFETY: cc lends this root window on its owning UI thread. The
        // callback is static, takes no user pointer and detaches on destruction.
        unsafe { SetWindowSubclass(hwnd, Some(procedure), SUBCLASS, 0).as_bool() }
    }

    pub(super) fn publish(map: Option<Regions>) {
        MAP.set(map);
        if map.is_none() {
            HOT.set(false);
        }
    }

    pub(super) fn over_maximize() -> bool {
        HOT.get()
    }

    fn hit(map: Regions, width: i32, height: i32, point: POINT, maximized: bool) -> u32 {
        let p = pos2(point.x as f32, point.y as f32) / map.scale;
        let bounds = Rect::from_min_size(
            Default::default(),
            vec2(width as f32, height as f32) / map.scale,
        );
        if !maximized && let Some((edge, _)) = edge(bounds, p) {
            return match edge {
                Edge::NorthWest => HTTOPLEFT,
                Edge::North => HTTOP,
                Edge::NorthEast => HTTOPRIGHT,
                Edge::East => HTRIGHT,
                Edge::SouthEast => HTBOTTOMRIGHT,
                Edge::South => HTBOTTOM,
                Edge::SouthWest => HTBOTTOMLEFT,
                Edge::West => HTLEFT,
            };
        }
        if map.maximize.contains(p) {
            HTMAXBUTTON
        } else if map.drag.iter().any(|r| r.contains(p)) {
            HTCAPTION
        } else {
            HTCLIENT
        }
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        match msg {
            WM_NCHITTEST => {
                if let Ok(Some(map)) = MAP.try_with(Cell::get) {
                    // WM_NCHITTEST carries signed screen coordinates. A display
                    // to the left of the primary can have a negative origin.
                    let mut pt = POINT {
                        x: lp.0 as i16 as i32,
                        y: (lp.0 >> 16) as i16 as i32,
                    };
                    let mut rc = RECT::default();
                    // SAFETY: Windows supplied the live HWND for this synchronous
                    // message. Both output buffers are initialized stack values.
                    unsafe {
                        if ScreenToClient(hwnd, &mut pt).as_bool()
                            && GetClientRect(hwnd, &mut rc).is_ok()
                        {
                            let result =
                                hit(map, rc.right, rc.bottom, pt, IsZoomed(hwnd).as_bool());
                            return LRESULT(result as isize);
                        }
                    }
                }
            }
            WM_NCMOUSEMOVE | WM_NCMOUSELEAVE | WM_MOUSEMOVE => {
                let over = msg == WM_NCMOUSEMOVE && wp.0 == HTMAXBUTTON as usize;
                if HOT.try_with(|c| c.replace(over) != over).unwrap_or(false) {
                    // SAFETY: the tracking request describes only this live
                    // window. Windows copies the local structure synchronously.
                    unsafe {
                        if over {
                            let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE | TME_NONCLIENT,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            });
                        }
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            WM_NCDESTROY => {
                let _ = MAP.try_with(|m| m.set(None));
                let _ = HOT.try_with(|h| h.set(false));
                // SAFETY: remove only the exact callback registered above.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(procedure), id);
                }
            }
            _ => {}
        }
        // SAFETY: forward the original message unchanged along this window's
        // subclass chain. Windows handles caption gestures and Snap Layouts.
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
    }

    /// Exercise the real subclass chain without displaying a window or sending user input.
    #[test]
    #[ignore = "requires a Windows desktop for a private hidden frame"]
    fn hidden_frame_routes_native_hits() {
        use windows::Win32::{
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, IsWindowVisible, SendMessageW, WS_OVERLAPPEDWINDOW,
            },
        };
        use windows::core::w;

        // SAFETY: create a private hidden HWND on this test thread. Keep the
        // window on that thread and destroy it after the synchronous queries.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("Frame hit test"),
                WS_OVERLAPPEDWINDOW,
                -910,
                -120,
                800,
                600,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        // SAFETY: this is the same static callback and ID used for live windows.
        assert!(unsafe { SetWindowSubclass(hwnd, Some(procedure), SUBCLASS, 0).as_bool() });
        let map = Regions {
            drag: [
                Rect::from_min_max(pos2(0., 0.), pos2(90., 48.)),
                Rect::NOTHING,
            ],
            maximize: Rect::from_min_max(pos2(620., 0.), pos2(666., 48.)),
            scale: 1.,
        };
        publish(Some(map));
        let query = |x, y| {
            let mut point = POINT { x, y };
            // SAFETY: the test owns hwnd and point is valid for this call. WM_NCHITTEST
            // takes a packed pair of coordinates and never a pointer to user data.
            unsafe {
                assert!(ClientToScreen(hwnd, &mut point).as_bool());
                let packed = ((point.y as u16 as u32) << 16) | point.x as u16 as u32;
                SendMessageW(hwnd, WM_NCHITTEST, None, Some(LPARAM(packed as isize))).0 as u32
            }
        };
        assert_eq!(query(10, 21), HTCAPTION);
        assert_eq!(query(144, 21), HTCLIENT);
        assert_eq!(query(641, 21), HTMAXBUTTON);
        assert_eq!(query(3, 3), HTTOPLEFT);
        publish(Some(Regions {
            drag: [Rect::NOTHING; 2],
            maximize: Rect::NOTHING,
            ..map
        }));
        assert_eq!(query(10, 21), HTCLIENT);
        assert_eq!(query(641, 21), HTCLIENT);
        // SAFETY: this test thread still owns hwnd. No other handles are touched.
        unsafe {
            assert!(!IsWindowVisible(hwnd).as_bool());
            DestroyWindow(hwnd).unwrap();
        }
        assert!(MAP.get().is_none());
    }

    #[test]
    fn scales_hit_targets_without_stealing_client_controls() {
        let map = Regions {
            drag: [
                Rect::from_min_max(pos2(0., 0.), pos2(80., 48.)),
                Rect::NOTHING,
            ],
            maximize: Rect::from_min_max(pos2(408., 0.), pos2(454., 48.)),
            scale: 1.5,
        };
        let pick = |x, y, zoomed| hit(map, 750, 600, POINT { x, y }, zoomed);
        assert_eq!(pick(75, 33, false), HTCAPTION);
        assert_eq!(pick(180, 33, false), HTCLIENT);
        assert_eq!(pick(640, 27, false), HTMAXBUTTON);
        assert_eq!(pick(740, 27, false), HTCLIENT);
        assert_eq!(pick(2, 2, false), HTTOPLEFT);
        assert_eq!(pick(749, 599, false), HTBOTTOMRIGHT);
        assert_eq!(pick(749, 599, true), HTCLIENT);
        assert_eq!(pick(640, 2, true), HTMAXBUTTON);
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;
    use egui::{Context, Event, RawInput, ViewportId};

    fn run(
        ctx: &Context,
        pos: Pos2,
        pressed: Option<bool>,
        max: bool,
        full: bool,
        busy: bool,
    ) -> Vec<Cmd> {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
            events: vec![Event::PointerMoved(pos)],
            ..Default::default()
        };
        let vp = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        vp.maximized = Some(max);
        vp.fullscreen = Some(full);
        if let Some(pressed) = pressed {
            input.events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut out = ctx.run_ui(input, |ui| {
            egui::Panel::top("frame-test")
                .exact_size(48.)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let ink = Ink {
                        text: Color32::WHITE,
                        hover: Color32::DARK_GRAY,
                        line: Color32::GRAY,
                        danger: Color32::RED,
                        on_danger: Color32::WHITE,
                    };
                    let reason = busy.then_some("Busy");
                    title_bar(ui, ui.max_rect(), ink, reason, |_, mut body| {
                        body.max.x = 250.;
                        [body, Rect::NOTHING]
                    });
                });
        });
        // Nothing paints in a test, so there is nowhere to upload the fonts to.
        out.textures_delta.clear();
        // The first frame also asks the system for its theme. These tests check the buttons.
        let commands = out.viewport_output[&ViewportId::ROOT].commands.iter();
        commands
            .filter(|c| !matches!(c, Cmd::SetTheme(_)))
            .cloned()
            .collect()
    }

    fn click(ctx: &Context, pos: Pos2, max: bool, full: bool, busy: bool) -> Vec<Cmd> {
        [None, Some(true), Some(false)]
            .into_iter()
            .flat_map(|pressed| run(ctx, pos, pressed, max, full, busy))
            .collect()
    }

    #[test]
    fn window_controls_request_only_the_intended_action() {
        for (x, max, want) in [
            (685., false, Cmd::Minimized(true)),
            (731., false, Cmd::Maximized(true)),
            (731., true, Cmd::Maximized(false)),
            (777., false, Cmd::Close),
        ] {
            let actions = click(&Context::default(), pos2(x, 24.), max, false, false);
            assert_eq!(actions, vec![want]);
        }
        let close = pos2(777., 24.);
        for (system, fullscreen, busy) in [
            (false, false, true),
            (false, true, false),
            (true, false, false),
        ] {
            let ctx = Context::default();
            ctx.data_mut(|d| {
                d.insert_temp(
                    Id::unique("window-frame"),
                    Mode {
                        system,
                        native_hits: false,
                    },
                )
            });
            assert!(click(&ctx, close, false, fullscreen, busy).is_empty());
        }
    }

    #[test]
    fn edges_drag_and_double_click_respect_window_state() {
        let ctx = Context::default();
        let title = pos2(120., 24.);
        assert!(click(&ctx, title, false, false, false).is_empty());
        assert_eq!(
            click(&ctx, title, false, false, false),
            vec![Cmd::Maximized(true)]
        );
        let ctx = Context::default();
        run(&ctx, title, None, false, false, false);
        run(&ctx, title, Some(true), false, false, false);
        assert_eq!(
            run(&ctx, pos2(160., 24.), None, false, false, false),
            vec![Cmd::StartDrag]
        );
        let corner = pos2(799., 599.);
        assert_eq!(
            click(&Context::default(), corner, false, false, false),
            vec![Cmd::BeginResize(Edge::SouthEast)]
        );
        assert!(click(&Context::default(), corner, true, false, false).is_empty());
        assert!(click(&Context::default(), corner, false, true, false).is_empty());
    }
}
