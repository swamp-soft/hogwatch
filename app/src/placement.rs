//! Position only Hogwatch's own viewport. A move is a one-shot request.
//! Do not pin the user to a monitor if they drag, resize or snap later.
use eframe::egui::{self, ViewportCommand};
use hogwatch_engine::displays::{Plan, Position};

pub fn initial(mut viewport: egui::ViewportBuilder, plan: Plan) -> egui::ViewportBuilder {
    let a = plan.outer;
    let factor = if cfg!(target_os = "macos") {
        1.
    } else {
        100. / plan.scale_percent as f32
    };
    // winit builds the first (hidden) window in logical coordinates. Correct
    // to physical pixels on Windows before the first frame becomes visible.
    viewport = viewport.with_position([a.x as f32 * factor, a.y as f32 * factor]);
    if plan.position != Position::Center {
        viewport = viewport.with_inner_size([
            (a.width as f32 * factor - 16.).max(320.),
            (a.height as f32 * factor - 40.).max(240.),
        ]);
    }
    viewport
}

#[derive(Debug)]
pub struct Pending {
    plan: Plan,
    restored_at: Option<hogwatch_engine::clock::Instant>,
}

impl Pending {
    pub fn new(plan: Plan) -> Self {
        Self {
            plan,
            restored_at: None,
        }
    }

    /// Leaving full screen and positioning must happen in different frames.
    /// A compositor may reject a restore request. Bound the wait in that case.
    pub fn apply(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
    ) -> Result<bool, &'static str> {
        let (full, max) = ctx.input(|i| {
            (
                i.viewport().fullscreen == Some(true),
                i.viewport().maximized == Some(true),
            )
        });
        if full || max {
            if let Some(start) = self.restored_at {
                if start.elapsed() > std::time::Duration::from_secs(2) {
                    return Err("Restore this window first, then place it again.");
                }
            } else {
                if full {
                    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                }
                if max {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
                }
                self.restored_at = Some(hogwatch_engine::clock::Instant::now());
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(35));
            return Ok(false);
        }
        let p = self.plan;
        #[cfg(windows)]
        native::place(frame, p)?;
        #[cfg(not(windows))]
        {
            let _ = frame;
            let scale = if cfg!(target_os = "macos") {
                1.
            } else {
                ctx.pixels_per_point()
            };
            let a = p.outer;
            let decorations = ctx
                .input(|i| {
                    let v = i.viewport();
                    Some(v.outer_rect?.size() - v.inner_rect?.size())
                })
                .unwrap_or_default()
                .max(egui::Vec2::ZERO);
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
                a.x as f32 / scale,
                a.y as f32 / scale,
            )));
            let size = egui::vec2(a.width as f32 / scale, a.height as f32 / scale) - decorations;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size.max(egui::vec2(320., 240.))));
        }
        if p.position == Position::Fullscreen {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
        }
        Ok(true)
    }
}

#[cfg(windows)]
mod native {
    use hogwatch_engine::displays::{Area, Plan};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowPos,
    };

    pub(super) fn place(frame: &eframe::Frame, plan: Plan) -> Result<(), &'static str> {
        let Ok(handle) = frame.window_handle() else {
            return Err("Window handle unavailable.");
        };
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return Err("Windows placement unavailable.");
        };
        let hwnd = HWND(raw.hwnd.get() as *mut _);
        // SAFETY: the borrowed handle comes from this still-live eframe window,
        // on its owning thread. It is never retained or sent to another thread.
        unsafe { set_bounds(hwnd, plan.outer) }
    }

    unsafe fn set_bounds(hwnd: HWND, area: Area) -> Result<(), &'static str> {
        if !area.valid() {
            return Err("Invalid display area.");
        }
        // SAFETY: caller supplies a live, owned window and validated coordinates.
        // No insertion handle is used and no activation or show flag is set.
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                area.x,
                area.y,
                area.width as i32,
                area.height as i32,
                SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
            )
        }
        .map_err(|_| "Windows could not move this window.")
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use hogwatch_engine::displays::{Destination, Inventory, Position, Rule};
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowRect, IsWindowVisible, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::w;

        /// Requires a Windows desktop. Never shows a window or moves any existing one.
        #[test]
        #[ignore = "exercises a hidden test window on the active desktop"]
        fn hidden_window_matches_monitor_plans() {
            let monitors = Inventory::probe();
            assert!(!monitors.displays.is_empty());
            // SAFETY: create our own hidden top-level STATIC on this test
            // thread. Keep it hidden, destroy it and restore the thread context.
            unsafe {
                let dpi = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let window = CreateWindowExW(
                    Default::default(),
                    w!("STATIC"),
                    w!("Placement check"),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    800,
                    600,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let mut tested = 0;
                for display in &monitors.displays {
                    for position in Position::ALL {
                        let rule = Rule {
                            position,
                            monitor: Destination::for_display(display),
                        };
                        let plan = monitors.plan(&rule, false, [1080., 720.]).unwrap();
                        assert_eq!(plan.display, display.number);
                        set_bounds(window, plan.outer).unwrap();
                        assert!(!IsWindowVisible(window).as_bool());
                        let mut rect = RECT::default();
                        GetWindowRect(window, &mut rect).unwrap();
                        let a = plan.outer;
                        assert_eq!(
                            (
                                rect.left,
                                rect.top,
                                rect.right - rect.left,
                                rect.bottom - rect.top
                            ),
                            (a.x, a.y, a.width as i32, a.height as i32)
                        );
                        tested += 1;
                    }
                }
                DestroyWindow(window).unwrap();
                if !dpi.0.is_null() {
                    SetThreadDpiAwarenessContext(dpi);
                }
                println!("{tested} placements verified with a hidden window");
            }
        }
    }
}
