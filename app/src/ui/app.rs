//! The hogwatch desktop window: header, responsive telemetry cards, collapsible/scrollable attention
//! strip, cached virtualized process tree table, detail drawer, and async PID-reuse-safe kill modal.

use hogwatch_engine::clock::Instant;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Key, Margin, Order, Rect, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use hogwatch_core::{OwnerKind, Role, Severity, ToolKind};
use hogwatch_engine::dashboard::{Layout, Panel, Start, Tile};
use hogwatch_engine::displays::{Inventory, Plan, Position};
use hogwatch_engine::fmt;
use hogwatch_engine::kill::{
    KillPlan, KillReport, Pick, can_kill, cannot_kill_reason, group_killable_counts,
    kill_plan_alert, kill_plan_group, kill_plan_many, kill_plan_proc, spawn_kill_worker,
};
use hogwatch_engine::model::{Frame, Group, HISTORY, Proc};
use hogwatch_engine::sampler::{Command, agent_name};
use hogwatch_engine::settings::{Settings, SortKey};
use hogwatch_engine::theme::{Theme, ThemeRegistry};

use super::theme::{self, alpha};
use super::widgets;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    All,
    Flagged,
    Kind(OwnerKind),
}

/// The category tabs in on-screen order, which Tab and Shift+Tab step through.
const TAB_ORDER: [Tab; 7] = [
    Tab::All,
    Tab::Flagged,
    Tab::Kind(OwnerKind::Agent),
    Tab::Kind(OwnerKind::Game),
    Tab::Kind(OwnerKind::App),
    Tab::Kind(OwnerKind::Background),
    Tab::Kind(OwnerKind::System),
];

fn step_tab(tab: Tab, step: i32) -> Tab {
    let n = TAB_ORDER.len() as i32;
    let i = TAB_ORDER.iter().position(|&t| t == tab).unwrap_or(0) as i32;
    TAB_ORDER[(i + step).rem_euclid(n) as usize]
}

/// What an alert click says when it had to widen the view to show the alert's row, naming only
/// what changed.
fn reveal_message(switched_tab: bool, cleared_filter: bool) -> Option<&'static str> {
    match (switched_tab, cleared_filter) {
        (true, true) => Some("Cleared the filter and switched to All to show the alert"),
        (true, false) => Some("Switched to All to show the alert"),
        (false, true) => Some("Cleared the filter to show the alert"),
        (false, false) => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Sel {
    Group(u64),
    Proc(u32, i64),
}

#[derive(Debug, Clone, Copy)]
enum Row {
    Group(usize),
    Proc { idx: usize, depth: u8 },
    Unattributed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowCacheKey {
    frame_seq: u64,
    sort: SortKey,
    desc: bool,
    avg_mode: bool,
    tab: Tab,
    filter_gen: u64,
    expanded_gen: u64,
}

enum DetailAction {
    Kill(KillPlan),
    Select(Sel, Option<u64>),
    Toast(String, bool),
}

const GROUP_H: f32 = 46.0;
const PROC_H: f32 = 28.0;
/// How long the End confirmation must have been on screen before Y or its button answers it.
const CONFIRM_DELAY: f64 = 0.2;
const INTERVALS: [(f32, &str); 4] = [(0.5, "0.5s"), (1.0, "1s"), (2.0, "2s"), (5.0, "5s")];

#[derive(Debug)]
pub struct HogApp {
    slot: Arc<Mutex<Option<Arc<Frame>>>>,
    cmd: Option<Sender<Command>>,
    sampler_thread: Option<JoinHandle<()>>,
    kill_tx: Sender<KillReport>,
    kill_rx: Receiver<KillReport>,
    frame: Option<Arc<Frame>>,
    paused: bool,
    paused_at: Option<String>,
    force_refresh: bool,
    minimized: bool,
    menu_open_last_frame: bool,
    interval: f32,
    sort: SortKey,
    desc: bool,
    avg_mode: bool,
    compact_cards: bool,
    tab: Tab,
    filter: String,
    filter_gen: u64,
    focus_filter: bool,
    /// Tab presses taken from the dashboard's input before egui could move focus with them.
    tab_steps: i32,
    /// What had the keyboard before this frame. egui takes it away on Esc before any page is drawn.
    had_focus: Option<Id>,
    /// A row an alert asked to show; the table widens the tab and filter only if it is hidden.
    reveal: Option<Sel>,
    expanded: HashSet<u64>,
    expanded_gen: u64,
    selected: Option<Sel>,
    /// Rows picked with Ctrl+click, Shift+click or Ctrl+A. Empty means `selected` alone is selected.
    multi: Vec<Sel>,
    /// Where a Shift+click or Shift+arrow range starts.
    anchor: Option<Sel>,
    /// The multi-selection a combined End plan came from, so it can be re-planned with children.
    kill_multi: Option<Vec<Sel>>,
    scroll_to: Option<Sel>,
    kill: Option<KillPlan>,
    /// The frame that last drew the End confirmation, and when it had first reached the screen.
    kill_shown: Option<(u64, Option<f64>)>,
    toast: Option<(String, Instant, bool)>,
    on_top: bool,
    alerts_open: bool,
    alerts_collapsed: bool,
    rows: Vec<Row>,
    row_cache: Option<RowCacheKey>,
    last_window_size: [f32; 2],
    pending_placement: Option<crate::placement::Pending>,
    window_position: Option<Position>,
    themes: ThemeRegistry,
    active_theme: Theme,
    oled_origin: Instant,
    layout: Layout,
    room: super::room::Room,
    management: Option<super::room::Management>,
    editor: Option<super::configure::Editor>,
    dock: Option<hogwatch_engine::sensors::Group>,
    sensor_focus: Option<String>,
    pub sensors: hogwatch_engine::sensors::Monitor,
    /// Network and disk counters and latency probes: the I/O page (F8) and tiles.
    pub io: hogwatch_engine::iostats::Monitor,
    io_page: super::iostats::Page,
    /// The Memory page (F9) covers the dashboard.
    memory_open: bool,
    /// Where invented I/O comes from, when this window shows invented data. Every number is then
    /// invented, so nothing reads this machine.
    demo: Option<hogwatch_engine::iostats::Demo>,
    setup: hogwatch_engine::sensors::setup::Setup,
    specs: hogwatch_engine::hardware::Inspector,
    qa: Option<super::qa::Qa>,
}

impl HogApp {
    pub fn new(
        slot: Arc<Mutex<Option<Arc<Frame>>>>,
        cmd: Sender<Command>,
        sampler_thread: Option<JoinHandle<()>>,
        settings: Settings,
        themes: ThemeRegistry,
        layout: Layout,
        plan: Option<Plan>,
    ) -> Self {
        let (kill_tx, kill_rx) = mpsc::channel();
        let active_theme = themes.resolve(&settings.theme).clone();
        Self {
            slot,
            cmd: Some(cmd),
            sampler_thread,
            kill_tx,
            kill_rx,
            frame: None,
            paused: false,
            paused_at: None,
            force_refresh: false,
            minimized: false,
            menu_open_last_frame: false,
            interval: settings.interval,
            sort: settings.sort,
            desc: settings.desc,
            avg_mode: settings.avg_mode,
            compact_cards: settings.compact_cards,
            tab: Tab::All,
            filter: String::new(),
            filter_gen: 0,
            focus_filter: false,
            tab_steps: 0,
            had_focus: None,
            reveal: None,
            expanded: HashSet::new(),
            expanded_gen: 0,
            selected: None,
            multi: Vec::new(),
            anchor: None,
            kill_multi: None,
            scroll_to: None,
            kill: None,
            kill_shown: None,
            toast: None,
            on_top: settings.on_top,
            alerts_open: false,
            alerts_collapsed: false,
            rows: Vec::with_capacity(512),
            row_cache: None,
            last_window_size: [settings.width, settings.height],
            pending_placement: plan.map(crate::placement::Pending::new),
            window_position: plan.map(|p| p.position),
            themes,
            active_theme,
            oled_origin: Instant::now(),
            sensor_focus: None,
            layout,
            room: Default::default(),
            management: None,
            editor: None,
            dock: None,
            sensors: Default::default(),
            io: Default::default(),
            io_page: Default::default(),
            memory_open: false,
            demo: None,
            setup: Default::default(),
            specs: Default::default(),
            qa: None,
        }
    }

    pub fn start_view(&mut self, start: Start) {
        self.room.open(start == Start::Room);
        self.sensors.open = start == Start::Sensors;
        if start == Start::Agents {
            self.tab = Tab::Kind(OwnerKind::Agent);
        }
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.paused_at = self.paused.then(fmt::local_hms);
        self.send_cmd(Command::SetPaused(self.paused));
    }

    fn toggle_fullscreen(ctx: &egui::Context) {
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
    }

    /// Open the Memory page (F9).
    pub fn show_memory(&mut self) {
        self.room.open(false);
        self.sensors.open = false;
        self.dock = None;
        self.io.open = false;
        self.memory_open = true;
    }

    pub fn show_specs(&mut self, page: hogwatch_engine::hardware::Page) {
        if self.kill.is_none() && self.management.is_none() && self.editor.is_none() {
            self.room.lock();
            self.specs.open(page);
        }
    }

    /// Opening the coverage dialog never requests elevation.
    pub fn sensor_setup(&mut self) {
        self.room.lock();
        self.setup.open();
    }

    /// Opens the I/O page in place of the process table, sensors or the Situation Room.
    pub fn open_io(&mut self) {
        self.io.open = true;
        self.memory_open = false;
        self.sensors.open = false;
        self.dock = None;
        if self.room.open {
            self.room.open(false);
        }
    }

    /// Saves layout edits made outside the Configure dialog. QA runs never write settings.
    fn save_layout(&mut self, original: &Layout) {
        if self.qa.is_some() {
            return;
        }
        if let Err(e) = self.layout.save_edits(original) {
            self.set_toast(format!("Could not save layout. {e}"), false);
        }
    }

    pub fn configure(&mut self) {
        if self.kill.is_none() {
            self.room.lock();
            self.editor = Some(super::configure::Editor::new(
                &self.layout,
                self.compact_cards,
            ));
        }
    }

    pub fn display_settings(&mut self, capture: Option<Inventory>) {
        self.configure();
        if let Some(editor) = self.editor.as_mut() {
            editor.displays(capture);
        }
    }

    fn queue_placement(&mut self, plan: Plan, ctx: &egui::Context) {
        if self.qa.is_none() {
            self.pending_placement = Some(crate::placement::Pending::new(plan));
            self.window_position = Some(plan.position);
            ctx.request_repaint();
        }
    }

    fn remember_size(&self) -> bool {
        !self.room.open && matches!(self.window_position, None | Some(Position::Center))
    }

    fn save_settings(&self) {
        if self.qa.is_some() {
            return;
        }
        // A concurrently running room or snapped view must not overwrite the
        // dashboard's latest window dimensions when it closes.
        let [width, height] = if !self.remember_size() {
            let latest = Settings::load();
            [latest.width, latest.height]
        } else {
            self.last_window_size
        };
        Settings {
            interval: self.interval,
            avg_mode: self.avg_mode,
            sort: self.sort,
            desc: self.desc,
            on_top: self.on_top,
            compact_cards: self.compact_cards,
            width,
            height,
            theme: self.active_theme.id.clone(),
        }
        .save();
    }

    fn select_theme(&mut self, ctx: &egui::Context, id: &str) {
        let next = self.themes.resolve(id).clone();
        if next.id == self.active_theme.id {
            return;
        }
        let logo = theme::airceo_logo();
        self.active_theme = next;
        self.oled_origin = Instant::now();
        theme::apply_visuals(ctx, &self.active_theme);
        if theme::airceo_logo() != logo {
            ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(std::sync::Arc::new(
                super::widgets::app_icon(),
            ))));
        }
        self.save_settings();
        let msg = if self.active_theme.oled_shift {
            format!(
                "Theme: {} (OLED burn-in shift every {}s)",
                self.active_theme.name, self.active_theme.shift_interval_secs
            )
        } else {
            format!("Theme: {}", self.active_theme.name)
        };
        self.set_toast(msg, true);
    }

    /// Reserve an invariant `2r` px pure-black margin around the viewport and smoothly glide the
    /// entire UI across `[0..=2r, 0..=2r]` by 1 pixel per interval so no static border or text
    /// baseline stays locked on the same OLED subpixels.
    fn apply_oled_shift(&self, ui: &mut egui::Ui) -> Option<(u8, u8)> {
        let ctx = &ui.ctx().clone();
        if !self.active_theme.oled_shift {
            return None;
        }
        let elapsed = self.oled_origin.elapsed().as_secs();
        let (dx, dy) = self.active_theme.pixel_shift_px(elapsed);
        let span = self.active_theme.shift_radius_px.clamp(1, 6) * 2;
        let bg = theme::bg();
        let empty = egui::Frame::new().fill(bg).inner_margin(Margin::ZERO);
        if dy > 0 {
            egui::Panel::top("oled-shift-top")
                .exact_size(dy as f32)
                .show_separator_line(false)
                .frame(empty)
                .show(ui, |_| {});
        }
        if span > dy {
            egui::Panel::bottom("oled-shift-bot")
                .exact_size((span - dy) as f32)
                .show_separator_line(false)
                .frame(empty)
                .show(ui, |_| {});
        }
        if dx > 0 {
            egui::Panel::left("oled-shift-left")
                .exact_size(dx as f32)
                .resizable(false)
                .show_separator_line(false)
                .frame(empty)
                .show(ui, |_| {});
        }
        if span > dx {
            egui::Panel::right("oled-shift-right")
                .exact_size((span - dx) as f32)
                .resizable(false)
                .show_separator_line(false)
                .frame(empty)
                .show(ui, |_| {});
        }
        // Wake egui right when the next shift step arrives, even if live sampling is paused.
        let step = self.active_theme.shift_interval_secs.clamp(10, 600) as u64;
        let rem = step - (elapsed % step);
        ctx.request_repaint_after(Duration::from_secs(rem.max(1)));
        Some((dx, dy))
    }

    /// Show invented sensors and I/O beside the frames [`hogwatch_engine::demo::run`] publishes.
    pub fn with_demo(mut self) -> Self {
        hogwatch_engine::hardware::preset_brand(hogwatch_engine::demo::CPU);
        self.sensors.dashboard = hogwatch_engine::sensors::Dashboard::demo();
        let (io, source) = hogwatch_engine::iostats::Dashboard::demo();
        self.io.dashboard = io;
        self.demo = Some(source);
        self
    }

    /// Open a page by name for the web demo, closing whatever was open.
    #[cfg(target_arch = "wasm32")]
    pub fn demo_page(&mut self, page: &str) {
        self.specs.page = None;
        self.editor = None;
        self.kill = None;
        self.management = None;
        self.memory_open = false;
        self.io.open = false;
        self.tab = Tab::All;
        self.start_view(match page {
            "room" => Start::Room,
            "sensors" => Start::Sensors,
            "agents" => Start::Agents,
            _ => Start::Dashboard,
        });
        // The Agents page opens on a process tree. The others start folded.
        let first = hogwatch_engine::demo::frame(1).groups[0].key;
        self.expanded = (page == "agents").then_some(first).into_iter().collect();
        self.expanded_gen += 1;
        match page {
            "io" => self.open_io(),
            "memory" => self.show_memory(),
            "hardware" => self.show_specs(hogwatch_engine::hardware::Page::Overview),
            "displays" => self.display_settings(None),
            "configure" => self.configure(),
            _ => {}
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn demo_theme(&mut self, ctx: &egui::Context, id: &str) {
        self.select_theme(ctx, id);
    }

    /// Move the invented sensors and I/O to `step` seconds into the web demo.
    #[cfg(target_arch = "wasm32")]
    pub fn demo_step(&mut self, step: usize) {
        self.sensors.dashboard.demo_step(step);
        if let Some(source) = &mut self.demo {
            source.advance(&mut self.io.dashboard);
        }
    }

    pub fn with_qa(
        mut self,
        path: std::path::PathBuf,
        hold_frames: u32,
        panel: Option<super::qa::RoomPanel>,
    ) -> Self {
        let mut qa = super::qa::Qa::new(path, hold_frames);
        qa.panel = panel;
        self.qa = Some(qa);
        self
    }

    fn set_toast(&mut self, msg: impl Into<String>, ok: bool) {
        self.toast = Some((msg.into(), Instant::now(), ok));
    }

    /// Apply a click to the table's selection: a plain click selects one row, Ctrl toggles a row in
    /// the multi-selection, Shift selects the range from the anchor. A right-click keeps a
    /// multi-selection its row belongs to, so the menu can act on all of it.
    fn click_row(&mut self, f: &Frame, row: Row, mods: egui::Modifiers, secondary: bool) {
        let Some(sel) = row_to_sel(f, row) else {
            return;
        };
        if secondary {
            if !self.multi.contains(&sel) {
                self.multi.clear();
                self.anchor = Some(sel);
            }
        } else if mods.shift {
            let from = self.anchor.or(self.selected).unwrap_or(sel);
            self.anchor = Some(from);
            self.multi = range_sels(f, &self.rows, from, sel);
        } else if mods.command {
            if self.multi.is_empty()
                && let Some(cur) = self.selected
                && cur != sel
            {
                self.multi.push(cur);
            }
            if let Some(i) = self.multi.iter().position(|&s| s == sel) {
                // The deselected row stops being a target: the inspector, the arrows and the
                // range anchor move to the latest remaining pick, or to nothing.
                self.multi.remove(i);
                self.selected = self.multi.last().copied();
                self.anchor = self.selected;
                return;
            }
            self.multi.push(sel);
            self.anchor = Some(sel);
        } else {
            self.multi.clear();
            self.anchor = Some(sel);
        }
        self.selected = Some(sel);
    }

    /// Drop picks whose rows are gone: exited, filtered out, in another tab or in a closed group.
    /// An End never reaches a row the user cannot see.
    fn prune_multi(&mut self, f: &Frame) {
        if self.multi.is_empty() {
            return;
        }
        let visible: HashSet<Sel> = self.rows.iter().filter_map(|&r| row_to_sel(f, r)).collect();
        self.multi.retain(|s| visible.contains(s));
    }

    /// One End confirmation for the whole multi-selection.
    fn plan_selected(&mut self, f: &Frame, tree: bool) {
        // Plan from what is in view now, even before this frame's table has pruned the picks.
        self.prune_multi(f);
        let sels = self.multi.clone();
        let plan = kill_plan_many(f, &picks_of(f, &sels), tree);
        if !hogwatch_engine::WINDOWS {
            self.set_toast("Process management is read-only on this platform", false);
        } else if plan.targets.is_empty() {
            self.set_toast("Nothing selected can be ended (protected or exited)", false);
        } else {
            self.kill = Some(plan);
            self.kill_multi = Some(sels);
        }
    }

    fn send_cmd(&self, c: Command) {
        if let Some(tx) = &self.cmd {
            let _ = tx.send(c);
        }
    }

    /// QA capture: after a few real samples, open the busiest groups and the top alert, then screenshot.
    fn drive_qa(&mut self, ctx: &egui::Context, f: &Arc<Frame>) {
        let Some(qa) = self.qa.as_mut() else { return };
        let ptr = Arc::as_ptr(f) as usize;
        if ptr != qa.last_frame {
            qa.last_frame = ptr;
            qa.frames_seen += 1;
        }
        if !qa.prepared && qa.frames_seen >= 4 {
            qa.prepared = true;
            let mut order: Vec<usize> = (0..f.groups.len()).collect();
            order.sort_by(|&a, &b| f.groups[b].cpu_avg_10m.total_cmp(&f.groups[a].cpu_avg_10m));
            for &g in order.iter().take(2) {
                self.expanded.insert(f.groups[g].key);
            }
            if self.demo.is_some() {
                // Documentation shows the table, with the first agent open and nothing selected.
                self.expanded = HashSet::from([f.groups[0].key]);
            } else if let Some(a) = f.alerts.iter().find(|a| a.severity >= Severity::Warn) {
                self.expanded.insert(f.groups[a.group].key);
                if let Some(p) = a.proc_ {
                    self.selected = Some(Sel::Proc(f.procs[p].pid, f.procs[p].create_time));
                }
            }
            self.expanded_gen += 1;
        } else if qa.prepared && !qa.requested && qa.frames_seen >= qa.hold_frames.max(5) {
            qa.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(qa.screenshot()));
        }
        if let Some(result) = qa.take_result() {
            if let Err(e) = result {
                let _ = std::fs::write(qa.path.with_extension("err.txt"), e.to_string());
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if qa.requested {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
}

impl eframe::App for HogApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // The capture harness cannot operate controls, save settings or move
        // windows based on input received while a capture is in progress.
        if self.qa.is_some() {
            input.events.clear();
        }
        self.had_focus = ctx.memory(|m| m.focused());
        // On the process dashboard Tab steps through the category tabs, as in the terminal UI.
        // Left to egui it would focus a button, and a focused button takes Space and Enter.
        let dashboard =
            !self.overlay_open() && !Self::typing(ctx) && !egui::Popup::is_any_open(ctx);
        if !dashboard {
            self.tab_steps = 0;
        } else {
            input.events.retain(|e| match e {
                egui::Event::Key {
                    key: Key::Tab,
                    pressed,
                    modifiers,
                    ..
                } if !(modifiers.ctrl || modifiers.alt || modifiers.command) => {
                    if *pressed {
                        self.tab_steps += if modifiers.shift { -1 } else { 1 };
                    }
                    false
                }
                _ => true,
            });
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::bg().to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_settings();
        // Drop sender first so the sampler exits its recv_timeout immediately, then join with a
        // 2-second cap so a stalled PDH query can never leave the headless process holding the mutex.
        self.cmd.take();
        if let Some(h) = self.sampler_thread.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        if let Some(mut pending) = self.pending_placement.take() {
            match pending.apply(ctx, frame) {
                Ok(true) => {}
                Ok(false) => self.pending_placement = Some(pending),
                Err(msg) => self.set_toast(msg, false),
            }
        }
        // Track window size & minimized state for persistence and background CPU savings.
        let min_now = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if min_now != self.minimized {
            self.minimized = min_now;
            if min_now {
                self.room.lock();
                self.management = None;
                if self.room.open {
                    self.kill = None;
                }
            }
            self.send_cmd(Command::SetMinimized(min_now));
        }
        if !min_now
            && self.qa.is_none()
            && self.remember_size()
            && self.pending_placement.is_none()
            && !ctx.input(|i| {
                i.viewport().fullscreen.unwrap_or(false) || i.viewport().maximized.unwrap_or(false)
            })
        {
            let rect = ctx.content_rect();
            if rect.width() >= 720.0 && rect.height() >= 520.0 {
                self.last_window_size = if self.window_position == Some(Position::Center) {
                    let outer = ctx.input(|i| i.viewport().outer_rect).unwrap_or(rect);
                    Plan::saved_size((outer.size() * ctx.zoom_factor()).into())
                } else {
                    rect.size().into()
                };
            }
        }

        // Drain async kill results (allow one refresh even if paused so ended rows vanish).
        while let Ok(rep) = self.kill_rx.try_recv() {
            self.set_toast(rep.summary(), rep.is_ok());
            self.force_refresh = true;
        }

        // Freeze frame swaps while paused, while a kill modal is open, or while a right-click context
        // menu is open (prevents 1 Hz CPU re-sorting from dismissing open menus or shifting targets).
        if (!self.paused || self.force_refresh)
            && !self.menu_open_last_frame
            && !matches!(
                self.management,
                Some(super::room::Management::Processes { .. })
            )
            && self.kill.is_none()
            && let Some(f) = self.slot.lock().unwrap_or_else(|e| e.into_inner()).clone()
        {
            let changed = self.frame.as_ref().is_none_or(|cur| !Arc::ptr_eq(cur, &f));
            if changed {
                if self.expanded.len() > 256 {
                    let live: HashSet<u64> = f.groups.iter().map(|g| g.key).collect();
                    self.expanded.retain(|k| live.contains(k));
                    self.expanded_gen += 1;
                }
                self.frame = Some(f);
                self.force_refresh = false;
            }
        }
        self.menu_open_last_frame = false;

        let Some(f) = self.frame.clone() else {
            super::title::panel(ui, "", |_| {});
            egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("Taking the first samples…").color(theme::text2()))
                });
            });
            return;
        };

        if !self.sensors.open && !self.room.open && !self.io.open && !self.memory_open {
            self.ensure_rows(&f);
        }
        self.shortcuts(ctx, &f);
        self.specs.poll();
        if self.specs.busy() && self.specs.error.is_none() {
            ctx.request_repaint_after(Duration::from_millis(80));
        } else {
            self.drive_qa(ctx, &f);
        }
        let oled_offset = self.apply_oled_shift(ui);
        if self.specs.page.is_none() && (!self.room.open || self.editor.is_some()) {
            self.header(ui, &f, oled_offset);
            if self.specs.page.is_some() || (self.room.open && self.editor.is_none()) {
                // These pages own their header. Start a clean layout pass instead
                // of drawing two sets of caption buttons on the navigation click.
                ctx.request_discard("Switch to a page with its own title bar");
                if !ctx.will_discard() {
                    ctx.request_repaint();
                }
                return;
            }
        }
        let sampling = self.demo.is_none() && !self.paused && !self.minimized;
        let enabled = self.sensors.open
            || self.specs.page.is_some()
            || self.setup.is_open()
            || matches!(self.management, Some(super::room::Management::Fans(_)))
            || self.qa.as_ref().is_some_and(|qa| qa.panel.is_some())
            || self.layout.fan_count() > 0
            || self.editor.is_some()
            || (self.layout.needs_sensors()
                && (!self.room.open || self.layout.panel(Panel::Hardware)));
        let interval = Duration::from_secs_f32(self.interval);
        // Demo data stays as it is: an idle monitor keeps its numbers.
        self.sensors
            .tick(interval, !sampling, enabled || self.demo.is_some());
        self.setup.poll(&self.sensors.dashboard);
        if self.setup.pending() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        if enabled && sampling {
            ctx.request_repaint_after(
                self.sensors
                    .next_poll(Duration::from_secs_f32(self.interval)),
            );
        }
        // Counters run for the page and for tiles on the process dashboard. Probes run only while
        // the page or the Latency tile shows: they are the only traffic Hogwatch sends.
        // The Situation Room shows the network totals, never the probes. A page or dialog
        // drawn over the I/O page stops its probes until the page shows again.
        let covered = self.sensors.open
            || self.memory_open
            || self.specs.page.is_some()
            || self.editor.is_some();
        let page = self.io.open && !covered && !self.room.open;
        let io_enabled = page || (!covered && self.layout.needs_io());
        let io_probe = page || (!covered && !self.room.open && self.layout.needs_probes());
        self.io.tick(
            interval,
            !sampling,
            io_enabled || self.demo.is_some(),
            io_probe,
            self.layout.probe_targets(),
        );
        if io_enabled && sampling {
            ctx.request_repaint_after(self.io.next_poll(interval));
        }
        if self.specs.page.is_some() {
            super::specs::show(ui, &mut self.specs, &f, &self.sensors, self.paused);
            return;
        }
        let room = self.room.open && self.editor.is_none();
        let layout = self.editor.as_ref().map_or(&self.layout, |e| &e.layout);
        if self.kill.is_none() && self.management.is_none() {
            if self.editor.as_ref().is_none_or(|e| e.editing_sensors())
                && (!room || layout.panel(Panel::Hardware))
                && let Some(gap) = layout.sensor_gap(
                    &self.sensors.dashboard,
                    self.sensors.open && self.editor.is_none(),
                )
            {
                super::sensor_setup::notice(
                    ui,
                    gap,
                    &self.sensors,
                    &mut self.setup,
                    room,
                    self.paused,
                );
            }
            if self.setup.is_open() {
                self.room.lock();
                let approved =
                    super::sensor_setup::dialog(ctx, &self.sensors, &mut self.setup, self.paused);
                if approved && self.qa.is_none() {
                    self.setup.confirm(&self.sensors.dashboard, self.paused);
                }
            }
        }
        if let Some(editor) = &mut self.editor {
            use super::configure::Outcome;
            match editor.show(
                ui,
                &f,
                &self.sensors,
                self.paused,
                self.room.open,
                self.last_window_size,
            ) {
                Outcome::Editing => {}
                Outcome::Cancel => self.editor = None,
                Outcome::Place(plan) => self.queue_placement(plan, ctx),
                Outcome::Apply => {
                    let room = self.room.open;
                    let changed =
                        editor.layout.displays.rule(room) != self.layout.displays.rule(room);
                    if self.qa.is_some() || !editor.save(&self.layout) {
                        return;
                    }
                    self.layout = editor.layout.clone();
                    self.compact_cards = editor.compact;
                    self.dock = None;
                    self.editor = None;
                    if changed
                        && let Some(p) = Inventory::probe().plan(
                            self.layout.displays.rule(room),
                            room,
                            self.last_window_size,
                        )
                    {
                        self.queue_placement(p, ctx);
                    }
                }
            }
            return;
        }
        if self.room.open {
            self.show_room(ui, &f);
            return;
        }
        let wide = ctx.content_rect().width() >= 1120. && ctx.content_rect().height() >= 650.;
        if self.sensors.open {
            super::sensors::show(
                ui,
                &mut self.sensors,
                self.paused,
                &mut self.sensor_focus,
                &self.layout,
                &mut self.setup,
                &mut self.specs,
            );
            return;
        }
        if self.io.open {
            use super::iostats::Action;
            match super::iostats::show(
                ui,
                &mut self.io,
                &self.layout,
                &mut self.io_page,
                self.paused,
            ) {
                Action::Stay => {}
                Action::Add(target) => {
                    let original = self.layout.clone();
                    match self.layout.add_probe_target(&target) {
                        Ok(()) => {
                            self.io_page.draft.clear();
                            self.io_page.error = None;
                            self.save_layout(&original);
                        }
                        Err(why) => self.io_page.error = Some(why.into()),
                    }
                }
                Action::Remove(index) => {
                    let original = self.layout.clone();
                    self.layout.remove_probe_target(index);
                    self.save_layout(&original);
                }
            }
            self.toast_overlay(ctx);
            return;
        }
        if self.memory_open {
            super::memory::show(ui, &f, self.paused, self.interval);
            return;
        }
        self.cards(ui, &f);
        let compact = self.compact_cards || ctx.content_rect().height() < 740.;
        if super::iostats::overview(ui, &self.layout, &self.io, compact) && self.kill.is_none() {
            self.open_io();
        }
        if let Some((group, id)) =
            super::sensors::overview(ui, &self.layout, &self.sensors, compact, self.dock)
            && self.kill.is_none()
        {
            self.sensor_focus = Some(id);
            if wide {
                self.dock = (self.dock != Some(group)).then_some(group);
            } else {
                self.sensors.open = true;
                self.sensors.dashboard.filter = Some(group);
            }
        }
        if !wide {
            self.dock = None;
        }
        if let Some(group) = self.dock {
            use super::sensors::DockAction;
            match super::sensors::dock(
                ui,
                group,
                &self.sensors.dashboard,
                &self.layout,
                &mut self.sensor_focus,
            ) {
                DockAction::Close => self.dock = None,
                DockAction::Expand => {
                    self.sensors.open = true;
                    self.sensors.dashboard.filter = Some(group);
                    self.dock = None;
                }
                DockAction::Stay => {}
            }
        }
        self.attention(ui, &f);
        self.detail(ui, &f);
        self.table(ui, &f);
        self.kill_modal(ctx, &f);
        self.toast_overlay(ctx);
    }
}

// ------------------------------------------------------------------------------------------------
// Keyboard navigation & shortcuts
// ------------------------------------------------------------------------------------------------
impl HogApp {
    fn filter_id() -> Id {
        Id::unique("hogwatch-filter-box")
    }

    /// A dialog or full view covers the process dashboard. Its own controls keep keyboard focus.
    fn overlay_open(&self) -> bool {
        self.editor.is_some()
            || self.kill.is_some()
            || self.management.is_some()
            || self.room.open
            || self.sensors.open
            || self.io.open
            || self.memory_open
            || self.specs.page.is_some()
            || self.setup.is_open()
    }

    /// The user is typing: the filter or another text field has keyboard focus.
    fn typing(ctx: &egui::Context) -> bool {
        Self::takes_text(ctx, ctx.memory(|m| m.focused()))
    }

    fn takes_text(ctx: &egui::Context, focused: Option<Id>) -> bool {
        focused.is_some_and(|id| {
            id == Self::filter_id() || egui::TextEdit::load_state(ctx, id).is_some()
        })
    }

    fn show_room(&mut self, ui: &mut egui::Ui, f: &Frame) {
        let ctx = &ui.ctx().clone();
        use super::room::{Action, Management, Outcome, View};
        let view = View {
            frame: f,
            layout: &self.layout,
            monitor: &self.sensors,
            interval: self.interval,
            paused: self.paused,
            fullscreen: ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
            theme_name: &self.active_theme.name,
            io: self
                .layout
                .enabled(Tile::Network)
                .then_some(&self.io.dashboard),
        };
        let action = self.room.show(ui, view);
        if let Some(panel) = self.qa.as_ref().and_then(|qa| qa.panel) {
            if let Some(mut dialog) = Management::preview(panel, f, &self.layout) {
                let _ = dialog.show(ui, f, &self.sensors, &mut self.layout, self.paused, true);
            }
            return;
        }
        if self.kill.is_none() && self.management.is_none() && self.qa.is_none() {
            match action {
                Action::Stay => {}
                Action::Dashboard => self.room.open(false),
                Action::Configure => self.configure(),
                Action::Displays => self.display_settings(None),
                Action::Specs => self.show_specs(hogwatch_engine::hardware::Page::Overview),
                Action::Pause => self.toggle_pause(),
                Action::Theme => {
                    let id = self.themes.next_after(&self.active_theme.id).id.clone();
                    self.select_theme(ctx, &id);
                }
                Action::Fullscreen => Self::toggle_fullscreen(ctx),
                Action::Confirm(plan) => {
                    self.room.lock();
                    self.kill = Some(plan);
                }
                Action::Fans => {
                    self.management = Some(Management::fans(&self.layout));
                }
                Action::Processes(i) => {
                    self.management = Some(Management::processes(f, i));
                }
            }
        }
        if let Some(management) = &mut self.management {
            let outcome = management.show(
                ui,
                f,
                &self.sensors,
                &mut self.layout,
                self.paused,
                self.qa.is_some(),
            );
            if !matches!(outcome, Outcome::Stay) {
                self.management = None;
                self.room.lock();
                match outcome {
                    Outcome::Stay | Outcome::Cancel => {}
                    Outcome::Confirm(plan) => self.kill = Some(plan),
                    Outcome::Saved => self.set_toast("Fan alerts saved", true),
                    Outcome::Opened(message) => self.set_toast(message, true),
                }
            }
        }
        self.kill_modal(ctx, f);
        self.toast_overlay(ctx);
    }

    fn shortcuts(&mut self, ctx: &egui::Context, f: &Frame) {
        if self.management.is_some() {
            return;
        }
        if self.specs.page.is_some() {
            if ctx.input(|i| i.key_pressed(Key::F11)) {
                Self::toggle_fullscreen(ctx);
            }
            super::specs::key(ctx, &mut self.specs);
            return;
        }
        if self.setup.is_open() {
            if ctx.input(|i| i.key_pressed(Key::F4)) {
                self.setup.close();
            }
            return;
        }
        if self.kill.is_none() && self.editor.is_none() && ctx.input(|i| i.key_pressed(Key::F6)) {
            self.show_specs(hogwatch_engine::hardware::Page::Overview);
            return;
        }
        if self.kill.is_none() && self.editor.is_none() && ctx.input(|i| i.key_pressed(Key::F8)) {
            if self.io.open {
                self.io.open = false;
            } else {
                self.open_io();
            }
            return;
        }
        if self.kill.is_none() && self.qa.is_none() && ctx.input(|i| i.key_pressed(Key::F4)) {
            self.setup.open();
            return;
        }
        if self.kill.is_none() && ctx.input(|i| i.key_pressed(Key::F11)) {
            Self::toggle_fullscreen(ctx);
            return;
        }
        if self.kill.is_none() && ctx.input(|i| i.key_pressed(Key::F3)) {
            if let Some(editor) = &mut self.editor {
                editor.displays(None);
            } else {
                self.display_settings(None);
            }
            return;
        }
        if self.editor.is_some() {
            // Let the open menu handle Escape before discarding the draft.
            if ctx.input(|i| i.key_pressed(Key::Escape)) && !egui::Popup::is_any_open(ctx) {
                self.editor = None;
            }
            return;
        }
        if self.kill.is_none() && ctx.input(|i| i.key_pressed(Key::F2)) {
            self.configure();
            return;
        }
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        if esc && self.kill.is_none() && egui::Popup::is_any_open(ctx) {
            // Esc closes an open menu and nothing else.
            return;
        }
        let filter_id = Self::filter_id();
        let focused = if esc {
            self.had_focus
        } else {
            ctx.memory(|m| m.focused())
        };
        let filter_focused = focused == Some(filter_id);
        // Shortcuts switch off only while the user is typing. Any other focus (a button reached
        // with the keyboard) is dropped, so it can neither swallow the arrows nor take Space or
        // Enter as a click.
        // Dialogs and full views (the End confirmation, sensors, the Room) keep their focus.
        let wants_kb = Self::takes_text(ctx, focused);
        let dashboard = !self.overlay_open();
        if dashboard
            && !wants_kb
            && let Some(id) = ctx.memory(|m| m.focused())
        {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        let tab_steps = std::mem::take(&mut self.tab_steps);
        if tab_steps != 0 && dashboard {
            self.tab = step_tab(self.tab, tab_steps);
        }

        let mut cmd_f = false;
        let mut cmd_t = false;
        let mut down = false;
        let mut up = false;
        let mut right = false;
        let mut left = false;
        let mut enter = false;
        let mut delete = false;
        let mut shift = false;
        let mut space = false;

        ctx.input(|i| {
            cmd_f = i.modifiers.command && i.key_pressed(Key::F);
            cmd_t = i.modifiers.command && i.key_pressed(Key::T);
            shift = i.modifiers.shift;
            if !wants_kb && self.kill.is_none() {
                down = i.key_pressed(Key::ArrowDown);
                up = i.key_pressed(Key::ArrowUp);
                right = i.key_pressed(Key::ArrowRight);
                left = i.key_pressed(Key::ArrowLeft);
                enter = i.key_pressed(Key::Enter);
                delete = i.key_pressed(Key::Delete);
                space = i.key_pressed(Key::Space);
            }
        });

        if self.kill.is_none()
            && !wants_kb
            && ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::R))
        {
            self.room.open(!self.room.open);
            self.sensors.open = false;
            self.io.open = false;
            self.memory_open = false;
            self.dock = None;
            return;
        }
        if self.room.open {
            if self.kill.is_some() {
                if esc {
                    self.kill = None;
                    self.kill_multi = None;
                }
                return;
            }
            if space {
                self.toggle_pause();
            }
            if cmd_t {
                let id = self.themes.next_after(&self.active_theme.id).id.clone();
                self.select_theme(ctx, &id);
            }
            if esc {
                if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                    self.room.lock();
                    Self::toggle_fullscreen(ctx);
                } else {
                    self.room.escape();
                }
            }
            return;
        }
        if self.kill.is_none()
            && !wants_kb
            && ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::S))
        {
            self.dock = None;
            self.io.open = false;
            self.memory_open = false;
            self.sensors.toggle();
            return;
        }
        if self.sensors.open && esc {
            self.sensors.toggle();
            return;
        }
        if self.io.open && esc {
            // From the text box, Esc has only taken the keyboard away.
            if !wants_kb {
                self.io.open = false;
            }
            return;
        }
        if self.kill.is_none() && ctx.input(|i| i.key_pressed(Key::F9)) {
            if self.memory_open {
                self.memory_open = false;
            } else {
                self.show_memory();
            }
            return;
        }
        if self.memory_open && esc {
            self.memory_open = false;
            return;
        }
        if cmd_f && !self.sensors.open && !self.io.open && !self.memory_open {
            self.focus_filter = true;
        }
        if cmd_t {
            let next_id = self.themes.next_after(&self.active_theme.id).id.clone();
            self.select_theme(ctx, &next_id);
        }

        // Escape precedence: (1) close kill modal -> (2) clear/blur filter -> (3) close detail/selection.
        if esc {
            if self.kill.is_some() {
                self.kill = None;
                self.kill_multi = None;
            } else if !self.multi.is_empty() && !filter_focused {
                self.multi.clear();
            } else if filter_focused || !self.filter.is_empty() {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.filter_gen += 1;
                }
                if filter_focused {
                    ctx.memory_mut(|m| m.surrender_focus(filter_id));
                }
            } else if self.dock.is_some() {
                self.dock = None;
            } else if self.selected.is_some() {
                self.selected = None;
            }
            return;
        }

        if space {
            self.toggle_pause();
            return;
        }

        // The table is hidden on these pages, and its rows may be from an older frame.
        if self.sensors.open || self.io.open || self.memory_open {
            return;
        }
        if !wants_kb
            && self.kill.is_none()
            && ctx.input(|i| i.modifiers.command && i.key_pressed(Key::A))
        {
            self.multi = self.rows.iter().filter_map(|&r| row_to_sel(f, r)).collect();
            return;
        }
        if (down || up) && !self.rows.is_empty() {
            let cur = self
                .selected
                .and_then(|s| self.rows.iter().position(|&r| is_sel(f, r, s)));
            let next = match (cur, down) {
                (Some(i), true) => (i + 1).min(self.rows.len() - 1),
                (Some(i), false) => i.saturating_sub(1),
                (None, true) => 0,
                (None, false) => self.rows.len() - 1,
            };
            if let Some(sel) = row_to_sel(f, self.rows[next]) {
                // Shift+arrow extends a range from the anchor; a plain arrow selects one row.
                if shift {
                    let from = self.anchor.or(self.selected).unwrap_or(sel);
                    self.anchor = Some(from);
                    self.multi = range_sels(f, &self.rows, from, sel);
                } else {
                    self.multi.clear();
                    self.anchor = Some(sel);
                }
                self.selected = Some(sel);
                self.scroll_to = Some(sel);
            }
        } else if right || enter {
            if let Some(sel) = self.selected
                && let Some(ri) = self.rows.iter().position(|&r| is_sel(f, r, sel))
                && let Row::Group(gi) = self.rows[ri]
            {
                let k = f.groups[gi].key;
                if self.expanded.insert(k) {
                    self.expanded_gen += 1;
                } else if ri + 1 < self.rows.len()
                    && let Some(child_sel) = row_to_sel(f, self.rows[ri + 1])
                {
                    self.selected = Some(child_sel);
                    self.scroll_to = Some(child_sel);
                }
            }
        } else if left {
            if let Some(sel) = self.selected
                && let Some(ri) = self.rows.iter().position(|&r| is_sel(f, r, sel))
            {
                match self.rows[ri] {
                    Row::Group(gi) => {
                        if self.expanded.remove(&f.groups[gi].key) {
                            self.expanded_gen += 1;
                        }
                    }
                    Row::Proc { idx, .. } => {
                        let gk = f.groups[f.procs[idx].group].key;
                        self.selected = Some(Sel::Group(gk));
                        self.scroll_to = Some(Sel::Group(gk));
                    }
                    Row::Unattributed => {}
                }
            }
        } else if delete && self.multi.len() >= 2 {
            self.plan_selected(f, shift);
        } else if delete && let Some(sel) = self.multi.first().copied().or(self.selected) {
            match sel {
                Sel::Proc(pid, ct) => {
                    if let Some(idx) = f
                        .procs
                        .iter()
                        .position(|p| p.pid == pid && p.create_time == ct)
                    {
                        if can_kill(&f.procs[idx]) {
                            self.kill = Some(kill_plan_proc(f, idx, shift));
                        } else {
                            self.set_toast(cannot_kill_reason(&f.procs[idx]), false);
                        }
                    }
                }
                Sel::Group(k) => {
                    if let Some(gi) = f.groups.iter().position(|g| g.key == k) {
                        let plan = kill_plan_group(f, gi, false);
                        if plan.targets.is_empty() {
                            self.set_toast("Protected group (no killable processes)", false);
                        } else {
                            self.kill = Some(plan);
                        }
                    }
                }
            }
        }
    }

    // --------------------------------------------------------------------------------------------
    // Header
    // --------------------------------------------------------------------------------------------
    fn header(&mut self, ui: &mut egui::Ui, f: &Frame, oled_offset: Option<(u8, u8)>) {
        let ctx = &ui.ctx().clone();
        use super::title::{self, Symbol::*};
        let mut picked_theme = None;
        let page = if self.editor.is_some() {
            "Configure"
        } else if self.sensors.open {
            "Sensors"
        } else if self.io.open {
            "I/O"
        } else if self.memory_open {
            "Memory"
        } else {
            ""
        };
        title::panel(ui, page, |bar| {
            let w = bar.width();
            if bar
                .button(Pin, "", self.on_top, "Keep this window above others")
                .clicked()
            {
                self.on_top = !self.on_top;
                let level = if self.on_top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                };
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            }
            let name = &self.active_theme.name;
            let mut tip =
                format!("Theme {name} (Ctrl+T to cycle)\nOpen the list to choose a theme");
            if let Some((dx, dy)) = oled_offset {
                tip.push_str(&format!(
                    "\nOLED pixel shift ({dx}, {dy}) px every {}s",
                    self.active_theme.shift_interval_secs
                ));
            }
            let menu = bar.button(Theme, if w >= 1090. { name } else { "" }, false, &tip);
            egui::Popup::menu(&menu).show(|ui| {
                ui.set_min_width(184.);
                for t in self.themes.all() {
                    let suffix = if t.oled_shift {
                        "  [oled shift]"
                    } else if t.light {
                        "  [light]"
                    } else {
                        ""
                    };
                    if ui
                        .selectable_label(
                            t.id == self.active_theme.id,
                            format!("{}{suffix}", t.name),
                        )
                        .on_hover_text(&t.description)
                        .clicked()
                    {
                        picked_theme = Some(t.id.clone());
                        ui.close();
                    }
                }
            });
            bar.divider();
            if self.kill.is_none()
                && bar
                    .button(
                        Configure,
                        if w >= 900. { "Configure" } else { "" },
                        self.editor.is_some(),
                        "Configure panels and check availability (F2)",
                    )
                    .clicked()
                && self.editor.is_none()
            {
                self.configure();
            }
            if self.kill.is_none() && self.editor.is_none() {
                if bar
                    .button(
                        Displays,
                        if w >= 1080. { "Displays" } else { "" },
                        false,
                        "Monitor map and window placement (F3)",
                    )
                    .clicked()
                {
                    self.display_settings(None);
                }
                if !self.sensors.open
                    && bar
                        .button(
                            Specs,
                            if w >= 835. { "Specs" } else { "" },
                            false,
                            "CPU, GPU, board, memory and storage (F6)",
                        )
                        .clicked()
                {
                    self.show_specs(hogwatch_engine::hardware::Page::Overview);
                }
                let (icon, label) = if self.sensors.open {
                    (Dashboard, "Dashboard")
                } else {
                    (Sensors, "Sensors")
                };
                if bar
                    .button(
                        icon,
                        if w >= 666. { label } else { "" },
                        false,
                        "Switch between processes and hardware sensors (S)",
                    )
                    .clicked()
                {
                    self.dock = None;
                    self.io.open = false;
                    self.memory_open = false;
                    self.sensors.toggle();
                }
                if bar
                    .button(
                        Io,
                        if w >= 900. { "I/O" } else { "" },
                        self.io.open,
                        "Network and disk throughput, latency (F8)",
                    )
                    .clicked()
                {
                    if self.io.open {
                        self.io.open = false;
                    } else {
                        self.open_io();
                    }
                }
                let label = if w >= 1010. {
                    "Situation Room"
                } else if w >= 666. {
                    "Room"
                } else {
                    ""
                };
                if bar
                    .button(
                        Room,
                        label,
                        false,
                        "Situation Room (R). Toggle full screen with F11.",
                    )
                    .clicked()
                {
                    self.room.open(true);
                    self.dock = None;
                    self.sensors.open = false;
                    self.io.open = false;
                    self.memory_open = false;
                }
            }
            bar.divider();
            let details = format!(
                "Sample interval\nHogwatch uses {} CPU and {} private RAM.\nLast sample {:.1} ms (snapshot {:.1} ms, GPU counters {:.1} ms, window scan {:.1} ms, memory {:.1} ms).",
                fmt::cpu_pct(f.self_cpu, f.logical_cpus),
                fmt::bytes(f.self_mem),
                f.sample_cost.as_secs_f32() * 1000.,
                f.snap_cost.as_secs_f32() * 1000.,
                f.gpu_cost.as_secs_f32() * 1000.,
                f.hung_cost.as_secs_f32() * 1000.,
                f.memory_cost.as_secs_f32() * 1000.
            );
            let interval = bar.button(Clock, &format!("{}s", self.interval), false, &details);
            egui::Popup::menu(&interval).show(|ui| {
                ui.set_min_width(98.);
                for (secs, text) in INTERVALS {
                    if ui
                        .selectable_label((self.interval - secs).abs() < 1e-3, text)
                        .clicked()
                    {
                        self.interval = secs;
                        self.send_cmd(Command::SetInterval(Duration::from_secs_f32(secs)));
                        ui.close();
                    }
                }
            });
            let (icon, text) = if self.paused {
                (Play, "Resume")
            } else {
                (Pause, "Pause")
            };
            if bar
                .button(
                    icon,
                    if w >= 930. { text } else { "" },
                    self.paused,
                    "Pause or resume live updates (Space)",
                )
                .clicked()
            {
                self.toggle_pause();
            }
            bar.activity(self.paused, None);
            if self.paused {
                if let Some(at) = &self.paused_at {
                    bar.status(at, theme::text2(), false);
                }
            } else if !self.sensors.open {
                let m = &f.mem;
                bar.status(
                    &format!("{} processes", fmt::thousands(m.processes as u64)),
                    theme::text2(),
                    false,
                );
                bar.status(
                    &format!("{} threads", fmt::thousands(m.threads as u64)),
                    theme::text3(),
                    false,
                );
                if !cfg!(target_os = "macos") {
                    bar.status(
                        &format!("{} {}", fmt::thousands(m.handles as u64), fmt::HANDLE_UNIT),
                        theme::text3(),
                        false,
                    );
                }
            }
            if w >= 1230. {
                let own = format!(
                    "Self  {} · {} · {:.1} ms",
                    fmt::cpu_pct(f.self_cpu, f.logical_cpus),
                    fmt::bytes(f.self_mem),
                    f.sample_cost.as_secs_f32() * 1000.
                );
                bar.status(&own, theme::text3(), false);
            }
        });
        if let Some(id) = picked_theme {
            self.select_theme(ctx, &id);
        }
    }

    // --------------------------------------------------------------------------------------------
    // Cards (full 4-across / 2×2 or automatic compact 40 px bar when viewport height is tight)
    // --------------------------------------------------------------------------------------------
    fn cards(&mut self, ui: &mut egui::Ui, f: &Frame) {
        let ctx = &ui.ctx().clone();
        let vp_h = ctx.content_rect().height();
        let compact = self.compact_cards || vp_h < 740.0;
        let m = &f.mem;
        let used = m.phys_total.saturating_sub(m.phys_avail);
        let busy_cores = f.cpu * f.logical_cpus as f32;
        let gpu_ok = f.gpu.available;
        let count = self.layout.cards(f).count();
        if count == 0 {
            return;
        }
        let visible = |t: Tile| self.layout.enabled(t) && t.resource_available(f);
        let paging = f
            .memory
            .as_deref()
            .map(hogwatch_engine::memory::view::paging_tile)
            .unwrap_or_default();
        let open_tip = |t: Tile| {
            if t == Tile::Paging {
                "Open the memory page (F9)"
            } else {
                "Open hardware specifications (F6)"
            }
        };
        let mut target = None;

        egui::Panel::top("cards")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(theme::bg()).inner_margin(Margin {
                left: 16,
                right: 16,
                top: if compact { 8 } else { 12 },
                bottom: 4,
            }))
            .show(ui, |ui| {
                let gap = 10.0;
                if compact {
                    let w = ((ui.available_width() - gap * (count - 1) as f32) / count as f32)
                        .floor()
                        .max(120.0);
                    let items = [
                        (
                            "CPU",
                            format!("{:.1}%", f.cpu * 100.0),
                            f.cpu,
                            theme::cpu(),
                            format!(
                                "{} · {busy_cores:.1} of {} threads busy",
                                hogwatch_engine::hardware::short_brand(),
                                f.logical_cpus
                            ),
                        ),
                        (
                            "MEM",
                            fmt::bytes(used),
                            used as f32 / m.phys_total.max(1) as f32,
                            theme::ram(),
                            fmt::memory_capacity(m),
                        ),
                        (
                            "GPU",
                            if gpu_ok {
                                format!("{:.0}%", f.gpu.util)
                            } else {
                                "n/a".into()
                            },
                            f.gpu.util / 100.0,
                            theme::gpu(),
                            if gpu_ok {
                                f.gpu.adapter_name.clone()
                            } else {
                                "GPU counters unavailable".into()
                            },
                        ),
                        (
                            "VRAM",
                            if gpu_ok {
                                fmt::bytes(f.gpu.vram_used)
                            } else {
                                "n/a".into()
                            },
                            f.gpu.vram_used as f32 / f.gpu.vram_total.max(1) as f32,
                            theme::vram(),
                            if gpu_ok {
                                format!("of {} dedicated", fmt::bytes(f.gpu.vram_total))
                            } else {
                                String::new()
                            },
                        ),
                        (
                            "PAGING",
                            paging.value.clone(),
                            paging.level,
                            theme::warn(),
                            paging.detail.clone(),
                        ),
                    ];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for (tile, (lbl, val, frac, col, tip)) in
                            Tile::RESOURCES.into_iter().chain(Tile::EXTRAS).zip(items)
                        {
                            if !visible(tile) {
                                continue;
                            }
                            let (rect, resp) =
                                ui.allocate_exact_size(vec2(w, 38.0), Sense::click());
                            let p = ui.painter_at(rect);
                            p.rect_filled(rect, CornerRadius::same(8), theme::card());
                            p.rect_stroke(
                                rect,
                                CornerRadius::same(8),
                                Stroke::new(1.0_f32, theme::border()),
                                StrokeKind::Inside,
                            );
                            p.circle_filled(pos2(rect.left() + 12.0, rect.top() + 14.0), 3.0, col);
                            p.text(
                                pos2(rect.left() + 20.0, rect.top() + 14.0),
                                Align2::LEFT_CENTER,
                                lbl,
                                theme::semibold(11.0),
                                theme::text3(),
                            );
                            p.text(
                                pos2(rect.right() - 10.0, rect.top() + 14.0),
                                Align2::RIGHT_CENTER,
                                val,
                                theme::semibold(14.5),
                                theme::text(),
                            );
                            widgets::meter(
                                &p,
                                Rect::from_min_max(
                                    pos2(rect.left() + 10.0, rect.bottom() - 9.0),
                                    pos2(rect.right() - 10.0, rect.bottom() - 5.0),
                                ),
                                frac,
                                col,
                            );
                            if resp.clicked() {
                                target = Some(tile);
                            }
                            resp.on_hover_text(format!("{tip}\n{}", open_tip(tile)));
                        }
                    });
                    return;
                }

                let per_row = if ui.available_width() < 900.0 && count >= 4 {
                    count.div_ceil(2)
                } else {
                    count
                };
                let w =
                    ((ui.available_width() - gap * (per_row - 1) as f32) / per_row as f32).floor();
                let h = 104.0;
                let specs = [
                    CardSpec {
                        label: "CPU",
                        value: format!("{:.1}%", f.cpu * 100.0),
                        sub: format!(
                            "{} · {busy_cores:.1} of {} threads busy",
                            hogwatch_engine::hardware::short_brand(),
                            f.logical_cpus
                        ),
                        color: theme::cpu(),
                        hist: &f.history.cpu,
                        cores: Some(&f.per_core),
                    },
                    CardSpec {
                        label: "MEMORY",
                        value: fmt::bytes(used),
                        sub: fmt::memory_capacity(m),
                        color: theme::ram(),
                        hist: &f.history.ram,
                        cores: None,
                    },
                    CardSpec {
                        label: "GPU",
                        value: if gpu_ok {
                            format!("{:.0}%", f.gpu.util)
                        } else {
                            "n/a".into()
                        },
                        sub: if gpu_ok {
                            f.gpu.adapter_name.clone()
                        } else {
                            "GPU counters unavailable".into()
                        },
                        color: theme::gpu(),
                        hist: &f.history.gpu,
                        cores: None,
                    },
                    CardSpec {
                        label: "VRAM",
                        value: if gpu_ok {
                            fmt::bytes(f.gpu.vram_used)
                        } else {
                            "n/a".into()
                        },
                        sub: if gpu_ok {
                            format!("of {} dedicated", fmt::bytes(f.gpu.vram_total))
                        } else {
                            String::new()
                        },
                        color: theme::vram(),
                        hist: &f.history.vram,
                        cores: None,
                    },
                    CardSpec {
                        label: "PAGING",
                        value: paging.value.clone(),
                        sub: paging.detail.clone(),
                        color: theme::warn(),
                        hist: &paging.history,
                        cores: None,
                    },
                ];
                let specs: Vec<_> = Tile::RESOURCES
                    .into_iter()
                    .chain(Tile::EXTRAS)
                    .zip(specs)
                    .filter(|(tile, _)| visible(*tile))
                    .collect();
                for row in specs.chunks(per_row) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for (tile, c) in row {
                            if card(ui, vec2(w, h), c)
                                .on_hover_text(format!("{}\n{}", c.sub, open_tip(*tile)))
                                .clicked()
                            {
                                target = Some(*tile);
                            }
                        }
                    });
                    ui.add_space(if per_row < count { gap - 6.0 } else { 0.0 });
                }
            });
        if let Some(tile) = target {
            use hogwatch_engine::hardware::Page;
            self.show_specs(match tile {
                Tile::Paging => return self.show_memory(),
                Tile::Cpu => Page::Cpu,
                Tile::Memory => Page::Memory,
                Tile::Gpu | Tile::Vram => Page::Gpu,
                Tile::Sensor(_) | Tile::Network | Tile::Disk | Tile::Latency => Page::Overview,
            });
        }
    }

    // --------------------------------------------------------------------------------------------
    // Attention strip (collapsible, scrollable when expanded, inline batch End button)
    // --------------------------------------------------------------------------------------------
    fn attention(&mut self, ui: &mut egui::Ui, f: &Frame) {
        let ctx = &ui.ctx().clone();
        let shown: Vec<&hogwatch_engine::model::Alert> = f
            .alerts
            .iter()
            .filter(|a| a.severity >= Severity::Warn)
            .collect();
        if shown.is_empty() {
            return;
        }
        let crit = shown
            .iter()
            .filter(|a| a.severity == Severity::Critical)
            .count();
        let warn = shown.len() - crit;
        let accent = if crit > 0 {
            theme::crit()
        } else {
            theme::warn()
        };
        let vp_h = ctx.content_rect().height();
        let collapsed_cap = if vp_h < 620.0 {
            1
        } else if vp_h < 760. {
            2
        } else {
            3
        };

        egui::Panel::top("attention")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(theme::bg()).inner_margin(Margin {
                left: 16,
                right: 16,
                top: 4,
                bottom: 4,
            }))
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(theme::card())
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0_f32, alpha(accent, 0.35)))
                    .inner_margin(Margin {
                        left: 14,
                        right: 12,
                        top: 8,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        // Header row with counts + Show all / Hide toggles.
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Needs attention")
                                    .font(theme::semibold(13.5))
                                    .color(theme::text()),
                            );
                            if crit > 0 {
                                let (r, _) =
                                    ui.allocate_exact_size(vec2(78.0, 20.0), Sense::hover());
                                widgets::chip(
                                    ui.painter(),
                                    pos2(r.left(), r.center().y),
                                    &format!("{crit} CRITICAL"),
                                    theme::crit(),
                                );
                            }
                            if warn > 0 {
                                let txt =
                                    format!("{warn} WARNING{}", if warn == 1 { "" } else { "S" });
                                let (r, _) =
                                    ui.allocate_exact_size(vec2(88.0, 20.0), Sense::hover());
                                widgets::chip(
                                    ui.painter(),
                                    pos2(r.left(), r.center().y),
                                    &txt,
                                    theme::warn(),
                                );
                            }
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                let hide_lbl = if self.alerts_collapsed {
                                    "Show"
                                } else {
                                    "Hide"
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(hide_lbl)
                                                .color(theme::text2())
                                                .size(12.0),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                                {
                                    self.alerts_collapsed = !self.alerts_collapsed;
                                }
                                if !self.alerts_collapsed && shown.len() > collapsed_cap {
                                    ui.add_space(8.0);
                                    let label = if self.alerts_open {
                                        "Show fewer".to_string()
                                    } else {
                                        format!("Show all {}", shown.len())
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(label).color(theme::cpu()).size(12.0),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        self.alerts_open = !self.alerts_open;
                                    }
                                }
                            });
                        });

                        if self.alerts_collapsed {
                            return;
                        }

                        ui.add_space(4.0);
                        let line_h = 26.0;
                        let visible_count = if self.alerts_open {
                            shown.len()
                        } else {
                            shown.len().min(collapsed_cap)
                        };
                        let content_h = visible_count as f32 * line_h + 2.0;
                        let max_scroll_h = if self.alerts_open {
                            (vp_h * 0.25).clamp(96.0, 210.0).min(content_h)
                        } else {
                            content_h
                        };
                        let mut clicked_alert: Option<usize> = None;
                        let mut kill_alert: Option<KillPlan> = None;

                        ScrollArea::vertical()
                            .id_salt("attention-scroll")
                            .min_scrolled_height(max_scroll_h)
                            .max_height(max_scroll_h)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                for (k, a) in shown.iter().take(visible_count).enumerate() {
                                    let (row, _) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), line_h),
                                        Sense::hover(),
                                    );
                                    let g = &f.groups[a.group];
                                    let can_act = a.proc_.map_or_else(
                                        || group_killable_counts(f, a.group).1 > 0,
                                        |i| can_kill(&f.procs[i]),
                                    );
                                    let btn_w = if can_act {
                                        if a.count > 1 { 66.0 } else { 44.0 }
                                    } else {
                                        0.0
                                    };
                                    let jump_rect = Rect::from_min_max(
                                        row.min,
                                        pos2(row.right() - btn_w - 4.0, row.max.y),
                                    );
                                    let resp = ui.interact(
                                        jump_rect,
                                        Id::unique(("alert", k)),
                                        Sense::click(),
                                    );
                                    let p = ui.painter_at(row);
                                    if resp.hovered() {
                                        p.rect_filled(
                                            jump_rect,
                                            CornerRadius::same(6),
                                            theme::row_hover(),
                                        );
                                    }
                                    let cy = row.center().y;
                                    let sc = theme::severity_color(a.severity);
                                    p.circle_filled(pos2(row.left() + 8.0, cy), 3.5, sc);
                                    let name: &str =
                                        a.proc_.map_or(&g.title, |i| &f.procs[i].label);
                                    let who = if a.count > 1 {
                                        format!("{}× {name}", a.count)
                                    } else {
                                        name.to_string()
                                    };
                                    let r1 = widgets::text_elided(
                                        &p,
                                        pos2(row.left() + 18.0, cy),
                                        Align2::LEFT_CENTER,
                                        &who,
                                        theme::semibold(12.5),
                                        theme::text(),
                                        (row.width() * 0.28).clamp(110.0, 260.0),
                                    );
                                    let r2 = widgets::chip(
                                        &p,
                                        pos2(r1.right() + 6.0, cy),
                                        fmt::code_name(a.flag.code),
                                        sc,
                                    );
                                    let right_group_w = if *g.title != *name && row.width() >= 820.0
                                    {
                                        190.0
                                    } else {
                                        0.0
                                    };
                                    let reason_w =
                                        (jump_rect.right() - right_group_w - r2.right() - 14.0)
                                            .max(40.0);
                                    widgets::text_elided(
                                        &p,
                                        pos2(r2.right() + 8.0, cy),
                                        Align2::LEFT_CENTER,
                                        &a.flag.reason,
                                        theme::body(12.0),
                                        theme::text2(),
                                        reason_w,
                                    );
                                    if right_group_w > 0.0 {
                                        widgets::text_elided(
                                            &p,
                                            pos2(jump_rect.right() - 6.0, cy),
                                            Align2::RIGHT_CENTER,
                                            &format!("in {}", g.title),
                                            theme::body(11.5),
                                            theme::text3(),
                                            right_group_w - 8.0,
                                        );
                                    }
                                    if resp.clicked() {
                                        clicked_alert = Some(k);
                                    }
                                    if can_act {
                                        let br = Rect::from_min_max(
                                            pos2(row.right() - btn_w, row.top() + 3.0),
                                            pos2(row.right() - 2.0, row.bottom() - 3.0),
                                        );
                                        let bresp = ui.interact(
                                            br,
                                            Id::unique(("alert-kill", k)),
                                            Sense::click(),
                                        );
                                        let bfill = if bresp.hovered() {
                                            alpha(theme::crit(), 0.30)
                                        } else {
                                            alpha(theme::crit(), 0.14)
                                        };
                                        p.rect_filled(br, CornerRadius::same(5), bfill);
                                        p.rect_stroke(
                                            br,
                                            CornerRadius::same(5),
                                            Stroke::new(1.0_f32, alpha(theme::crit(), 0.45)),
                                            StrokeKind::Inside,
                                        );
                                        let blbl = if a.count > 1 {
                                            format!("End {}", a.count)
                                        } else {
                                            "End".into()
                                        };
                                        p.text(
                                            br.center(),
                                            Align2::CENTER_CENTER,
                                            blbl,
                                            theme::semibold(11.0),
                                            theme::crit(),
                                        );
                                        if bresp.clicked() {
                                            kill_alert = Some(kill_plan_alert(f, a));
                                        }
                                    }
                                }
                            });

                        if let Some(plan) = kill_alert {
                            self.kill = Some(plan);
                        } else if let Some(k) = clicked_alert {
                            let a = shown[k];
                            let g = &f.groups[a.group];
                            let sel = match a.proc_ {
                                Some(i) => Sel::Proc(f.procs[i].pid, f.procs[i].create_time),
                                None => Sel::Group(g.key),
                            };
                            if self.expanded.insert(g.key) {
                                self.expanded_gen += 1;
                            }
                            self.selected = Some(sel);
                            self.scroll_to = Some(sel);
                            // The table keeps the user's tab and filter if the row is in view.
                            self.reveal = Some(sel);
                        }
                    });
            });
    }

    // --------------------------------------------------------------------------------------------
    // Table
    // --------------------------------------------------------------------------------------------
    fn table(&mut self, ui: &mut egui::Ui, f: &Arc<Frame>) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg()).inner_margin(Margin {
                left: 16,
                right: 16,
                top: 6,
                bottom: 8,
            }))
            .show(ui, |ui| {
                self.toolbar(ui, f);
                ui.add_space(6.0);
                let cols = Columns::new(
                    ui.available_width(),
                    f.gpu.per_process(),
                    f.gpu.per_process() && f.gpu.vram_total > 0,
                );
                self.table_header(ui, &cols);
                self.ensure_rows(f);
                self.prune_multi(f);
                if let Some(sel) = self.reveal.take()
                    && !self.rows.iter().any(|&r| is_sel(f, r, sel))
                {
                    let switched = self.tab != Tab::All;
                    let had_filter = !self.filter.is_empty();
                    self.tab = Tab::All;
                    if had_filter {
                        self.filter.clear();
                        self.filter_gen += 1;
                    }
                    self.ensure_rows(f);
                    if let Some(msg) = reveal_message(switched, had_filter) {
                        self.set_toast(msg, true);
                    }
                }

                if self.rows.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            let msg = if !self.filter.trim().is_empty() {
                                format!("No processes match \"{}\"", self.filter.trim())
                            } else {
                                match self.tab {
                                    Tab::Flagged => {
                                        "No flagged processes — everything looks clean.".into()
                                    }
                                    Tab::Kind(OwnerKind::Game) => "No games running.".into(),
                                    _ => "No groups in this category.".into(),
                                }
                            };
                            ui.label(RichText::new(msg).color(theme::text3()).size(13.5));
                            if !self.filter.trim().is_empty() && ui.button("Clear filter").clicked()
                            {
                                self.filter.clear();
                                self.filter_gen += 1;
                            }
                        });
                    });
                    return;
                }

                let total_h: f32 = self.rows.iter().map(row_h).sum();
                let mut scroll_target: Option<Rect> = None;
                let mut clicked: Option<(Row, bool)> = None;
                let mut menu_multi: Option<bool> = None;
                let mods = ui.input(|i| i.modifiers);
                let extending = mods.command || mods.shift;
                let multi_n = self.multi.len();
                let mut menu_kill: Option<KillPlan> = None;
                let mut menu_toggle: Option<u64> = None;
                let mut menu_toast: Option<(String, bool)> = None;
                let mut any_menu_open = false;
                let scroll_to = self.scroll_to.take();

                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        ui.set_height(total_h.max(viewport.height()));
                        let origin = ui.max_rect().min;
                        let mut y = 0.0;
                        for (ri, &row) in self.rows.iter().enumerate() {
                            let h = row_h(&row);
                            let rect = Rect::from_min_size(
                                pos2(origin.x, origin.y + y),
                                vec2(cols.width, h),
                            );
                            if scroll_to.is_some_and(|s| is_sel(f, row, s)) {
                                scroll_target = Some(rect);
                            }
                            if y + h >= viewport.min.y && y <= viewport.max.y {
                                let resp = ui.interact(
                                    rect,
                                    Id::unique(("row", row_id(f, row))),
                                    Sense::click(),
                                );
                                let in_multi = self.multi.iter().any(|&s| is_sel(f, row, s));
                                let selected = if self.multi.is_empty() {
                                    self.selected.is_some_and(|s| is_sel(f, row, s))
                                } else {
                                    in_multi
                                };
                                paint_row(
                                    ui,
                                    rect,
                                    f,
                                    row,
                                    ri,
                                    &cols,
                                    &resp,
                                    selected,
                                    self.avg_mode,
                                    self.expanded.contains(&group_key_of(f, row)),
                                );
                                // A click selects. A group opens or closes from its chevron, a
                                // double-click, Enter or the arrow keys. A right-click selects
                                // the row its menu acts on.
                                // Ctrl+click and Shift+click build a multi-selection.
                                if resp.clicked() || resp.secondary_clicked() {
                                    clicked = Some((row, resp.secondary_clicked()));
                                }
                                if let Row::Group(g) = row
                                    && !extending
                                {
                                    let on_chevron =
                                        resp.interact_pointer_pos().is_some_and(|pos| {
                                            pos.x <= rect.left() + GROUP_CHEVRON_RIGHT
                                        });
                                    if resp.double_clicked() != (resp.clicked() && on_chevron) {
                                        menu_toggle = Some(f.groups[g].key);
                                    }
                                }
                                // Only trigger row tooltips when pointer is over the name/badge area to keep metric columns unobstructed.
                                let pointer_on_name = resp
                                    .hover_pos()
                                    .is_some_and(|pos| pos.x <= rect.left() + cols.name_right);
                                // A right-click inside a multi-selection acts on all of it. Its rows
                                // keep their tooltips.
                                if in_multi && multi_n >= 2 {
                                    let resp = match row {
                                        Row::Proc { idx, .. } if pointer_on_name => resp
                                            .on_hover_ui(|ui| proc_tooltip(ui, f, &f.procs[idx])),
                                        Row::Group(g) if pointer_on_name => {
                                            let grp = &f.groups[g];
                                            resp.on_hover_ui(|ui| {
                                                group_tooltip(ui, f, grp, self.interval)
                                            })
                                        }
                                        _ => resp,
                                    };
                                    resp.context_menu(|ui| {
                                        any_menu_open = true;
                                        menu_multi = multi_menu(ui, multi_n);
                                    });
                                    y += h;
                                    continue;
                                }
                                match row {
                                    Row::Proc { idx, .. } => {
                                        let p = &f.procs[idx];
                                        let resp = if pointer_on_name {
                                            resp.on_hover_ui(|ui| proc_tooltip(ui, f, p))
                                        } else {
                                            resp
                                        };
                                        resp.context_menu(|ui| {
                                            any_menu_open = true;
                                            match proc_menu(ui, f, idx) {
                                                Some(MenuRes::Kill(plan)) => menu_kill = Some(plan),
                                                Some(MenuRes::Toast(m, ok)) => {
                                                    menu_toast = Some((m, ok))
                                                }
                                                None => {}
                                            }
                                        });
                                    }
                                    Row::Group(g) => {
                                        let grp = &f.groups[g];
                                        let resp = if pointer_on_name {
                                            resp.on_hover_ui(|ui| {
                                                group_tooltip(ui, f, grp, self.interval)
                                            })
                                        } else {
                                            resp
                                        };
                                        let is_open = self.expanded.contains(&grp.key);
                                        resp.context_menu(|ui| {
                                            any_menu_open = true;
                                            match group_menu(ui, f, g, is_open) {
                                                Some(GroupMenuRes::Toggle) => {
                                                    menu_toggle = Some(grp.key)
                                                }
                                                Some(GroupMenuRes::Kill(plan)) => {
                                                    menu_kill = Some(plan)
                                                }
                                                Some(GroupMenuRes::Toast(m, ok)) => {
                                                    menu_toast = Some((m, ok))
                                                }
                                                None => {}
                                            }
                                        });
                                    }
                                    Row::Unattributed => {}
                                }
                            }
                            y += h;
                        }
                        if let Some(r) = scroll_target {
                            ui.scroll_to_rect(r, Some(Align::Center));
                        }
                    });

                self.menu_open_last_frame = any_menu_open;
                if let Some((m, ok)) = menu_toast {
                    self.set_toast(m, ok);
                }
                if let Some(k) = menu_toggle {
                    if !self.expanded.remove(&k) {
                        self.expanded.insert(k);
                    }
                    self.expanded_gen += 1;
                }
                if let Some(plan) = menu_kill {
                    self.kill = Some(plan);
                }
                if let Some(tree) = menu_multi {
                    self.plan_selected(f, tree);
                }
                if let Some((row, secondary)) = clicked {
                    self.click_row(f, row, mods, secondary);
                }
            });
    }

    fn tabs(&mut self, ui: &mut Ui, f: &Frame) {
        let count = |k: OwnerKind| f.groups.iter().filter(|g| g.kind == k).count();
        let flagged = f
            .groups
            .iter()
            .filter(|g| g.worst.is_some_and(|s| s >= Severity::Warn))
            .count();
        let tabs: [(Tab, String); 7] = [
            (Tab::All, format!("All  {}", f.groups.len())),
            (Tab::Flagged, format!("Flagged  {flagged}")),
            (
                Tab::Kind(OwnerKind::Agent),
                format!("Agents  {}", count(OwnerKind::Agent)),
            ),
            (
                Tab::Kind(OwnerKind::Game),
                format!("Games  {}", count(OwnerKind::Game)),
            ),
            (
                Tab::Kind(OwnerKind::App),
                format!("Apps  {}", count(OwnerKind::App)),
            ),
            (
                Tab::Kind(OwnerKind::Background),
                format!("Background  {}", count(OwnerKind::Background)),
            ),
            (
                Tab::Kind(OwnerKind::System),
                format!(
                    "{}  {}",
                    hogwatch_engine::sys::SYSTEM_NAME,
                    count(OwnerKind::System)
                ),
            ),
        ];
        ui.spacing_mut().item_spacing.x = 4.0;
        for (tab, label) in tabs {
            if ui
                .add(egui::Button::selectable(self.tab == tab, label))
                .clicked()
            {
                self.tab = tab;
            }
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, f: &Frame) {
        let one_row = ui.available_width() >= 1140.0;
        if !one_row {
            ui.horizontal_wrapped(|ui| self.tabs(ui, f));
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            if one_row {
                self.tabs(ui, f);
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (on, label, tip) in [
                    (true, "10-min avg", "CPU column shows the 10-minute average"),
                    (false, "Now", "CPU column shows the last sample"),
                ] {
                    if ui
                        .add(egui::Button::selectable(self.avg_mode == on, label))
                        .on_hover_text(tip)
                        .clicked()
                    {
                        self.avg_mode = on;
                    }
                }
                ui.label(RichText::new("CPU").color(theme::text3()).size(12.0));
                ui.add_space(8.0);
                if !self.filter.is_empty() {
                    if ui
                        .add(egui::Button::new("×"))
                        .on_hover_text("Clear filter (Esc)")
                        .clicked()
                    {
                        self.filter.clear();
                        self.filter_gen += 1;
                    }
                    let matched = self
                        .rows
                        .iter()
                        .filter(|r| matches!(r, Row::Group(_)))
                        .count();
                    ui.label(
                        RichText::new(format!("{matched}/{}", f.groups.len()))
                            .color(theme::text3())
                            .size(11.5),
                    );
                }
                let te = ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .align(egui::Align2::LEFT_CENTER)
                        .id(Self::filter_id())
                        .hint_text("Filter name, flag, path, PID  (Ctrl+F)")
                        .desired_width(if one_row { 276.0 } else { 260.0 }),
                );
                if te.changed() {
                    self.filter_gen += 1;
                }
                if std::mem::take(&mut self.focus_filter) {
                    te.request_focus();
                }
                if self.multi.len() >= 2 {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "{} selected · Del ends · Esc clears",
                            self.multi.len()
                        ))
                        .color(theme::text2())
                        .size(11.5),
                    );
                }
            });
        });
    }

    fn table_header(&mut self, ui: &mut Ui, cols: &Columns) {
        let (rect, _) = ui.allocate_exact_size(vec2(cols.width, 26.0), Sense::hover());
        let p = ui.painter();
        p.line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0_f32, theme::border()),
        );
        let cy = rect.center().y;
        let mut head =
            |key: Option<SortKey>, x_left: f32, x_right: f32, label: &str, right: bool| {
                let r = Rect::from_x_y_ranges(x_left..=x_right, rect.y_range());
                let active = key == Some(self.sort);
                let resp = key.map(|_| ui.interact(r, Id::unique(("head", label)), Sense::click()));
                let hovered = resp.as_ref().is_some_and(|r| r.hovered());
                let col = if active {
                    theme::text()
                } else if hovered {
                    theme::text2()
                } else {
                    theme::text3()
                };
                let text = if active {
                    format!("{label} {}", if self.desc { "↓" } else { "↑" })
                } else {
                    label.to_string()
                };
                let (pos, anchor) = if right {
                    (pos2(x_right - 12.0, cy), Align2::RIGHT_CENTER)
                } else {
                    (pos2(x_left, cy), Align2::LEFT_CENTER)
                };
                ui.painter()
                    .text(pos, anchor, text, theme::semibold(11.5), col);
                if let (Some(k), Some(resp)) = (key, resp)
                    && resp.clicked()
                {
                    if self.sort == k {
                        self.desc = !self.desc;
                    } else {
                        self.sort = k;
                        self.desc = k != SortKey::Name;
                    }
                }
            };
        let cpu_label = if self.avg_mode { "CPU (10m)" } else { "CPU" };
        head(
            Some(SortKey::Name),
            rect.left() + 16.0,
            cols.name_right,
            "NAME",
            false,
        );
        head(Some(SortKey::Cpu), cols.cpu.0, cols.cpu.1, cpu_label, true);
        head(Some(SortKey::Mem), cols.mem.0, cols.mem.1, "MEMORY", true);
        if let Some(g) = cols.gpu {
            head(Some(SortKey::Gpu), g.0, g.1, "GPU", true);
        }
        if let Some(v) = cols.vram {
            head(Some(SortKey::Vram), v.0, v.1, "VRAM", true);
        }
        if let Some(t) = cols.trend {
            let win = fmt::spark_window(HISTORY, self.interval).to_ascii_uppercase();
            head(None, t.0, t.1, &format!("CPU · {win}"), true);
        }
    }

    /// Cached visible rows in display order: rebuilt only when the frame or view controls change.
    fn ensure_rows(&mut self, f: &Arc<Frame>) {
        let key = RowCacheKey {
            frame_seq: f.seq,
            sort: self.sort,
            desc: self.desc,
            avg_mode: self.avg_mode,
            tab: self.tab,
            filter_gen: self.filter_gen,
            expanded_gen: self.expanded_gen,
        };
        if self.row_cache == Some(key) {
            return;
        }
        self.row_cache = Some(key);
        self.rows.clear();

        let q = self.filter.trim();
        let filtering = !q.is_empty();
        let q_pid: Option<u32> = q.parse().ok();
        let proc_matches: Vec<bool> = if filtering {
            f.procs
                .iter()
                .map(|p| {
                    q_pid == Some(p.pid)
                        || fmt::contains_ci(&p.label, q)
                        || fmt::contains_ci(&p.image, q)
                        || p.cmdline.as_deref().is_some_and(|c| fmt::contains_ci(c, q))
                        || p.exe.as_deref().is_some_and(|e| fmt::contains_ci(e, q))
                        || p.flags.iter().any(|fl| {
                            fmt::contains_ci(fmt::code_name(fl.code), q)
                                || fmt::contains_ci(&fl.reason, q)
                        })
                })
                .collect()
        } else {
            Vec::new()
        };
        let group_meta_matches = |g: &Group| -> bool {
            fmt::contains_ci(&g.title, q)
                || fmt::contains_ci(&g.subtitle, q)
                || g.flags.iter().any(|fl| {
                    fmt::contains_ci(fmt::code_name(fl.code), q) || fmt::contains_ci(&fl.reason, q)
                })
        };

        let gval = |g: &Group| -> f32 {
            match self.sort {
                SortKey::Cpu if self.avg_mode => g.cpu_avg_10m,
                SortKey::Cpu => g.cpu,
                SortKey::Mem => g.mem as f32,
                SortKey::Gpu => g.gpu.unwrap_or(-1.0),
                SortKey::Vram => g.vram as f32,
                SortKey::Name => 0.0,
            }
        };
        let mut order: Vec<usize> = (0..f.groups.len())
            .filter(|&gi| {
                let g = &f.groups[gi];
                let tab_ok = match self.tab {
                    Tab::All => true,
                    Tab::Flagged => g.worst.is_some_and(|s| s >= Severity::Warn),
                    Tab::Kind(k) => g.kind == k,
                };
                tab_ok
                    && (!filtering
                        || group_meta_matches(g)
                        || g.members.iter().any(|&m| proc_matches[m]))
            })
            .collect();
        let desc = self.desc;
        let sort = self.sort;
        order.sort_by(|&a, &b| {
            let (ga, gb) = (&f.groups[a], &f.groups[b]);
            let o = if sort == SortKey::Name {
                fmt::cmp_ci(&ga.title, &gb.title)
            } else {
                gval(ga).total_cmp(&gval(gb))
            };
            let o = if desc { o.reverse() } else { o };
            o.then_with(|| fmt::cmp_ci(&ga.title, &gb.title))
        });

        let pval = |p: &Proc| -> f32 {
            match sort {
                SortKey::Cpu if self.avg_mode => p.cpu_avg_10m,
                SortKey::Cpu | SortKey::Name => p.cpu,
                SortKey::Mem => p.mem as f32,
                SortKey::Gpu => p.gpu.unwrap_or(-1.0),
                SortKey::Vram => p.vram.unwrap_or(0) as f32,
            }
        };
        for gi in order {
            self.rows.push(Row::Group(gi));
            let g = &f.groups[gi];
            let g_meta = filtering && group_meta_matches(g);
            let open = self.expanded.contains(&g.key) || (filtering && !g_meta);
            if !open {
                continue;
            }
            let shown: Vec<usize> = if filtering && !g_meta {
                g.members
                    .iter()
                    .copied()
                    .filter(|&m| proc_matches[m])
                    .collect()
            } else {
                g.members.clone()
            };
            let mut sub: HashMap<usize, f32> =
                shown.iter().map(|&m| (m, pval(&f.procs[m]))).collect();
            if sort != SortKey::Name {
                for &m in &shown {
                    let v = pval(&f.procs[m]);
                    let mut cur = f.procs[m].tree_parent;
                    let mut guard = 0;
                    while let Some(pi) = cur {
                        if let Some(s) = sub.get_mut(&pi) {
                            *s += v;
                        }
                        cur = f.procs[pi].tree_parent;
                        guard += 1;
                        if guard > 64 {
                            break;
                        }
                    }
                }
            }
            let mut roots: Vec<usize> = Vec::new();
            let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
            for &m in &shown {
                match f.procs[m].tree_parent.filter(|p| sub.contains_key(p)) {
                    Some(p) => children.entry(p).or_default().push(m),
                    None => roots.push(m),
                }
            }
            let sort_ids = |v: &mut Vec<usize>| {
                v.sort_by(|&a, &b| {
                    let o = if sort == SortKey::Name {
                        fmt::cmp_ci(&f.procs[a].label, &f.procs[b].label)
                    } else {
                        sub[&a].total_cmp(&sub[&b])
                    };
                    let o = if desc { o.reverse() } else { o };
                    o.then_with(|| fmt::cmp_ci(&f.procs[a].label, &f.procs[b].label))
                        .then(f.procs[a].pid.cmp(&f.procs[b].pid))
                });
            };
            sort_ids(&mut roots);
            for v in children.values_mut() {
                sort_ids(v);
            }
            let mut stack: Vec<(usize, u8)> = roots.into_iter().rev().map(|r| (r, 0)).collect();
            while let Some((idx, depth)) = stack.pop() {
                self.rows.push(Row::Proc { idx, depth });
                if let Some(kids) = children.get(&idx) {
                    stack.extend(
                        kids.iter()
                            .rev()
                            .map(|&k| (k, depth.saturating_add(1).min(12))),
                    );
                }
            }
            if g.kind == OwnerKind::System
                && g.title.as_ref() == hogwatch_engine::sys::SYSTEM_NAME
                && !filtering
                && f.unattributed > 0.01
            {
                self.rows.push(Row::Unattributed);
            }
        }
    }

    // --------------------------------------------------------------------------------------------
    // Detail panel (proportional height, close button, zero sparkline overlap, clickable links)
    // --------------------------------------------------------------------------------------------
    fn detail(&mut self, ui: &mut egui::Ui, f: &Frame) {
        let ctx = &ui.ctx().clone();
        let Some(sel) = self.selected else { return };
        let target = match sel {
            Sel::Proc(pid, ct) => f
                .procs
                .iter()
                .position(|p| p.pid == pid && p.create_time == ct)
                .map(Ok),
            Sel::Group(k) => f.groups.iter().position(|g| g.key == k).map(Err),
        };
        let vp = ctx.content_rect();
        let max_h = if vp.width() >= 1032.0 { 206.0 } else { 228.0 };
        // Preserve room for the two-line toolbar, column headings and
        // at least one full group. The facts pane scrolls independently.
        let table_reserve = if ui.available_rect_before_wrap().width() < 1080. {
            170.
        } else {
            140.
        };
        let detail_h = (vp.height() * 0.31)
            .clamp(138., max_h)
            .min((ui.available_rect_before_wrap().height() - table_reserve).max(112.));
        let mut close_detail = false;
        let mut action: Option<DetailAction> = None;

        egui::Panel::bottom("detail")
            .exact_size(detail_h)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::panel())
                    .inner_margin(Margin {
                        left: 18,
                        right: 18,
                        top: 10,
                        bottom: 10,
                    }),
            )
            .show(ui, |ui| {
                let r = ui.max_rect();
                ui.painter().line_segment(
                    [
                        pos2(r.left() - 18.0, r.top() - 10.0),
                        pos2(r.right() + 18.0, r.top() - 10.0),
                    ],
                    Stroke::new(1.0_f32, theme::border()),
                );
                match target {
                    None => {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("That process has exited.").color(theme::text3()),
                            );
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .button("×")
                                    .on_hover_text("Close detail panel (Esc)")
                                    .clicked()
                                {
                                    close_detail = true;
                                }
                            });
                        });
                    }
                    Some(Ok(i)) => {
                        action = proc_detail(ui, f, i, &mut close_detail);
                    }
                    Some(Err(g)) => {
                        action = group_detail(ui, f, g, self.interval, &mut close_detail);
                    }
                }
            });

        if close_detail {
            self.selected = None;
        }
        if let Some(act) = action {
            match act {
                DetailAction::Kill(plan) => self.kill = Some(plan),
                DetailAction::Select(s, expand_key) => {
                    if let Some(k) = expand_key
                        && self.expanded.insert(k)
                    {
                        self.expanded_gen += 1;
                    }
                    self.selected = Some(s);
                    self.scroll_to = Some(s);
                }
                DetailAction::Toast(msg, ok) => self.set_toast(msg, ok),
            }
        }
    }

    // --------------------------------------------------------------------------------------------
    // Kill confirmation modal (async execution, orphan-children warning, full target list)
    // --------------------------------------------------------------------------------------------
    fn kill_modal(&mut self, ctx: &egui::Context, f: &Frame) {
        // None unless the last frame drew the dialog, so a new one starts its own wait.
        let frame = ctx.cumulative_frame_nr();
        let shown = self
            .kill_shown
            .take()
            .filter(|&(last, _)| last + 1 >= frame);
        let Some(plan) = &self.kill else { return };
        let now = ctx.input(|i| i.time);
        let since = shown.and_then(|(last, since)| since.or((last < frame).then_some(now)));
        let answerable = since.is_some_and(|since| now - since >= CONFIRM_DELAY);
        if since.is_none() {
            ctx.request_repaint();
        }
        let mut close = false;
        let mut confirm = false;
        let mut switch_to_tree: Option<(u32, i64)> = None;
        let mut switch_multi = false;
        // A combined plan can be re-planned with children; a single one through its anchor.
        let can_widen = plan.orphan_children > 0 && (plan.single_anchor.is_some() || plan.grouped);

        let resp = egui::Modal::new(Id::unique("kill-modal"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(egui::Frame::new().fill(theme::card()).corner_radius(12).inner_margin(22).stroke(Stroke::new(1.0_f32, theme::border())))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(RichText::new(&plan.title).font(theme::semibold(16.0)).color(theme::text()));
                ui.add_space(6.0);
                let n = plan.targets.len();
                ui.label(
                    RichText::new(format!(
                        "This force-ends {n} process{}. Unsaved work in them is lost; an agent session's command will fail.",
                        if n == 1 { "" } else { "es" }
                    ))
                    .color(theme::text2()),
                );
                let foreign: Vec<&str> = {
                    let mut v: Vec<&str> = plan.targets.iter().filter_map(|t| t.other_group.as_deref()).collect();
                    v.sort_unstable();
                    v.dedup();
                    v
                };
                if !foreign.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Includes processes from other groups: {}", foreign.join(", "))).color(theme::warn()));
                }
                if can_widen {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Warning: {} live child process{} will be left orphaned.",
                                plan.orphan_children,
                                if plan.orphan_children == 1 { "" } else { "es" }
                            ))
                            .color(theme::warn()),
                        );
                        let label = match plan.single_anchor {
                            Some(_) => format!("Include children ({})", plan.orphan_children + 1),
                            None => format!("Include children (+{})", plan.orphan_children),
                        };
                        if ui.small_button(label).clicked() {
                            switch_to_tree = plan.single_anchor;
                            switch_multi = plan.grouped;
                        }
                    });
                }
                ui.add_space(6.0);
                let line = |ui: &mut Ui, t: &hogwatch_engine::kill::KillTarget| {
                    let line = match &t.other_group {
                        Some(g) if !plan.grouped => format!("{}  ·  {}   [{g}]", t.label, t.pid),
                        _ => format!("{}  ·  {}", t.label, t.pid),
                    };
                    let color = if t.other_group.is_some() { theme::warn() } else { theme::text2() };
                    ui.label(RichText::new(line).font(theme::mono(12.0)).color(color));
                };
                ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                    if plan.grouped {
                        // Every PID under its group, groups in the order the list first meets them.
                        let mut order: Vec<&str> = Vec::new();
                        for t in plan.targets.iter().rev() {
                            if !order.contains(&t.group.as_str()) {
                                order.push(&t.group);
                            }
                        }
                        for g in order {
                            let foreign = plan.targets.iter().any(|t| t.group == g && t.other_group.is_some());
                            let head = if foreign { format!("{g}  (not selected)") } else { g.to_string() };
                            ui.add_space(4.0);
                            ui.label(RichText::new(head).font(theme::semibold(12.5)).color(if foreign { theme::warn() } else { theme::text() }));
                            for t in plan.targets.iter().rev().filter(|t| t.group == g) {
                                ui.horizontal(|ui| {
                                    ui.add_space(12.0);
                                    line(ui, t);
                                });
                            }
                        }
                    } else {
                        for t in plan.targets.iter().rev() {
                            line(ui, t);
                        }
                    }
                });
                if plan.skipped > 0 {
                    ui.label(
                        RichText::new(format!("{} Windows/launcher process(es) and everything below them are left alone.", plan.skipped))
                            .color(theme::text3()),
                    );
                }
                ui.add_space(14.0);
                // The same keys as the terminal UI: Y ends, N or Esc cancels, T includes children.
                let (key_yes, key_no, key_tree) = ui.input(|i| {
                    let bare = !(i.modifiers.ctrl || i.modifiers.alt || i.modifiers.command);
                    // A held Y repeating from before the dialog opened must not end anything.
                    let fresh_y = i.events.iter().any(|e| {
                        matches!(e, egui::Event::Key { key: Key::Y, pressed: true, repeat: false, .. })
                    });
                    (
                        bare && fresh_y,
                        bare && i.key_pressed(Key::N),
                        bare && i.key_pressed(Key::T),
                    )
                });
                if key_no {
                    close = true;
                }
                if key_tree && can_widen {
                    switch_to_tree = plan.single_anchor;
                    switch_multi = plan.grouped;
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").on_hover_text("N or Esc").clicked() {
                        close = true;
                    }
                    let hint = if can_widen {
                        "Y ends · T includes children · N cancels"
                    } else {
                        "Y ends · N cancels"
                    };
                    ui.label(RichText::new(hint).size(11.5).color(theme::text3()));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let b = egui::Button::new(RichText::new("End now").color(Color32::WHITE)).fill(theme::crit());
                        let end = ui.add_enabled(n > 0, b).on_hover_text("Y");
                        if end.clicked() || (key_yes && n > 0 && !close) {
                            confirm = answerable;
                        }
                    });
                });
            });
        if resp.should_close() {
            close = true;
        }
        if switch_multi {
            if let Some(sels) = self.kill_multi.clone() {
                let plan = kill_plan_many(f, &picks_of(f, &sels), true);
                if !plan.targets.is_empty() {
                    self.kill = Some(plan);
                }
            }
        } else if let Some((pid, ct)) = switch_to_tree {
            if let Some(idx) = f
                .procs
                .iter()
                .position(|p| p.pid == pid && p.create_time == ct)
            {
                self.kill = Some(kill_plan_proc(f, idx, true));
            }
        } else if close {
            // Cancel wins when it arrives in the same frame as a confirmation.
            self.kill = None;
            self.kill_multi = None;
        } else if confirm {
            let plan = self.kill.take().expect("plan");
            if plan.grouped {
                self.multi.clear();
            }
            self.kill_multi = None;
            // Advance selection to the next surviving row instead of closing the inspector.
            if !self.room.open
                && let Some(cur_sel) = self.selected
                && let Some(ri) = self.rows.iter().position(|&r| is_sel(f, r, cur_sel))
            {
                let killed: HashSet<(u32, i64)> = plan
                    .targets
                    .iter()
                    .map(|t| (t.pid, t.create_time))
                    .collect();
                self.selected = self
                    .rows
                    .iter()
                    .skip(ri + 1)
                    .chain(self.rows.iter().take(ri).rev())
                    .find_map(|&r| match r {
                        Row::Proc { idx, .. } => {
                            let p = &f.procs[idx];
                            (!killed.contains(&(p.pid, p.create_time)))
                                .then_some(Sel::Proc(p.pid, p.create_time))
                        }
                        Row::Group(g) => Some(Sel::Group(f.groups[g].key)),
                        Row::Unattributed => None,
                    });
            }
            let ctx2 = ctx.clone();
            spawn_kill_worker(
                plan.targets,
                self.kill_tx.clone(),
                self.cmd.clone(),
                move || ctx2.request_repaint(),
            );
            self.set_toast("Ending processes…", true);
        } else {
            self.kill_shown = Some((frame, since));
        }
    }

    fn expire_toast(&mut self, ctx: &egui::Context) {
        if let Some((_, at, _)) = &self.toast {
            let left = Duration::from_secs(5).saturating_sub(at.elapsed());
            if left.is_zero() {
                self.toast = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }
    }

    fn toast_overlay(&mut self, ctx: &egui::Context) {
        self.expire_toast(ctx);
        let Some((msg, _, ok)) = &self.toast else {
            return;
        };
        let col = if *ok { theme::gpu() } else { theme::crit() };
        egui::Area::new(Id::unique("hogwatch-toast"))
            .order(Order::Foreground)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -14.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::card_hi())
                    .corner_radius(CornerRadius::same(8))
                    .stroke(Stroke::new(1.0_f32, alpha(col, 0.55)))
                    .inner_margin(Margin::symmetric(12, 7))
                    .show(ui, |ui| {
                        ui.label(RichText::new(msg).color(col).size(12.5));
                    });
            });
    }
}

// ------------------------------------------------------------------------------------------------
// Painting helpers
// ------------------------------------------------------------------------------------------------

#[derive(Debug)]
struct Columns {
    width: f32,
    name_right: f32,
    cpu: (f32, f32),
    mem: (f32, f32),
    gpu: Option<(f32, f32)>,
    vram: Option<(f32, f32)>,
    trend: Option<(f32, f32)>,
}

impl Columns {
    fn new(width: f32, has_gpu: bool, has_vram: bool) -> Self {
        let mut x = width;
        let mut take = |w: f32| {
            let r = (x - w, x);
            x -= w;
            r
        };
        let trend = (width >= 980.0).then(|| take(150.0));
        let vram = (has_gpu && has_vram && width >= 760.0).then(|| take(104.0));
        let gpu = has_gpu.then(|| take(80.0));
        let mem = take(124.0);
        let cpu = take(124.0);
        Self {
            width,
            name_right: x - 8.0,
            cpu,
            mem,
            gpu,
            vram,
            trend,
        }
    }
}

fn row_h(r: &Row) -> f32 {
    match r {
        Row::Group(_) => GROUP_H,
        _ => PROC_H,
    }
}

fn row_id(f: &Frame, r: Row) -> (u8, u64, i64) {
    match r {
        Row::Group(g) => (0, f.groups[g].key, 0),
        Row::Proc { idx, .. } => (1, f.procs[idx].pid as u64, f.procs[idx].create_time),
        Row::Unattributed => (2, 0, 0),
    }
}

fn is_sel(f: &Frame, r: Row, s: Sel) -> bool {
    match (r, s) {
        (Row::Group(g), Sel::Group(k)) => f.groups[g].key == k,
        (Row::Proc { idx, .. }, Sel::Proc(pid, ct)) => {
            f.procs[idx].pid == pid && f.procs[idx].create_time == ct
        }
        _ => false,
    }
}

/// The rows from `a` to `b` inclusive, in table order; just `b` when `a` is not in the table.
fn range_sels(f: &Frame, rows: &[Row], a: Sel, b: Sel) -> Vec<Sel> {
    let at = |s: Sel| rows.iter().position(|&r| is_sel(f, r, s));
    match (at(a), at(b)) {
        (Some(i), Some(j)) => rows[i.min(j)..=i.max(j)]
            .iter()
            .filter_map(|&r| row_to_sel(f, r))
            .collect(),
        _ => vec![b],
    }
}

/// Resolve selected rows against the current frame; rows that have gone are dropped.
fn picks_of(f: &Frame, sels: &[Sel]) -> Vec<Pick> {
    sels.iter()
        .filter_map(|&s| match s {
            Sel::Group(k) => f.groups.iter().position(|g| g.key == k).map(Pick::Group),
            Sel::Proc(pid, ct) => f
                .procs
                .iter()
                .position(|p| p.pid == pid && p.create_time == ct)
                .map(Pick::Proc),
        })
        .collect()
}

fn row_to_sel(f: &Frame, r: Row) -> Option<Sel> {
    match r {
        Row::Group(g) => Some(Sel::Group(f.groups[g].key)),
        Row::Proc { idx, .. } => Some(Sel::Proc(f.procs[idx].pid, f.procs[idx].create_time)),
        Row::Unattributed => None,
    }
}

fn group_key_of(f: &Frame, r: Row) -> u64 {
    match r {
        Row::Group(g) => f.groups[g].key,
        _ => 0,
    }
}

/// A group row's chevron occupies its first 26 points, up to where the owner chip starts.
/// A click there opens or closes the group; a click anywhere else only selects it.
const GROUP_CHEVRON_RIGHT: f32 = 26.0;

#[allow(clippy::too_many_arguments)]
fn paint_row(
    ui: &Ui,
    rect: Rect,
    f: &Frame,
    row: Row,
    ri: usize,
    cols: &Columns,
    resp: &egui::Response,
    selected: bool,
    avg: bool,
    open: bool,
) {
    let p = ui.painter_at(rect);
    let bg = if selected {
        theme::row_sel()
    } else if resp.hovered() {
        theme::row_hover()
    } else if matches!(row, Row::Group(_)) {
        theme::card()
    } else if ri.is_multiple_of(2) {
        theme::row_alt()
    } else {
        theme::bg()
    };
    match row {
        Row::Group(gi) => {
            let g = &f.groups[gi];
            let inner = rect.shrink2(vec2(0.0, 2.0));
            p.rect_filled(inner, CornerRadius::same(8), bg);
            let kc = g
                .agent
                .map_or_else(|| theme::owner_color(g.kind), theme::agent_color);
            p.rect_filled(
                Rect::from_min_size(inner.min, vec2(3.0, inner.height())),
                CornerRadius {
                    nw: 8,
                    sw: 8,
                    ne: 0,
                    se: 0,
                },
                kc,
            );
            let cy = inner.center().y;
            let on_chevron = resp
                .hover_pos()
                .is_some_and(|pos| pos.x <= rect.left() + GROUP_CHEVRON_RIGHT);
            let chevron_color = if on_chevron {
                theme::text()
            } else {
                theme::text3()
            };
            widgets::chevron(&p, pos2(inner.left() + 16.0, cy), open, chevron_color);
            let chip_text = g.agent.map_or_else(
                || fmt::kind_name(g.kind).to_string(),
                |a| agent_name(a).to_uppercase(),
            );
            let chip = widgets::chip(&p, pos2(inner.left() + 28.0, cy), &chip_text, kc);
            let tx = chip.right() + 10.0;
            let mut title_right_limit = cols.name_right - 8.0;
            if let Some(sev) = g.worst.filter(|s| *s >= Severity::Warn) {
                let n = g
                    .members
                    .iter()
                    .filter(|&&m| f.procs[m].worst.is_some_and(|s| s >= Severity::Warn))
                    .count()
                    .max(g.flags.len());
                let badge =
                    widgets::severity_badge_right(&p, pos2(cols.name_right - 4.0, cy), sev, n);
                title_right_limit = badge.left() - 8.0;
            }
            let _ = widgets::text_elided(
                &p,
                pos2(tx, cy - 8.0),
                Align2::LEFT_CENTER,
                &g.title,
                theme::semibold(14.0),
                theme::text(),
                title_right_limit - tx,
            );
            let n = g.members.len();
            let mut sub = format!("{n} process{}", if n == 1 { "" } else { "es" });
            if !g.subtitle.is_empty() {
                sub.push_str("  ·  ");
                sub.push_str(&g.subtitle);
            }
            widgets::text_elided(
                &p,
                pos2(tx, cy + 9.0),
                Align2::LEFT_CENTER,
                &sub,
                theme::body(11.5),
                theme::text3(),
                title_right_limit - tx,
            );

            let cpu = if avg { g.cpu_avg_10m } else { g.cpu };
            let cpu_frac = cpu / f.logical_cpus as f32;
            metric_cell(
                &p,
                cols.cpu,
                cy,
                &fmt::cpu_pct(cpu, f.logical_cpus),
                cpu_frac,
                theme::cpu(),
                true,
            );
            metric_cell(
                &p,
                cols.mem,
                cy,
                &fmt::bytes(g.mem),
                g.mem as f32 / f.mem.phys_total.max(1) as f32,
                theme::ram(),
                true,
            );
            if let Some(gpu) = cols.gpu {
                metric_cell(
                    &p,
                    gpu,
                    cy,
                    &fmt::pct(g.gpu),
                    g.gpu.unwrap_or_default() / 100.0,
                    theme::gpu(),
                    true,
                );
            }
            if let Some(v) = cols.vram {
                let txt = if g.vram == 0 && g.vram_unknown {
                    "?".to_string()
                } else if g.vram == 0 {
                    "—".into()
                } else if g.vram_unknown {
                    format!("{}+?", fmt::bytes(g.vram))
                } else {
                    fmt::bytes(g.vram)
                };
                metric_cell(
                    &p,
                    v,
                    cy,
                    &txt,
                    g.vram as f32 / f.gpu.vram_total.max(1) as f32,
                    theme::vram(),
                    true,
                );
            }
            if let Some((l, r)) = cols.trend {
                let sr = Rect::from_min_max(
                    pos2(l + 16.0, inner.top() + 9.0),
                    pos2(r - 12.0, inner.bottom() - 9.0),
                );
                let peak = g.spark.iter().copied().fold(0.0f32, f32::max).max(0.25);
                widgets::sparkline(&p, sr, &g.spark, peak * 1.1, alpha(theme::cpu(), 0.9));
            }
        }
        Row::Proc { idx, depth } => {
            let pr = &f.procs[idx];
            p.rect_filled(rect, CornerRadius::ZERO, bg);
            if selected {
                p.rect_filled(
                    Rect::from_min_size(rect.min, vec2(2.0, rect.height())),
                    CornerRadius::ZERO,
                    theme::cpu(),
                );
            }
            let cy = rect.center().y;
            let x0 = rect.left() + 40.0 + depth as f32 * 16.0;
            if depth > 0 {
                let gx = x0 - 10.0;
                p.line_segment(
                    [pos2(gx, rect.top()), pos2(gx, cy)],
                    Stroke::new(1.0_f32, theme::border()),
                );
                p.line_segment(
                    [pos2(gx, cy), pos2(x0 - 3.0, cy)],
                    Stroke::new(1.0_f32, theme::border()),
                );
            }
            p.circle_filled(pos2(x0 + 2.0, cy), 3.0, tool_color(pr.tool, pr.role));
            let mut limit = cols.name_right - 8.0;
            if let Some(fl) = pr.flags.iter().max_by_key(|f| f.severity) {
                let txt = if pr.flags.len() > 1 {
                    format!("{} +{}", fmt::code_name(fl.code), pr.flags.len() - 1)
                } else {
                    fmt::code_name(fl.code).to_string()
                };
                let chip = widgets::chip_right(
                    &p,
                    pos2(cols.name_right - 4.0, cy),
                    &txt,
                    theme::severity_color(fl.severity),
                );
                limit = chip.left() - 8.0;
            }
            let t = widgets::text_elided(
                &p,
                pos2(x0 + 12.0, cy),
                Align2::LEFT_CENTER,
                &pr.label,
                theme::body(13.0),
                theme::text(),
                (limit - x0 - 70.0).max(40.0),
            );
            if t.right() + 56.0 < limit {
                p.text(
                    pos2(t.right() + 8.0, cy + 0.5),
                    Align2::LEFT_CENTER,
                    pr.pid.to_string(),
                    theme::mono(11.0),
                    theme::text3(),
                );
            }
            let cpu = if avg { pr.cpu_avg_10m } else { pr.cpu };
            metric_cell(
                &p,
                cols.cpu,
                cy,
                &fmt::cpu_pct(cpu, f.logical_cpus),
                cpu / f.logical_cpus as f32,
                theme::cpu(),
                false,
            );
            metric_cell(
                &p,
                cols.mem,
                cy,
                &fmt::bytes(pr.mem),
                pr.mem as f32 / f.mem.phys_total.max(1) as f32,
                theme::ram(),
                false,
            );
            if let Some(gpu) = cols.gpu {
                metric_cell(
                    &p,
                    gpu,
                    cy,
                    &fmt::pct(pr.gpu),
                    pr.gpu.unwrap_or_default() / 100.0,
                    theme::gpu(),
                    false,
                );
            }
            if let Some(v) = cols.vram {
                let (txt, frac) = match pr.vram {
                    Some(0) | None if pr.vram_raw == 0 => ("—".to_string(), 0.0),
                    Some(0) => ("—".to_string(), 0.0),
                    Some(b) => (fmt::bytes(b), b as f32 / f.gpu.vram_total.max(1) as f32),
                    None => ("?".to_string(), 0.0),
                };
                metric_cell(&p, v, cy, &txt, frac, theme::vram(), false);
            }
            if let Some((_, r)) = cols.trend {
                p.text(
                    pos2(r - 12.0, cy),
                    Align2::RIGHT_CENTER,
                    format!("up {}", fmt::age(pr.age_secs)),
                    theme::body(11.5),
                    theme::text3(),
                );
            }
        }
        Row::Unattributed => {
            p.rect_filled(rect, CornerRadius::ZERO, bg);
            let cy = rect.center().y;
            p.text(
                pos2(rect.left() + 52.0, cy),
                Align2::LEFT_CENTER,
                fmt::UNATTRIBUTED,
                theme::body(12.5),
                theme::text3(),
            );
            metric_cell(
                &p,
                cols.cpu,
                cy,
                &fmt::cpu_pct(f.unattributed, f.logical_cpus),
                f.unattributed / f.logical_cpus as f32,
                theme::cpu(),
                false,
            );
        }
    }
}

fn metric_cell(
    p: &egui::Painter,
    (l, r): (f32, f32),
    cy: f32,
    text: &str,
    frac: f32,
    color: Color32,
    meter: bool,
) {
    let x = r - 12.0;
    if meter {
        p.text(
            pos2(x, cy - 6.0),
            Align2::RIGHT_CENTER,
            text,
            theme::semibold(13.5),
            widgets::heat(frac, theme::text()),
        );
        let mr = Rect::from_min_max(pos2(l + 16.0, cy + 7.0), pos2(x, cy + 11.0));
        widgets::meter(p, mr, frac, alpha(color, 0.9));
    } else {
        p.text(
            pos2(x, cy),
            Align2::RIGHT_CENTER,
            text,
            theme::body(12.5),
            widgets::heat(frac, color),
        );
    }
}

#[derive(Debug)]
struct CardSpec<'a> {
    label: &'a str,
    value: String,
    sub: String,
    color: Color32,
    hist: &'a [f32],
    cores: Option<&'a [f32]>,
}

fn card(ui: &mut Ui, size: Vec2, c: &CardSpec<'_>) -> egui::Response {
    let CardSpec {
        label,
        ref value,
        ref sub,
        color,
        hist,
        cores,
    } = *c;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, CornerRadius::same(12), theme::card());
    p.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0_f32, theme::border()),
        StrokeKind::Inside,
    );
    let pad = 16.0;
    p.circle_filled(pos2(rect.left() + pad + 3.0, rect.top() + 18.0), 3.5, color);
    p.text(
        pos2(rect.left() + pad + 12.0, rect.top() + 18.0),
        Align2::LEFT_CENTER,
        label,
        theme::semibold(11.5),
        theme::text2(),
    );
    p.text(
        pos2(rect.left() + pad, rect.top() + 45.0),
        Align2::LEFT_CENTER,
        value,
        theme::semibold(25.0),
        theme::text(),
    );
    widgets::text_elided(
        &p,
        pos2(rect.left() + pad, rect.top() + 68.0),
        Align2::LEFT_CENTER,
        sub,
        theme::body(11.5),
        theme::text3(),
        rect.width() - pad * 2.0,
    );
    let spark = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.bottom() - 26.0),
        pos2(rect.right() - 1.0, rect.bottom() - 6.0),
    );
    widgets::sparkline(&p, spark, hist, 1.0, color);
    if let Some(cores) = cores
        && !cores.is_empty()
        && rect.width() >= 250.0
    {
        // Constrain core heat strip to <= 44% of card width; wrap into 2 rows above 16 threads so
        // 24/32/64-thread CPUs never collide with the CPU % readout on the left.
        let avail_w = (rect.width() * 0.44).max(40.0);
        let rows = if cores.len() > 16 { 2usize } else { 1usize };
        let cols_n = cores.len().div_ceil(rows);
        let gap = if cols_n > 20 { 1.0 } else { 2.0 };
        let bw = ((avail_w - gap * (cols_n.saturating_sub(1)) as f32) / cols_n.max(1) as f32)
            .clamp(1.5, 4.0);
        let total_w = cols_n as f32 * bw + cols_n.saturating_sub(1) as f32 * gap;
        let x0 = rect.right() - pad - total_w;
        let (top, bot) = (rect.top() + 14.0, rect.top() + 52.0);
        let row_gap = if rows == 2 { 3.0 } else { 0.0 };
        let row_h = ((bot - top) - row_gap) / rows as f32;
        for (i, &c_val) in cores.iter().enumerate() {
            let r_idx = i / cols_n;
            let c_idx = i % cols_n;
            let x = x0 + c_idx as f32 * (bw + gap);
            let r_top = top + r_idx as f32 * (row_h + row_gap);
            let r_bot = r_top + row_h;
            let track = Rect::from_min_max(pos2(x, r_top), pos2(x + bw, r_bot));
            p.rect_filled(track, CornerRadius::same(1), theme::track());
            let h = row_h * c_val.clamp(0.0, 1.0);
            if h > 0.5 {
                p.rect_filled(
                    Rect::from_min_max(pos2(x, r_bot - h), pos2(x + bw, r_bot)),
                    CornerRadius::same(1),
                    alpha(color, 0.35 + 0.65 * c_val),
                );
            }
        }
    }
    response
}

fn tool_color(t: ToolKind, role: Role) -> Color32 {
    if let Role::Agent(k) = role {
        return theme::agent_color(k);
    }
    let pal = theme::pal();
    let fb = hogwatch_engine::theme::Rgb(pal.text3.r(), pal.text3.g(), pal.text3.b());
    theme::to_c32(hogwatch_engine::theme::tool_color_for(
        t,
        pal.light,
        pal.oled_shift,
        fb,
    ))
}

fn proc_tooltip(ui: &mut Ui, f: &Frame, p: &Proc) {
    ui.set_max_width(560.0);
    ui.label(
        RichText::new(&*p.label)
            .font(theme::semibold(13.5))
            .color(theme::text()),
    );
    ui.label(
        RichText::new(format!(
            "{} · PID {} · {} · up {}",
            fmt::proc_kind_label(p),
            p.pid,
            p.image,
            fmt::age(p.age_secs)
        ))
        .color(theme::text3())
        .size(11.5),
    );
    if let Some(c) = &p.cmdline {
        let shown: String = c.chars().take(500).collect();
        ui.label(
            RichText::new(shown)
                .font(theme::mono(11.5))
                .color(theme::text2()),
        );
    }
    ui.label(
        RichText::new(format!(
            "CPU {} now · {} 10-min avg  ·  RAM {}",
            fmt::cpu_pct(p.cpu, f.logical_cpus),
            fmt::cpu_pct(p.cpu_avg_10m, f.logical_cpus),
            fmt::memory_detail(p.mem, p.commit)
        ))
        .color(theme::text2())
        .size(12.0),
    );
    for fl in &p.flags {
        ui.label(
            RichText::new(format!("● {}: {}", fmt::code_name(fl.code), fl.reason))
                .color(theme::severity_color(fl.severity))
                .size(12.0),
        );
    }
}

fn group_tooltip(ui: &mut Ui, f: &Frame, g: &Group, interval: f32) {
    ui.set_max_width(520.0);
    ui.label(
        RichText::new(&*g.title)
            .font(theme::semibold(13.5))
            .color(theme::text()),
    );
    if !g.subtitle.is_empty() {
        ui.label(RichText::new(&*g.subtitle).color(theme::text3()).size(11.5));
    }
    let peak = g.spark.iter().copied().fold(0.0f32, f32::max);
    let win = fmt::spark_window(HISTORY, interval);
    ui.label(
        RichText::new(format!(
            "10-min avg CPU {} · peak {peak:.2} cores ({win}) · RAM {}",
            fmt::cpu_pct(g.cpu_avg_10m, f.logical_cpus),
            fmt::memory_detail(g.mem, g.commit)
        ))
        .color(theme::text2())
        .size(12.0),
    );
    if g.vram_unknown {
        ui.label(
            RichText::new("Some member VRAM values were flagged as impossible by the GPU driver.")
                .color(theme::text3())
                .size(11.5),
        );
    }
    for fl in &g.flags {
        ui.label(
            RichText::new(format!("● {}: {}", fmt::code_name(fl.code), fl.reason))
                .color(theme::severity_color(fl.severity))
                .size(12.0),
        );
    }
}

enum MenuRes {
    Kill(KillPlan),
    Toast(String, bool),
}

fn proc_menu(ui: &mut Ui, f: &Frame, idx: usize) -> Option<MenuRes> {
    let p = &f.procs[idx];
    let mut res = None;
    if ui.button("Copy command line").clicked() {
        ui.ctx()
            .copy_text(p.cmdline.as_deref().unwrap_or(&p.image).to_string());
        res = Some(MenuRes::Toast("Copied command line".into(), true));
        ui.close();
    }
    if ui.button("Copy PID").clicked() {
        ui.ctx().copy_text(p.pid.to_string());
        res = Some(MenuRes::Toast(format!("Copied PID {}", p.pid), true));
        ui.close();
    }
    if let Some(exe) = &p.exe
        && ui.button("Open file location").clicked()
    {
        res = match fmt::open_location(exe) {
            Ok(()) => Some(MenuRes::Toast("Opened file location".into(), true)),
            Err(e) => Some(MenuRes::Toast(format!("Open failed: {e}"), false)),
        };
        ui.close();
    }
    ui.separator();
    let killable = can_kill(p);
    let reason = cannot_kill_reason(p);
    let b1 = ui
        .add_enabled(
            killable,
            egui::Button::new("End process…").shortcut_text("Del"),
        )
        .on_disabled_hover_text(reason);
    if b1.clicked() {
        res = Some(MenuRes::Kill(kill_plan_proc(f, idx, false)));
        ui.close();
    }
    let b2 = ui
        .add_enabled(
            killable,
            egui::Button::new("End process tree…").shortcut_text("Shift+Del"),
        )
        .on_disabled_hover_text(reason);
    if b2.clicked() {
        res = Some(MenuRes::Kill(kill_plan_proc(f, idx, true)));
        ui.close();
    }
    res
}

enum GroupMenuRes {
    Toggle,
    Kill(KillPlan),
    Toast(String, bool),
}

/// The menu for a row inside a multi-selection. `Some(tree)` asks for one combined End plan.
fn multi_menu(ui: &mut Ui, n: usize) -> Option<bool> {
    let mut res = None;
    ui.label(RichText::new(format!("{n} rows selected")).color(theme::text3()));
    ui.separator();
    let read_only = "Process management is read-only on this platform";
    if ui
        .add_enabled(
            hogwatch_engine::WINDOWS,
            egui::Button::new("End selected…").shortcut_text("Del"),
        )
        .on_disabled_hover_text(read_only)
        .clicked()
    {
        res = Some(false);
        ui.close();
    }
    if ui
        .add_enabled(
            hogwatch_engine::WINDOWS,
            egui::Button::new("End selected and their children…").shortcut_text("Shift+Del"),
        )
        .on_disabled_hover_text(read_only)
        .clicked()
    {
        res = Some(true);
        ui.close();
    }
    res
}

fn group_menu(ui: &mut Ui, f: &Frame, gi: usize, open: bool) -> Option<GroupMenuRes> {
    let g = &f.groups[gi];
    let mut res = None;
    if ui
        .button(if open {
            "Collapse group"
        } else {
            "Expand group"
        })
        .clicked()
    {
        res = Some(GroupMenuRes::Toggle);
        ui.close();
    }
    if ui.button("Copy group title").clicked() {
        ui.ctx().copy_text(g.title.to_string());
        res = Some(GroupMenuRes::Toast("Copied group title".into(), true));
        ui.close();
    }
    ui.separator();
    let (total_k, flagged_k) = group_killable_counts(f, gi);
    if flagged_k > 0
        && flagged_k < total_k
        && ui
            .button(format!(
                "End {flagged_k} flagged process{}…",
                if flagged_k == 1 { "" } else { "es" }
            ))
            .clicked()
    {
        res = Some(GroupMenuRes::Kill(kill_plan_group(f, gi, true)));
        ui.close();
    }
    let all_lbl = format!(
        "End all {total_k} process{} in group…",
        if total_k == 1 { "" } else { "es" }
    );
    let btn = ui
        .add_enabled(total_k > 0, egui::Button::new(all_lbl).shortcut_text("Del"))
        .on_disabled_hover_text("No processes in this group can be ended");
    if btn.clicked() {
        res = Some(GroupMenuRes::Kill(kill_plan_group(f, gi, false)));
        ui.close();
    }
    res
}

fn proc_detail(ui: &mut Ui, f: &Frame, i: usize, close: &mut bool) -> Option<DetailAction> {
    let p = &f.procs[i];
    let g = &f.groups[p.group];
    let mut act = None;
    let wide = ui.available_width() >= 1000.0;
    let title = |ui: &mut Ui| {
        ui.label(
            RichText::new(&*p.label)
                .font(theme::semibold(16.0))
                .color(theme::text()),
        );
        ui.label(
            RichText::new(format!("{} · PID {}", fmt::proc_kind_label(p), p.pid))
                .color(theme::text3())
                .size(12.0),
        );
        for fl in &p.flags {
            ui.label(
                RichText::new(format!("● {}", fl.reason))
                    .color(theme::severity_color(fl.severity))
                    .size(12.0),
            );
        }
    };
    if !wide {
        ui.horizontal(|ui| {
            title(ui);
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("×")
                    .on_hover_text("Close detail panel (Esc)")
                    .clicked()
                {
                    *close = true;
                }
            });
        });
    }
    ui.horizontal(|ui| {
        if wide {
            title(ui);
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if wide
                && ui
                    .button("×")
                    .on_hover_text("Close detail panel (Esc)")
                    .clicked()
            {
                *close = true;
            }
            let killable = can_kill(p);
            let reason = cannot_kill_reason(p);
            if ui
                .add_enabled(killable, egui::Button::new("End tree…"))
                .on_disabled_hover_text(reason)
                .clicked()
            {
                act = Some(DetailAction::Kill(kill_plan_proc(f, i, true)));
            }
            if ui
                .add_enabled(killable, egui::Button::new("End process…"))
                .on_disabled_hover_text(reason)
                .clicked()
            {
                act = Some(DetailAction::Kill(kill_plan_proc(f, i, false)));
            }
            if let Some(exe) = &p.exe
                && ui.button("Open location").clicked()
            {
                act = Some(match fmt::open_location(exe) {
                    Ok(()) => DetailAction::Toast("Opened file location".into(), true),
                    Err(e) => DetailAction::Toast(format!("Open failed: {e}"), false),
                });
            }
            if ui.button("Copy cmdline").clicked() {
                ui.ctx()
                    .copy_text(p.cmdline.as_deref().unwrap_or(&p.image).to_string());
                act = Some(DetailAction::Toast("Copied command line".into(), true));
            }
        });
    });

    ui.add_space(4.0);
    let parent = f
        .procs
        .iter()
        .find(|q| q.pid == p.ppid && q.create_time <= p.create_time);
    let parent_link = parent.map(|q| (Sel::Proc(q.pid, q.create_time), f.groups[q.group].key));
    let parent_txt = match parent {
        Some(q) => format!("{} · {}", q.label, q.pid),
        None if p.ppid == 0 => "—".into(),
        None => format!("{} (exited)", p.ppid),
    };
    let vram_txt = match p.vram {
        Some(v) if v > 0 => fmt::bytes(v),
        None if p.vram_raw > 0 => format!("unknown (driver reported {})", fmt::bytes(p.vram_raw)),
        _ => "—".into(),
    };
    type FactRow<'a> = (&'a str, String, Option<(Sel, Option<u64>)>);
    let facts: [FactRow<'_>; 12] = [
        (
            "Group",
            g.title.to_string(),
            Some((Sel::Group(g.key), None)),
        ),
        (
            "Parent",
            parent_txt,
            parent_link.map(|(s, gk)| (s, Some(gk))),
        ),
        ("Running for", fmt::age(p.age_secs), None),
        (
            if hogwatch_engine::WINDOWS {
                "Threads · handles"
            } else {
                "Threads · FDs"
            },
            {
                let td = if p.thread_delta_10m >= 10 {
                    format!("{} (+{})", p.threads, p.thread_delta_10m)
                } else {
                    p.threads.to_string()
                };
                let hd = fmt::handles(p);
                format!("{td} · {hd}")
            },
            None,
        ),
        (
            "CPU now",
            fmt::cpu_pct(p.cpu, f.logical_cpus) + &format!("  ({:.2} cores)", p.cpu),
            None,
        ),
        (
            "CPU 10-min avg",
            fmt::cpu_pct(p.cpu_avg_10m, f.logical_cpus)
                + &format!("  ({:.2} cores)", p.cpu_avg_10m),
            None,
        ),
        (
            if hogwatch_engine::WINDOWS {
                "RAM private"
            } else if cfg!(target_os = "macos") {
                "Footprint / RSS"
            } else {
                "Anonymous RSS"
            },
            fmt::bytes(p.mem),
            None,
        ),
        if cfg!(target_os = "macos") {
            ("Resident size", fmt::bytes(p.working_set), None)
        } else {
            (
                if hogwatch_engine::WINDOWS {
                    "Commit · working set"
                } else {
                    "Anon + swap · RSS"
                },
                format!("{} · {}", fmt::bytes(p.commit), fmt::bytes(p.working_set)),
                None,
            )
        },
        (
            "GPU",
            if p.gpu.is_some_and(|u| u >= 0.5) {
                format!("{} {}", fmt::pct(p.gpu), p.gpu_engine.label())
            } else {
                "—".into()
            },
            None,
        ),
        ("VRAM", vram_txt, None),
        (
            "I/O total (R · W)",
            format!(
                "{} · {}",
                fmt::io_bytes(p.io_available, p.io_read),
                fmt::io_bytes(p.io_available, p.io_write)
            ),
            None,
        ),
        ("Image", p.image.to_string(), None),
    ];

    ScrollArea::vertical()
        .id_salt("proc-detail-scroll")
        .min_scrolled_height(20.)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let per_row = if ui.available_width() >= 900.0 { 6 } else { 4 };
            let cell_w = (ui.available_width() / per_row as f32).floor();
            for row in facts.chunks(per_row) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    for (label, value, link) in row {
                        ui.allocate_ui_with_layout(
                            vec2(cell_w, 34.0),
                            egui::Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(cell_w - 10.0);
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(RichText::new(*label).color(theme::text3()).size(11.0));
                                if let Some((target_sel, expand_key)) = *link {
                                    let resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(value).color(theme::cpu()).size(12.5),
                                        )
                                        .truncate()
                                        .sense(Sense::click()),
                                    );
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if resp.clicked() {
                                        act = Some(DetailAction::Select(target_sel, expand_key));
                                    }
                                } else {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(value).color(theme::text()).size(12.5),
                                        )
                                        .truncate(),
                                    );
                                }
                            },
                        );
                    }
                });
            }
            ui.add_space(4.0);
            let cmd = p
                .cmdline
                .as_deref()
                .or(p.exe.as_deref())
                .unwrap_or("(command line not readable: protected or other-user process)");
            ui.add(
                egui::Label::new(
                    RichText::new(cmd)
                        .font(theme::mono(11.5))
                        .color(theme::text2()),
                )
                .wrap()
                .selectable(true),
            );
        });
    act
}

fn group_detail(
    ui: &mut Ui,
    f: &Frame,
    gi: usize,
    interval: f32,
    close: &mut bool,
) -> Option<DetailAction> {
    let g = &f.groups[gi];
    let mut act = None;
    let (total_k, flagged_k) = group_killable_counts(f, gi);

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(&*g.title)
                .font(theme::semibold(16.0))
                .color(theme::text()),
        );
        if !g.subtitle.is_empty() {
            ui.label(RichText::new(&*g.subtitle).color(theme::text3()).size(12.0));
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if ui
                .button("×")
                .on_hover_text("Close detail panel (Esc)")
                .clicked()
            {
                *close = true;
            }
            let all_btn = ui
                .add_enabled(
                    total_k > 0,
                    egui::Button::new(format!("End all {total_k}…")),
                )
                .on_disabled_hover_text("All processes in this group are protected");
            if all_btn.clicked() {
                act = Some(DetailAction::Kill(kill_plan_group(f, gi, false)));
            }
            if flagged_k > 0
                && flagged_k < total_k
                && ui.button(format!("End {flagged_k} flagged…")).clicked()
            {
                act = Some(DetailAction::Kill(kill_plan_group(f, gi, true)));
            }
        });
    });

    ui.add_space(6.0);
    // Dedicated side-by-side partition so the sparkline never overlaps summary or flag text.
    let show_spark = ui.available_width() >= 780.0;
    let spark_w = if show_spark { 280.0 } else { 0.0 };
    let left_w = (ui.available_width() - if show_spark { spark_w + 16.0 } else { 0.0 }).max(200.0);
    let body_h = ui.available_height().max(40.0);

    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(left_w, body_h), egui::Layout::top_down(Align::Min), |ui| {
            ScrollArea::vertical().id_salt("group-detail-scroll").max_height(body_h).show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} processes · CPU {} now, {} 10-min avg · RAM {} · GPU {} · VRAM {}",
                        g.members.len(),
                        fmt::cpu_pct(g.cpu, f.logical_cpus),
                        fmt::cpu_pct(g.cpu_avg_10m, f.logical_cpus),
                        fmt::memory_detail(g.mem, g.commit),
                        fmt::pct(g.gpu),
                        if !hogwatch_engine::WINDOWS {"—".into()} else if g.vram_unknown { format!("{} + unknown", fmt::bytes(g.vram)) } else { fmt::bytes(g.vram) }
                    ))
                    .color(theme::text2()),
                );
                for fl in &g.flags {
                    ui.label(RichText::new(format!("● {}: {}", fmt::code_name(fl.code), fl.reason)).color(theme::severity_color(fl.severity)));
                }
                let flagged: Vec<&Proc> = g.members.iter().map(|&m| &f.procs[m]).filter(|p| !p.flags.is_empty()).collect();
                if !flagged.is_empty() {
                    ui.add_space(4.0);
                    for p in &flagged {
                        for fl in &p.flags {
                            let resp = ui.add(
                                egui::Label::new(
                                    RichText::new(format!("● {} ({}): {}", p.label, p.pid, fl.reason))
                                        .color(theme::severity_color(fl.severity))
                                        .size(12.5),
                                )
                                .sense(Sense::click()),
                            );
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if resp.clicked() {
                                act = Some(DetailAction::Select(Sel::Proc(p.pid, p.create_time), Some(g.key)));
                            }
                        }
                    }
                }
            });
        });

        if show_spark {
            ui.add_space(16.0);
            ui.allocate_ui_with_layout(vec2(spark_w, body_h), egui::Layout::top_down(Align::Min), |ui| {
                let peak = g.spark.iter().copied().fold(0.0f32, f32::max).max(0.25);
                let win = fmt::spark_window(HISTORY, interval);
                ui.label(RichText::new(format!("CPU cores · {win} · peak {peak:.2}")).color(theme::text3()).size(11.0));
                let (sr, _) = ui.allocate_exact_size(vec2(spark_w, (body_h - 20.0).max(24.0)), Sense::hover());
                widgets::sparkline(ui.painter(), sr, &g.spark, peak * 1.1, theme::cpu());
            });
        }
    });
    act
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_drop_trend_then_vram_as_the_window_narrows() {
        let wide = Columns::new(1400.0, true, true);
        assert!(wide.trend.is_some() && wide.vram.is_some());
        let mid = Columns::new(900.0, true, true);
        assert!(mid.trend.is_none() && mid.vram.is_some());
        let narrow = Columns::new(700.0, true, true);
        assert!(narrow.vram.is_none());
        assert!(narrow.name_right > 200.0);
        let cpu_only = Columns::new(1400., false, false);
        assert!(cpu_only.gpu.is_none() && cpu_only.vram.is_none());
        assert!(cpu_only.name_right > wide.name_right);
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;
    use eframe::App as _;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput};
    use hogwatch_core::{Role, ToolKind};
    use hogwatch_engine::model::{Group, Proc};

    // Odd PIDs never exist on Windows; no test here confirms an End either way.
    fn frame() -> Frame {
        let mut f = Frame {
            seq: 1,
            logical_cpus: 4,
            ..Frame::default()
        };
        for (gi, key) in [(0usize, 0xa1_u64), (1, 0xb2)] {
            f.groups.push(Group {
                key,
                kind: OwnerKind::App,
                agent: None,
                title: format!("Group {gi}").into(),
                subtitle: "".into(),
                members: vec![gi * 2, gi * 2 + 1],
                cpu: 2.0 - gi as f32,
                cpu_avg_10m: 1.,
                mem: 1 << 20,
                commit: 0,
                gpu: None,
                vram: 0,
                vram_unknown: true,
                spark: vec![1.].into(),
                flags: vec![],
                worst: None,
            });
            for j in 0..2 {
                f.procs.push(Proc {
                    pid: 900_001 + (gi * 2 + j) as u32 * 2,
                    // proc 0.1 is a child of proc 0.0, so ending proc 0.0 alone would orphan it.
                    ppid: if gi == 0 && j == 1 { 900_001 } else { 0 },
                    create_time: 7,
                    group: gi,
                    tree_parent: None,
                    image: "tool".into(),
                    label: format!("proc {gi}.{j}").into(),
                    exe: None,
                    cmdline: None,
                    role: Role::Plain,
                    tool: ToolKind::Build,
                    cpu: 1.,
                    cpu_avg_10m: 1.,
                    mem: 1234,
                    commit: 0,
                    working_set: 0,
                    gpu: None,
                    gpu_engine: Default::default(),
                    vram: None,
                    vram_raw: 0,
                    age_secs: 1,
                    threads: 1,
                    handles: 1,
                    handle_delta_10m: 0,
                    thread_delta_10m: 0,
                    io_available: false,
                    handles_available: false,
                    io_read: 0,
                    io_write: 0,
                    orphaned: false,
                    hung_secs: 0,
                    flags: vec![],
                    worst: None,
                });
            }
        }
        f
    }

    struct Rig {
        ctx: egui::Context,
        app: HogApp,
        host: eframe::Frame,
        f: Arc<Frame>,
        time: f64,
        mods: Modifiers,
    }

    impl Rig {
        fn new() -> Self {
            Self::with(frame())
        }

        fn with(f: Frame) -> Self {
            let f = Arc::new(f);
            let (tx, _rx) = mpsc::channel();
            let settings = Settings {
                interval: 60.0,
                ..Settings::default()
            };
            // No test here reads sensors. With their tiles off, this machine's readings
            // cannot change the layout between measuring a row and clicking it.
            let mut layout = Layout::default();
            for group in hogwatch_engine::sensors::Group::ALL {
                layout.set(Tile::Sensor(group), false);
            }
            let mut app = HogApp::new(
                Arc::new(Mutex::new(Some(f.clone()))),
                tx,
                None,
                settings,
                ThemeRegistry::load(),
                layout,
                None,
            );
            app.sensors.open = false;
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let mut rig = Self {
                ctx,
                app,
                host: eframe::Frame::_new_kittest(),
                f,
                time: 0.0,
                mods: Modifiers::NONE,
            };
            for _ in 0..3 {
                rig.step(vec![]);
            }
            rig
        }

        fn step(&mut self, mut events: Vec<Event>) {
            self.time += 0.05;
            events.insert(0, Event::ModifiersChanged(self.mods));
            let mut raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1360., 850.))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            self.app.raw_input_hook(&self.ctx, &mut raw);
            let (app, host) = (&mut self.app, &mut self.host);
            let _ = theme::headless(&self.ctx, raw, |ui| app.ui(ui, host));
        }

        fn row_rect(&self, row: Row) -> Rect {
            self.ctx
                .read_response(Id::unique(("row", row_id(&self.f, row))))
                .expect("row drawn")
                .rect
        }

        fn press(&mut self, pos: Pos2, button: PointerButton) {
            self.step(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.step(vec![Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: self.mods,
                }]);
            }
        }

        fn click(&mut self, pos: Pos2) {
            self.press(pos, PointerButton::Primary);
            self.time += 1.0;
        }

        fn double_click(&mut self, pos: Pos2) {
            self.press(pos, PointerButton::Primary);
            self.press(pos, PointerButton::Primary);
            self.time += 1.0;
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) {
            self.mods = modifiers;
            for pressed in [true, false] {
                self.step(vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }]);
            }
            self.mods = Modifiers::NONE;
        }

        /// Click a row's name with the given modifiers held.
        fn click_sel(&mut self, sel: Sel, mods: Modifiers) {
            let row = *self
                .app
                .rows
                .iter()
                .find(|&&r| is_sel(&self.f, r, sel))
                .expect("row in table");
            let r = self.row_rect(row);
            self.mods = mods;
            self.click(pos2(r.left() + 200.0, r.center().y));
            self.mods = Modifiers::NONE;
        }

        fn proc_sel(&self, i: usize) -> Sel {
            Sel::Proc(self.f.procs[i].pid, self.f.procs[i].create_time)
        }

        fn plan_pids(&self) -> Vec<u32> {
            let mut v: Vec<u32> = self
                .app
                .kill
                .as_ref()
                .map_or(vec![], |p| p.targets.iter().map(|t| t.pid).collect());
            v.sort_unstable();
            v
        }

        fn open(&self, gi: usize) -> bool {
            self.app.expanded.contains(&self.f.groups[gi].key)
        }
    }

    #[test]
    fn a_click_selects_a_group_and_the_chevron_or_a_double_click_opens_it() {
        let mut rig = Rig::new();
        let r = rig.row_rect(Row::Group(1));
        let name = pos2(r.left() + 200.0, r.center().y);
        let open = rig.open(1);

        rig.click(name);
        assert_eq!(rig.app.selected, Some(Sel::Group(0xb2)));
        assert_eq!(rig.open(1), open, "a click only selects");

        rig.double_click(name);
        assert_eq!(rig.open(1), !open, "a double-click toggles");

        let r = rig.row_rect(Row::Group(1));
        rig.click(pos2(r.left() + 14.0, r.center().y));
        assert_eq!(rig.open(1), open, "the chevron toggles");
        rig.double_click(pos2(r.left() + 14.0, r.center().y));
        assert_eq!(
            rig.open(1),
            !open,
            "a double-click on the chevron toggles once"
        );
    }

    #[test]
    fn a_right_click_selects_its_row_and_tab_switches_categories() {
        let mut rig = Rig::new();
        let r = rig.row_rect(Row::Group(0));
        rig.press(
            pos2(r.left() + 200.0, r.center().y),
            PointerButton::Secondary,
        );
        assert_eq!(rig.app.selected, Some(Sel::Group(0xa1)));
        assert!(rig.app.kill.is_none());
        rig.key(Key::Escape, Modifiers::NONE);

        let before = rig.app.tab;
        rig.key(Key::Tab, Modifiers::NONE);
        assert_eq!(rig.app.tab, step_tab(before, 1));
        rig.key(Key::Tab, Modifiers::SHIFT);
        assert_eq!(rig.app.tab, before);
        // Tab never leaves a widget focused, so the arrows still move the selection.
        assert!(rig.ctx.memory(|m| m.focused()).is_none());
        rig.app.selected = None;
        rig.key(Key::ArrowDown, Modifiers::NONE);
        assert!(rig.app.selected.is_some());
    }

    fn ending(rig: &Rig) -> bool {
        rig.app
            .toast
            .as_ref()
            .is_some_and(|(msg, ..)| msg.starts_with("Ending"))
    }

    #[test]
    fn the_end_confirmation_takes_n_and_t_from_the_keyboard() {
        let mut rig = Rig::new();
        let p = &rig.f.procs[0];
        rig.app.selected = Some(Sel::Proc(p.pid, p.create_time));
        rig.key(Key::Delete, Modifiers::NONE);
        // Process management is read-only off Windows, where Delete only explains why.
        assert_eq!(rig.app.kill.is_some(), hogwatch_engine::WINDOWS);
        if !hogwatch_engine::WINDOWS {
            return;
        }
        assert_eq!(rig.app.kill.as_ref().unwrap().orphan_children, 1);
        rig.key(Key::T, Modifiers::NONE);
        let plan = rig
            .app
            .kill
            .as_ref()
            .expect("T re-plans and keeps the dialog open");
        assert_eq!(plan.targets.len(), 2, "T includes the child");
        rig.key(Key::N, Modifiers::NONE);
        assert!(rig.app.kill.is_none(), "N cancels");
        assert!(!ending(&rig));
    }

    #[test]
    fn cancel_wins_over_y_and_a_repeated_y_ends_nothing() {
        if !hogwatch_engine::WINDOWS {
            return;
        }
        let mut rig = Rig::new();
        let p = &rig.f.procs[2];
        rig.app.selected = Some(Sel::Proc(p.pid, p.create_time));
        let key = |key, repeat| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: Modifiers::NONE,
        };
        // Y held down from before the dialog opened keeps repeating into it.
        rig.step(vec![key(Key::Y, false)]);
        rig.key(Key::Delete, Modifiers::NONE);
        rig.step(vec![key(Key::Y, true)]);
        assert!(
            rig.app.kill.is_some() && !ending(&rig),
            "a repeated Y ends nothing"
        );
        rig.step(vec![Event::Key {
            key: Key::Y,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        // N and Y in the same frame: cancel wins.
        rig.time += 1.0;
        rig.step(vec![key(Key::N, false), key(Key::Y, false)]);
        assert!(rig.app.kill.is_none());
        assert!(!ending(&rig), "cancel wins over Y");
    }

    #[test]
    fn the_end_dialog_takes_an_answer_only_once_it_has_been_seen() {
        // Process 0 cannot be opened, so an accepted plan ends nothing.
        let plan = || KillPlan {
            title: "End nothing?".into(),
            targets: vec![hogwatch_engine::kill::KillTarget {
                pid: 0,
                create_time: 0,
                label: "nothing".into(),
                other_group: None,
                group: "nothing".into(),
            }],
            skipped: 0,
            orphan_children: 0,
            single_anchor: None,
            grouped: false,
        };
        // Pressed and released in one frame, or egui would call the next one a repeat.
        let y = || {
            let key = |pressed| Event::Key {
                key: Key::Y,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            vec![key(true), key(false)]
        };
        let mut rig = Rig::new();
        rig.time += 1.0;
        rig.app.kill = Some(plan());
        rig.step(y());
        assert!(rig.app.kill.is_some(), "Y came before the dialog");
        // A long time without a frame: nobody has seen the dialog's first one yet.
        rig.time += 1.0;
        rig.step(y());
        assert!(rig.app.kill.is_some(), "Y came with the dialog");
        rig.step(y());
        assert!(rig.app.kill.is_some(), "the dialog is 0.05 s old");

        // Another dialog in its place waits again, even without a frame between them.
        rig.time += 1.0;
        rig.step(vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(rig.app.kill.is_none());
        rig.app.kill = Some(plan());
        rig.step(y());
        assert!(
            rig.app.kill.is_some(),
            "the wait of the last dialog is over"
        );
        rig.app.kill_shown = Some((0, Some(0.0)));
        rig.step(y());
        assert!(rig.app.kill.is_some(), "that dialog was up many frames ago");
        // egui may lay out one frame twice. The second time is not a later frame.
        let frame = rig.app.kill_shown.expect("the dialog is up").0 + 1;
        rig.app.kill_shown = Some((frame, None));
        rig.step(vec![]);
        assert_eq!(rig.app.kill_shown, Some((frame, None)));

        assert!(!ending(&rig));
        rig.step(vec![]);
        rig.time += 0.2;
        rig.step(y());
        assert!(rig.app.kill.is_none() && ending(&rig));
    }

    #[test]
    fn f8_and_f9_pages_exclude_each_other() {
        let mut rig = Rig::new();
        rig.key(Key::F8, Modifiers::NONE);
        assert!(rig.app.io.open && !rig.app.memory_open);
        rig.key(Key::F9, Modifiers::NONE);
        assert!(
            rig.app.memory_open && !rig.app.io.open,
            "F9 replaces the I/O page"
        );
        rig.key(Key::F8, Modifiers::NONE);
        assert!(
            rig.app.io.open && !rig.app.memory_open,
            "F8 replaces the Memory page"
        );
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(
            !rig.app.io.open && !rig.app.memory_open,
            "Esc returns to the dashboard"
        );
    }

    #[test]
    fn a_page_over_the_table_keeps_keys_from_the_hidden_rows() {
        for open in [Key::F8, Key::F9, Key::S] {
            let mut rig = Rig::new();
            let sel = rig.proc_sel(2);
            rig.app.selected = Some(sel);
            // Paused, so that no page reads this machine or sends a probe.
            rig.app.paused = true;
            rig.app.force_refresh = true;
            rig.key(open, Modifiers::NONE);
            assert!(rig.app.overlay_open(), "{open:?}");
            // Processes end while the page is open, so the hidden rows no longer match the frame.
            let mut newer = frame();
            newer.seq = 2;
            newer.groups.truncate(1);
            newer.procs.truncate(2);
            *rig.app.slot.lock().unwrap() = Some(Arc::new(newer));
            rig.step(vec![]);

            let expanded = rig.app.expanded.clone();
            for (key, modifiers) in [
                (Key::A, Modifiers::COMMAND),
                (Key::ArrowDown, Modifiers::NONE),
                (Key::ArrowDown, Modifiers::SHIFT),
                (Key::ArrowUp, Modifiers::NONE),
                (Key::ArrowLeft, Modifiers::NONE),
                (Key::ArrowRight, Modifiers::NONE),
                (Key::Enter, Modifiers::NONE),
                (Key::Delete, Modifiers::NONE),
                (Key::Delete, Modifiers::SHIFT),
            ] {
                rig.key(key, modifiers);
                assert!(rig.app.overlay_open(), "{open:?}: {key:?} left the page");
                assert!(rig.app.kill.is_none(), "{open:?}: {key:?} planned an End");
                assert!(rig.app.multi.is_empty(), "{open:?}: {key:?} marked rows");
                assert_eq!(rig.app.selected, Some(sel), "{open:?}: {key:?}");
                assert!(rig.app.expanded == expanded, "{open:?}: {key:?}");
            }
        }
    }

    #[test]
    fn esc_leaves_a_text_field_before_anything_else() {
        let mut rig = Rig::new();
        let sel = rig.proc_sel(2);
        rig.app.paused = true;
        rig.app.expanded.extend([0xa1, 0xb2]);
        rig.app.expanded_gen += 1;
        rig.app.filter = "proc".into();
        rig.app.filter_gen += 1;
        rig.step(vec![]);
        rig.app.selected = Some(sel);
        rig.app.multi = vec![sel, rig.proc_sel(0)];

        rig.key(Key::F8, Modifiers::NONE);
        for _ in 0..60 {
            rig.key(Key::Tab, Modifiers::NONE);
            if HogApp::typing(&rig.ctx) {
                break;
            }
        }
        assert!(HogApp::typing(&rig.ctx), "Tab reaches the target box");
        let untouched = |rig: &Rig| {
            rig.app.multi.len() == 2 && rig.app.filter == "proc" && rig.app.selected == Some(sel)
        };
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(!HogApp::typing(&rig.ctx) && rig.app.io.open);
        assert!(untouched(&rig), "the hidden dashboard took the key");
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(!rig.app.io.open && untouched(&rig));

        // In the filter, Esc empties it and keeps the marked rows.
        rig.key(Key::F, Modifiers::COMMAND);
        rig.step(vec![]);
        assert!(HogApp::typing(&rig.ctx));
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(rig.app.filter.is_empty() && !HogApp::typing(&rig.ctx));
        assert_eq!(rig.app.multi.len(), 2);
        // In an empty one it only takes the keyboard away.
        rig.app.multi.clear();
        rig.key(Key::F, Modifiers::COMMAND);
        rig.step(vec![]);
        assert!(HogApp::typing(&rig.ctx));
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(!HogApp::typing(&rig.ctx));
        assert_eq!(rig.app.selected, Some(sel));
        rig.key(Key::Escape, Modifiers::NONE);
        assert_eq!(rig.app.selected, None);
    }

    #[test]
    fn dialogs_keep_keyboard_focus_on_their_buttons() {
        if !hogwatch_engine::WINDOWS {
            return;
        }
        let mut rig = Rig::new();
        let p = &rig.f.procs[2];
        rig.app.selected = Some(Sel::Proc(p.pid, p.create_time));
        rig.key(Key::Delete, Modifiers::NONE);
        assert!(rig.app.kill.is_some());
        rig.key(Key::Tab, Modifiers::NONE);
        let focused = rig.ctx.memory(|m| m.focused());
        assert!(focused.is_some(), "Tab reaches a button in the dialog");
        rig.step(vec![]);
        assert_eq!(
            rig.ctx.memory(|m| m.focused()),
            focused,
            "and it keeps focus"
        );
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(rig.app.kill.is_none());
    }

    #[test]
    fn ctrl_shift_and_ctrl_a_build_one_combined_end() {
        let mut rig = Rig::new();
        rig.app.expanded.extend([0xa1, 0xb2]);
        rig.app.expanded_gen += 1;
        rig.step(vec![]);
        rig.step(vec![]);
        let (p0, p1, p2) = (rig.proc_sel(0), rig.proc_sel(1), rig.proc_sel(2));
        let pid = |i: usize| rig.f.procs[i].pid;
        let (pid0, pid1, pid2, pid3) = (pid(0), pid(1), pid(2), pid(3));

        rig.click_sel(p0, Modifiers::NONE);
        assert!(rig.app.multi.is_empty());
        rig.click_sel(p2, Modifiers::COMMAND);
        assert_eq!(rig.app.multi, vec![p0, p2]);
        assert_eq!(
            rig.app.selected,
            Some(p2),
            "the details follow the last click"
        );
        rig.key(Key::Delete, Modifiers::NONE);
        if hogwatch_engine::WINDOWS {
            let plan = rig.app.kill.as_ref().expect("one combined plan");
            assert!(plan.grouped);
            assert_eq!(plan.title, "End 2 processes in 2 groups?");
            assert_eq!(rig.plan_pids(), vec![pid0, pid2]);
        }
        rig.key(Key::N, Modifiers::NONE);
        assert!(rig.app.kill.is_none());
        assert_eq!(rig.app.multi.len(), 2, "cancelling keeps the selection");

        // Ctrl+click again removes a row; a plain click starts over.
        rig.click_sel(p2, Modifiers::COMMAND);
        assert_eq!(rig.app.multi, vec![p0]);
        rig.click_sel(Sel::Group(0xa1), Modifiers::NONE);
        assert!(rig.app.multi.is_empty());
        rig.click_sel(p1, Modifiers::SHIFT);
        assert_eq!(rig.app.multi, vec![Sel::Group(0xa1), p0, p1]);
        rig.key(Key::Delete, Modifiers::NONE);
        if hogwatch_engine::WINDOWS {
            let plan = rig.app.kill.as_ref().expect("plan");
            assert_eq!(plan.title, "End 2 processes in Group 0?");
            assert_eq!(rig.plan_pids(), vec![pid0, pid1]);
        }
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(rig.app.kill.is_none());

        rig.key(Key::A, Modifiers::COMMAND);
        assert_eq!(rig.app.multi.len(), rig.app.rows.len());
        assert_eq!(rig.app.rows.len(), 6);
        // A right-click inside the selection keeps all of it for the menu.
        let r = rig.row_rect(Row::Group(1));
        rig.press(
            pos2(r.left() + 200.0, r.center().y),
            PointerButton::Secondary,
        );
        assert_eq!(rig.app.multi.len(), 6);
        assert!(rig.app.menu_open_last_frame, "the selection menu is open");
        rig.key(Key::Escape, Modifiers::NONE);
        assert_eq!(rig.app.multi.len(), 6, "Esc only closes the menu");
        rig.key(Key::Delete, Modifiers::SHIFT);
        if hogwatch_engine::WINDOWS {
            let plan = rig.app.kill.as_ref().expect("plan");
            assert_eq!(plan.title, "End 4 processes in 2 groups?");
            assert_eq!(rig.plan_pids(), vec![pid0, pid1, pid2, pid3]);
            // The first Esc closes the confirmation. Off Windows no plan opens, so there is
            // nothing to close and the next Esc below clears the selection.
            rig.key(Key::Escape, Modifiers::NONE);
        }
        assert!(rig.app.kill.is_none());
        assert_eq!(rig.app.multi.len(), 6);
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(rig.app.multi.is_empty(), "Esc clears the selection");

        // Shift+arrow extends from the anchor; a plain arrow selects one row again.
        rig.click_sel(p0, Modifiers::NONE);
        rig.key(Key::ArrowDown, Modifiers::SHIFT);
        rig.key(Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(rig.app.multi.len(), 3);
        rig.key(Key::ArrowDown, Modifiers::NONE);
        assert!(rig.app.multi.is_empty());
    }

    #[test]
    fn ctrl_click_deselect_moves_the_details_off_the_removed_row() {
        let mut rig = Rig::new();
        rig.app.expanded.extend([0xa1, 0xb2]);
        rig.app.expanded_gen += 1;
        rig.step(vec![]);
        let (p0, p2) = (rig.proc_sel(0), rig.proc_sel(2));
        rig.click_sel(p0, Modifiers::NONE);
        rig.click_sel(p2, Modifiers::COMMAND);
        rig.click_sel(p2, Modifiers::COMMAND);
        assert_eq!(rig.app.multi, vec![p0]);
        assert_eq!(rig.app.selected, Some(p0), "details leave the removed row");
        assert_eq!(rig.app.anchor, Some(p0));
        rig.click_sel(p0, Modifiers::COMMAND);
        assert!(rig.app.multi.is_empty());
        assert_eq!(rig.app.selected, None, "the last row can be deselected");
        rig.key(Key::Delete, Modifiers::NONE);
        assert!(rig.app.kill.is_none(), "nothing is left to end");
    }

    #[test]
    fn an_end_plans_only_picks_still_in_view() {
        let mut rig = Rig::new();
        rig.app.expanded.extend([0xa1, 0xb2]);
        rig.app.expanded_gen += 1;
        rig.step(vec![]);
        let (p0, p2) = (rig.proc_sel(0), rig.proc_sel(2));
        rig.click_sel(p0, Modifiers::NONE);
        rig.click_sel(p2, Modifiers::COMMAND);
        assert_eq!(rig.app.multi.len(), 2);
        // Closing p2's group and pressing Delete in the same frame, before the table prunes.
        rig.app.expanded.remove(&0xb2);
        rig.app.expanded_gen += 1;
        rig.key(Key::Delete, Modifiers::NONE);
        if hogwatch_engine::WINDOWS {
            assert_eq!(rig.plan_pids(), vec![rig.f.procs[0].pid]);
        }
        assert_eq!(rig.app.multi, vec![p0]);
    }

    #[test]
    fn ctrl_a_over_a_group_never_pulls_in_what_a_launcher_shields() {
        // Group 0: a protected launcher and an agent below it in the same group.
        let mut f = frame();
        f.procs[0].role = Role::Launcher;
        f.procs[1].role = Role::Agent(hogwatch_core::AgentKind::ClaudeCode);
        f.procs[1].tree_parent = Some(0);
        let mut rig = Rig::with(f);
        rig.app.expanded.extend([0xa1, 0xb2]);
        rig.app.expanded_gen += 1;
        rig.step(vec![]);
        rig.key(Key::A, Modifiers::COMMAND);
        assert_eq!(rig.app.multi.len(), 6, "both groups and their four rows");
        rig.key(Key::Delete, Modifiers::SHIFT);
        if hogwatch_engine::WINDOWS {
            let pid = |i: usize| rig.f.procs[i].pid;
            let plan = rig.app.kill.as_ref().expect("group 1 still has targets");
            assert_eq!(rig.plan_pids(), vec![pid(2), pid(3)]);
            assert_eq!(plan.skipped, 2, "the launcher and its agent");
        }
        rig.key(Key::Escape, Modifiers::NONE);
        assert!(rig.app.kill.is_none() && rig.app.kill_multi.is_none());
    }
}
