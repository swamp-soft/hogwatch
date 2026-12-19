//! The real Hogwatch desktop in a browser, showing the invented data from `hogwatch_engine::demo`.
//! Nothing is read from the visitor's computer and nothing leaves the page.
#![cfg(target_arch = "wasm32")]

use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use hogwatch_engine::clock::Instant;
use hogwatch_engine::dashboard::Layout;
use hogwatch_engine::demo;
use hogwatch_engine::model::Frame;
use hogwatch_engine::sampler::Command;
use hogwatch_engine::settings::Settings;
use hogwatch_engine::theme::ThemeRegistry;
use wasm_bindgen::prelude::*;

#[path = "../../app/src/placement.rs"]
#[allow(dead_code)]
mod placement;
#[path = "../../app/src/ui/mod.rs"]
#[allow(dead_code, unused_imports)]
mod ui;

/// What the page around the demo asked for since the last frame.
#[derive(Default)]
struct Requests {
    ctx: Option<egui::Context>,
    page: Option<String>,
    theme: Option<String>,
}

thread_local! {
    static REQUESTS: RefCell<Requests> = RefCell::default();
}

fn request(change: impl FnOnce(&mut Requests)) {
    REQUESTS.with_borrow_mut(|r| {
        change(r);
        if let Some(ctx) = &r.ctx {
            ctx.request_repaint();
        }
    });
}

/// Switch pages: dashboard, agents, room, sensors, io, memory, hardware, displays or configure.
#[wasm_bindgen]
pub fn show(page: String) {
    request(|r| r.page = Some(page));
}

#[wasm_bindgen]
pub fn set_theme(theme: String) {
    request(|r| r.theme = Some(theme));
}

#[wasm_bindgen]
pub async fn start(
    canvas: web_sys::HtmlCanvasElement,
    page: String,
    theme: String,
) -> Result<(), JsValue> {
    eframe::WebRunner::new()
        .start(
            canvas,
            eframe::WebOptions::default(),
            Box::new(move |cc| Ok(Box::new(Demo::new(cc, &page, &theme)))),
        )
        .await
}

struct Demo {
    app: ui::HogApp,
    slot: Arc<Mutex<Option<Arc<Frame>>>>,
    commands: Receiver<Command>,
    interval: Duration,
    paused: bool,
    /// Samples shown so far, and when the last one was.
    step: usize,
    last: Instant,
}

impl Demo {
    fn new(cc: &eframe::CreationContext<'_>, page: &str, theme: &str) -> Self {
        // The browser frames the page, so the app draws no window buttons.
        ui::chrome::install(cc, true);
        let themes = ThemeRegistry::load();
        let settings = Settings {
            interval: 1.,
            theme: themes.resolve(theme).id.clone(),
            ..Settings::default()
        };
        ui::theme::apply(&cc.egui_ctx, themes.resolve(&settings.theme));
        let interval = Duration::from_secs_f32(settings.interval);
        let slot = Arc::new(Mutex::new(Some(Arc::new(demo::frame(1)))));
        let (tx, commands) = mpsc::channel();
        let mut app = ui::HogApp::new(
            slot.clone(),
            tx,
            None,
            settings,
            themes,
            Layout::default(),
            None,
        )
        .with_demo();
        app.demo_page(page);
        REQUESTS.with_borrow_mut(|r| r.ctx = Some(cc.egui_ctx.clone()));
        Self {
            app,
            slot,
            commands,
            interval,
            paused: false,
            step: 0,
            last: Instant::now(),
        }
    }

    fn publish(&self) {
        let frame = demo::frame_at(self.step as u64 + 1, self.step);
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(frame));
    }

    fn tick(&mut self, ctx: &egui::Context) {
        loop {
            match self.commands.try_recv() {
                Ok(Command::SetInterval(every)) => self.interval = every,
                Ok(Command::SetPaused(paused)) => self.paused = paused,
                Ok(Command::RefreshNow) => self.publish(),
                Ok(Command::SetMinimized(_)) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if !self.paused && self.last.elapsed() >= self.interval {
            self.step += 1;
            self.last = Instant::now();
            self.app.demo_step(self.step);
            self.publish();
        }
        ctx.request_repaint_after(self.interval.saturating_sub(self.last.elapsed()));
    }
}

impl eframe::App for Demo {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, input);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(visuals)
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let (page, theme) = REQUESTS.with_borrow_mut(|r| (r.page.take(), r.theme.take()));
        if let Some(page) = page {
            self.app.demo_page(&page);
        }
        if let Some(theme) = theme {
            self.app.demo_theme(ui.ctx(), &theme);
        }
        self.tick(ui.ctx());
        self.app.ui(ui, frame);
    }
}
