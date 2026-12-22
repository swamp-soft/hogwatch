//! Interactive TrueColor TUI application state, layout, rendering, and keyboard/mouse handling.

#[path = "agents.rs"]
mod agents;
#[path = "configure.rs"]
mod configure;
#[path = "displays.rs"]
mod displays;
#[path = "iostats.rs"]
mod iostats;
#[path = "memory.rs"]
mod memory;
#[path = "room.rs"]
mod room;
#[path = "sensor_setup.rs"]
mod sensor_setup;
#[path = "sensors.rs"]
mod sensors;
#[path = "specs.rs"]
mod specs;

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hogwatch_core::{OwnerKind, Severity};
use hogwatch_engine::dashboard::{Layout, Start, Tile};
use hogwatch_engine::fmt;
use hogwatch_engine::kill::{
    KillPlan, KillReport, Pick, can_kill, cannot_kill_reason, group_killable_counts,
    kill_plan_alert, kill_plan_group, kill_plan_many, kill_plan_proc, spawn_kill_worker,
};
use hogwatch_engine::model::{Frame, Group, HISTORY, Proc};
use hogwatch_engine::sampler::{Command, agent_name};
use hogwatch_engine::settings::{Settings, SortKey, VALID_INTERVALS};
use hogwatch_engine::theme::{Theme, ThemeRegistry};

use crate::canvas::{self, Canvas, Rect, Rgb, Style};
use crate::term::{Event, Key, Modifiers, MouseKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    All,
    Flagged,
    Kind(OwnerKind),
}

/// How long a confirmation must have been on screen, with no key pressed, before Y answers it.
/// Queued and pasted keys arrive faster than this. A key held down may not, because it repeats only
/// after a pause of its own. [`Modifiers::repeat`] marks it where the terminal reports it.
const CONFIRM_DELAY: Duration = Duration::from_millis(200);

const TABS: [(Tab, &str, char); 7] = [
    (Tab::All, "All", '1'),
    (Tab::Flagged, "Flag", '2'),
    (Tab::Kind(OwnerKind::Agent), "Agents", '3'),
    (Tab::Kind(OwnerKind::Game), "Games", '4'),
    (Tab::Kind(OwnerKind::App), "Apps", '5'),
    (Tab::Kind(OwnerKind::Background), "Bg", '6'),
    (
        Tab::Kind(OwnerKind::System),
        if cfg!(windows) { "Win" } else { "Sys" },
        '7',
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Sel {
    Group(u64),
    Proc(u32, i64),
}

#[derive(Debug, Clone, Copy)]
enum Row {
    Group(usize),
    Proc {
        idx: usize,
        depth: u8,
        last_sibling: bool,
    },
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

#[derive(Debug, Clone, Copy)]
enum HitAction {
    Tab(Tab),
    Interval(f32),
    TogglePause,
    CycleTheme,
    ToggleAvg,
    ToggleCompact,
    Sensor(hogwatch_engine::sensors::Group),
    SensorSetup,
    /// The I/O dashboard line: open the I/O page.
    Io,
    ToggleAlertsCollapse,
    ToggleAlertsOpen,
    Sort(SortKey),
    SelectAlert(usize),
    KillAlert(usize),
    Row(usize),
    CloseDetail,
}

#[derive(Debug, Clone, Copy)]
struct HitBox {
    rect: Rect,
    action: HitAction,
}

#[derive(Debug)]
pub struct TuiApp {
    slot: Arc<Mutex<Option<Arc<Frame>>>>,
    cmd: Option<Sender<Command>>,
    kill_rx: Receiver<KillReport>,
    kill_tx: Sender<KillReport>,
    frame: Option<Arc<Frame>>,
    paused: bool,
    paused_at: Option<String>,
    force_refresh: bool,
    interval: f32,
    sort: SortKey,
    desc: bool,
    avg_mode: bool,
    compact_cards: bool,
    tab: Tab,
    filter: String,
    filter_focus: bool,
    filter_gen: u64,
    expanded: HashSet<u64>,
    expanded_gen: u64,
    selected: Option<Sel>,
    /// Rows marked with Insert; Del or x ends all of them in one confirmation.
    marks: Vec<Sel>,
    /// The marks a combined End plan came from, so T can re-plan it with children.
    kill_marks: Option<Vec<Sel>>,
    scroll: usize,
    table_visible: usize,
    alerts_collapsed: bool,
    alerts_open: bool,
    detail_open: bool,
    help_open: bool,
    kill: Option<KillPlan>,
    kill_scroll: usize,
    /// The last drawn frame shows a confirmation, and that confirmation takes the next key.
    asked: bool,
    /// When that confirmation reached the terminal, or the last key since then.
    asked_since: Option<Instant>,
    toast: Option<(String, Instant, bool)>,
    rows: Vec<Row>,
    row_cache: Option<RowCacheKey>,
    hits: Vec<HitBox>,
    table_rect: Rect,
    themes: ThemeRegistry,
    theme: Theme,
    oled_origin: Instant,
    last_oled_pos: (u16, u16),
    theme_changed: bool,
    pub sensors: hogwatch_engine::sensors::Monitor,
    /// Network and disk counters and latency probes: the I/O page (F8) and dashboard line.
    pub io: hogwatch_engine::iostats::Monitor,
    io_page: iostats::Page,
    layout: Layout,
    editor: Option<configure::Editor>,
    screens: Option<displays::Screen>,
    sensor_scroll: usize,
    /// The Memory page (F9) and its first visible row of sections.
    memory_open: bool,
    memory_scroll: usize,
    setup: hogwatch_engine::sensors::setup::Setup,
    agents: Option<agents::Screen>,
    room: Option<room::Room>,
    specs: specs::Specs,
    reviewing_helper: bool,
    pub quit: bool,
}

impl TuiApp {
    pub fn new(
        slot: Arc<Mutex<Option<Arc<Frame>>>>,
        cmd: Sender<Command>,
        settings: &Settings,
        themes: ThemeRegistry,
        layout: Layout,
    ) -> Self {
        let (kill_tx, kill_rx) = mpsc::channel();
        let theme = themes.resolve(&settings.theme).clone();
        let mut sensors = hogwatch_engine::sensors::Monitor::default();
        sensors.open = layout.start == Start::Sensors;
        Self {
            slot,
            cmd: Some(cmd),
            kill_rx,
            kill_tx,
            frame: None,
            paused: false,
            paused_at: None,
            force_refresh: false,
            interval: settings.interval,
            sort: settings.sort,
            desc: settings.desc,
            avg_mode: settings.avg_mode,
            compact_cards: settings.compact_cards,
            tab: if layout.start == Start::Agents {
                Tab::Kind(OwnerKind::Agent)
            } else {
                Tab::All
            },
            filter: String::new(),
            filter_focus: false,
            filter_gen: 0,
            expanded: HashSet::new(),
            expanded_gen: 0,
            selected: None,
            marks: Vec::new(),
            kill_marks: None,
            scroll: 0,
            table_visible: 10,
            alerts_collapsed: false,
            alerts_open: false,
            detail_open: false,
            help_open: false,
            kill: None,
            kill_scroll: 0,
            asked: false,
            asked_since: None,
            toast: None,
            rows: Vec::with_capacity(256),
            row_cache: None,
            hits: Vec::with_capacity(64),
            table_rect: Rect::new(0, 0, 0, 0),
            themes,
            theme,
            oled_origin: Instant::now(),
            last_oled_pos: (0, 0),
            theme_changed: true,
            room: (layout.start == Start::Room).then(room::Room::default),
            specs: Default::default(),
            layout,
            editor: None,
            screens: None,
            sensors,
            io: Default::default(),
            io_page: Default::default(),
            sensor_scroll: 0,
            memory_open: false,
            memory_scroll: 0,
            setup: Default::default(),
            agents: None,
            reviewing_helper: false,
            quit: false,
        }
    }

    pub fn needs_sensors(&self) -> bool {
        self.agents.is_some()
            || self.specs.reader.page.is_some()
            || self.setup.is_open()
            || self.layout.fan_count() > 0
            || (self.screens.is_none()
                && (self.editor.is_some() || self.sensors.open || self.layout.needs_sensors()))
    }

    pub fn prefs_snapshot(&self) -> (u32, bool, SortKey, bool, bool, String) {
        (
            self.interval.to_bits(),
            self.avg_mode,
            self.sort,
            self.desc,
            self.compact_cards,
            self.theme.id.clone(),
        )
    }

    pub fn save_settings(&self) {
        // The desktop may have saved a new size or pin while this terminal ran.
        let mut s = Settings::load();
        s.interval = self.interval;
        s.avg_mode = self.avg_mode;
        s.sort = self.sort;
        s.desc = self.desc;
        s.compact_cards = self.compact_cards;
        s.theme = self.theme.id.clone();
        s.save();
    }

    /// Drop the sampler command sender so the sampler thread exits cleanly before join.
    pub fn close_sampler(&mut self) {
        self.cmd.take();
    }

    /// Use default tiles with invented sensors and I/O (used for `--qa-demo`).
    pub fn with_demo(mut self) -> Self {
        self.layout = Layout::default();
        self.sensors.open = false;
        self.room = None;
        self.sensors.dashboard = hogwatch_engine::sensors::Dashboard::demo();
        self.io.dashboard = hogwatch_engine::iostats::Dashboard::demo().0;
        hogwatch_engine::hardware::preset_brand(hogwatch_engine::demo::CPU);
        self
    }

    /// Seed a frame directly (used for `--tui-shot` QA capture).
    pub fn load_qa_frame(&mut self, f: Arc<Frame>) {
        let mut order: Vec<usize> = (0..f.groups.len()).collect();
        order.sort_by(|&a, &b| f.groups[b].cpu_avg_10m.total_cmp(&f.groups[a].cpu_avg_10m));
        for &g in order.iter().take(2) {
            self.expanded.insert(f.groups[g].key);
        }
        if let Some(a) = f.alerts.iter().find(|a| a.severity >= Severity::Warn) {
            self.expanded.insert(f.groups[a.group].key);
            if let Some(p) = a.proc_ {
                self.selected = Some(Sel::Proc(f.procs[p].pid, f.procs[p].create_time));
            } else {
                self.selected = Some(Sel::Group(f.groups[a.group].key));
            }
            self.detail_open = true;
        }
        self.expanded_gen += 1;
        self.frame = Some(f);
    }

    /// Pull latest frame & async kill reports. Returns `true` if a redraw is needed.
    pub fn tick(&mut self) -> bool {
        let mut dirty = self.sensors.tick(
            Duration::from_secs_f32(self.interval),
            self.paused,
            self.needs_sensors(),
        );
        dirty |= self.setup.poll(&self.sensors.dashboard);
        let (io_enabled, io_probe) = self.io_demand();
        dirty |= self.io.tick(
            Duration::from_secs_f32(self.interval),
            self.paused,
            io_enabled,
            io_probe,
            self.layout.probe_targets(),
        );
        if self.specs.reader.busy() {
            let had_error = self.specs.reader.error.is_some();
            self.specs.reader.poll();
            dirty |= !self.specs.reader.busy() || self.specs.reader.error.is_some() != had_error;
        }
        if let Some(view) = &mut self.agents {
            dirty |= view.tick(self.paused);
        }
        while let Ok(rep) = self.kill_rx.try_recv() {
            self.toast = Some((rep.summary(), Instant::now(), rep.is_ok()));
            self.force_refresh = true;
            dirty = true;
        }
        if let Some((_, at, _)) = &self.toast
            && at.elapsed() >= Duration::from_secs(5)
        {
            self.toast = None;
            dirty = true;
        }
        if (!self.paused || self.force_refresh)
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
                dirty = true;
            }
        }
        if self.theme.oled_shift {
            let pos = self
                .theme
                .pixel_shift_cells(self.oled_origin.elapsed().as_secs());
            if pos != self.last_oled_pos {
                self.last_oled_pos = pos;
                dirty = true;
            }
        }
        dirty
    }

    pub fn handle_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k, m) => self.on_key(k, m),
            Event::Mouse { x, y, kind } => self.on_mouse(x, y, kind),
            Event::Resize(_, _) => {}
        }
    }

    /// Draw a frame and hand it to `write`, which puts it on the screen.
    pub fn present<E>(
        &mut self,
        canvas: &mut Canvas,
        write: impl FnOnce(&str) -> Result<(), E>,
    ) -> Result<(), E> {
        self.render(canvas);
        write(canvas.flush_ansi())?;
        self.shown(Instant::now());
        Ok(())
    }

    /// The last rendered frame reached the terminal at `now`.
    fn shown(&mut self, now: Instant) {
        self.asked_since = if self.asked {
            self.asked_since.or(Some(now))
        } else {
            None
        };
    }

    /// Whether the user has had a confirmation in front of them long enough to answer it.
    fn answerable(&self, now: Instant) -> bool {
        self.asked_since
            .is_some_and(|since| now.duration_since(since) >= CONFIRM_DELAY)
    }

    fn confirming(&self) -> bool {
        self.kill.is_some()
            || self.setup.is_open() && self.reviewing_helper
            || self.agents.as_ref().is_some_and(agents::Screen::confirming)
    }

    fn on_key(&mut self, key: Key, mods: Modifiers) {
        self.key_at(key, mods, Instant::now());
    }

    fn key_at(&mut self, key: Key, mods: Modifiers, now: Instant) {
        // Every key restarts the wait, so a run of keys never reaches the end of it.
        let answerable = self.answerable(now);
        self.asked_since = None;

        // Ctrl+C always exits cleanly.
        if mods.ctrl && key == Key::Char('c') {
            self.quit = true;
            return;
        }

        // Only a Y pressed at a confirmation the user can see answers it.
        let pressed = answerable && !mods.repeat && !mods.ctrl;
        if matches!(key, Key::Char('y' | 'Y')) && self.confirming() && !pressed {
            return;
        }

        // Kill confirmation modal captures all keys.
        if self.kill.is_some() {
            match key {
                Key::Esc | Key::Char('n') | Key::Char('N') => {
                    self.kill = None;
                    self.kill_marks = None;
                    self.kill_scroll = 0;
                }
                Key::Up | Key::Char('k') => self.kill_scroll = self.kill_scroll.saturating_sub(1),
                Key::Down | Key::Char('j') => {
                    let max = self
                        .kill
                        .as_ref()
                        .map_or(0, |p| kill_lines(p).len().saturating_sub(1));
                    self.kill_scroll = (self.kill_scroll + 1).min(max);
                }
                Key::PageUp => self.kill_scroll = self.kill_scroll.saturating_sub(8),
                Key::PageDown => {
                    let max = self
                        .kill
                        .as_ref()
                        .map_or(0, |p| kill_lines(p).len().saturating_sub(1));
                    self.kill_scroll = (self.kill_scroll + 8).min(max);
                }
                Key::Char('t') | Key::Char('T')
                    if self
                        .kill
                        .as_ref()
                        .is_some_and(|p| p.grouped && p.orphan_children > 0) =>
                {
                    if let (Some(marks), Some(f)) = (self.kill_marks.clone(), self.frame.clone()) {
                        let plan = kill_plan_many(&f, &picks_of(&f, &marks), true);
                        if !plan.targets.is_empty() {
                            self.kill = Some(plan);
                            self.kill_scroll = 0;
                        }
                    }
                }
                Key::Char('t') | Key::Char('T') => {
                    if let (Some(plan), Some(f)) = (&self.kill, &self.frame)
                        && let Some((pid, ct)) = plan.single_anchor
                        && let Some(idx) = f
                            .procs
                            .iter()
                            .position(|p| p.pid == pid && p.create_time == ct)
                    {
                        self.kill = Some(kill_plan_proc(f, idx, true));
                        self.kill_scroll = 0;
                    }
                }
                Key::Char('y') | Key::Char('Y') => self.confirm_kill(),
                _ => {}
            }
            return;
        }

        // Help overlay.
        if self.help_open {
            if matches!(key, Key::Esc | Key::Char('?') | Key::Char('q') | Key::Enter) {
                self.help_open = false;
            }
            return;
        }

        if self.setup.is_open() {
            self.setup_key(key);
            return;
        }
        if self.specs.reader.page.is_some() {
            self.specs_key(key);
            return;
        }
        if self.agents.is_some() {
            self.agent_key(key, mods);
            return;
        }
        if self.editor.is_some() {
            self.configure_key(key);
            return;
        }

        // Filter editing mode.
        if self.filter_focus {
            match key {
                Key::Esc => {
                    self.filter_focus = false;
                    if !self.filter.is_empty() {
                        self.filter.clear();
                        self.filter_gen += 1;
                    }
                }
                Key::Enter => {
                    self.filter_focus = false;
                }
                Key::Backspace => {
                    if self.filter.pop().is_some() {
                        self.filter_gen += 1;
                    }
                }
                Key::Char(c) if !mods.ctrl => {
                    self.filter.push(c);
                    self.filter_gen += 1;
                    self.scroll = 0;
                }
                _ => {}
            }
            return;
        }

        if self.screens.is_some() {
            self.display_key(key);
            return;
        }
        if self.room.is_some() {
            self.room_key(key);
            return;
        }
        if self.io.open && self.io_key(key, mods) {
            return;
        }
        if key == Key::F(8) {
            if self.io.open {
                self.io.open = false;
            } else {
                self.open_io();
            }
            return;
        }
        if key == Key::F(6) {
            self.show_specs(hogwatch_engine::hardware::Page::Overview);
            return;
        }
        if key == Key::F(7) {
            self.show_room();
            return;
        }
        if key == Key::F(3) {
            self.show_displays();
            return;
        }
        if key == Key::F(4) {
            self.setup.open();
            return;
        }
        if key == Key::F(5) {
            self.show_agents();
            return;
        }
        if matches!(key, Key::Char(',') | Key::F(2)) {
            self.configure();
            return;
        }
        if key == Key::F(9) || self.memory_open && key == Key::Esc {
            if self.memory_open {
                self.memory_open = false;
            } else {
                self.show_memory();
            }
            return;
        }
        if self.memory_open
            && !matches!(
                key,
                Key::Char('q' | 'Q' | 'p' | 'P' | 'i' | ' ' | 's' | 'S')
            )
        {
            self.memory_key(key);
            return;
        }
        if matches!(key, Key::Char('s' | 'S')) && !mods.ctrl || self.sensors.open && key == Key::Esc
        {
            self.io.open = false;
            self.memory_open = false;
            self.sensors.toggle();
            self.sensor_scroll = 0;
            return;
        }
        if self.sensors.open && !matches!(key, Key::Char('q' | 'Q' | 'p' | 'P' | 'i' | ' ')) {
            match key {
                Key::Char('r' | 'R') => self.sensors.dashboard.reset(),
                Key::Tab | Key::BackTab => {
                    self.sensors.dashboard.cycle_group(key == Key::BackTab);
                    self.sensor_scroll = 0;
                }
                Key::Up | Key::Char('k') => {
                    self.sensor_scroll = self.sensor_scroll.saturating_sub(1)
                }
                Key::Down | Key::Char('j') => {
                    self.sensor_scroll = self.sensor_scroll.saturating_add(1)
                }
                Key::PageUp => self.sensor_scroll = self.sensor_scroll.saturating_sub(8),
                Key::PageDown => self.sensor_scroll = self.sensor_scroll.saturating_add(8),
                Key::Home => self.sensor_scroll = 0,
                Key::End => self.sensor_scroll = usize::MAX,
                _ => {}
            }
            return;
        }

        // Normal navigation & actions.
        match key {
            Key::Char('q') | Key::Char('Q') => self.quit = true,
            Key::Char('?') | Key::F(1) => self.help_open = true,
            Key::Char('/') => self.filter_focus = true,
            Key::Char('f') if mods.ctrl => self.filter_focus = true,
            Key::Esc => {
                if !self.marks.is_empty() {
                    self.marks.clear();
                } else if !self.filter.is_empty() {
                    self.filter.clear();
                    self.filter_gen += 1;
                } else if self.detail_open {
                    self.detail_open = false;
                } else {
                    self.selected = None;
                }
            }
            Key::Char(' ') => self.toggle_pause(),
            Key::Char('t') if mods.ctrl => self.cycle_theme(),
            Key::Char('p') | Key::Char('P') => self.cycle_theme(),
            Key::Char('t') => self.avg_mode = !self.avg_mode,
            Key::Char('z') => self.compact_cards = !self.compact_cards,
            Key::Char('d') => self.detail_open = !self.detail_open,
            Key::Char('A') => self.alerts_collapsed = !self.alerts_collapsed,
            Key::Char('a') => {
                if self.alerts_collapsed {
                    self.alerts_collapsed = false;
                } else {
                    self.alerts_open = !self.alerts_open;
                }
            }
            Key::Char('i') => {
                let pos = VALID_INTERVALS
                    .iter()
                    .position(|&v| (v - self.interval).abs() < 1e-3)
                    .unwrap_or(1);
                let next = VALID_INTERVALS[(pos + 1) % VALID_INTERVALS.len()];
                self.set_interval(next);
            }
            Key::Tab => self.cycle_tab(1),
            Key::BackTab => self.cycle_tab(-1),
            Key::Char(c @ '1'..='7') => {
                let idx = (c as usize) - ('1' as usize);
                self.tab = TABS[idx].0;
                self.scroll = 0;
            }
            Key::Char('c') => self.set_sort(SortKey::Cpu),
            Key::Char('m') => self.set_sort(SortKey::Mem),
            Key::Char('g') => self.set_sort(SortKey::Gpu),
            Key::Char('v') => self.set_sort(SortKey::Vram),
            Key::Char('n') => self.set_sort(SortKey::Name),
            Key::Char('r') => self.desc = !self.desc,
            Key::Down | Key::Char('j') => self.step_selection(1),
            Key::Up | Key::Char('k') => self.step_selection(-1),
            Key::PageDown => self.step_selection(self.table_visible.max(1) as isize),
            Key::PageUp => self.step_selection(-(self.table_visible.max(1) as isize)),
            Key::Home => self.select_edge(false),
            Key::End | Key::Char('G') => self.select_edge(true),
            Key::Right | Key::Char('l') | Key::Enter => self.expand_or_inspect(key == Key::Enter),
            Key::Left | Key::Char('h') => self.collapse_or_parent(),
            Key::Char('y') => self.copy_selected(),
            Key::Char('o') => self.open_selected_location(),
            Key::Insert => self.toggle_mark(),
            Key::Delete | Key::Char('x') if !self.marks.is_empty() => self.plan_marked(mods.shift),
            Key::Char('X') if !self.marks.is_empty() => self.plan_marked(true),
            Key::Delete | Key::Char('x') => self.trigger_kill(mods.shift, false),
            Key::Char('X') => self.trigger_kill(true, false),
            Key::Char('K') => self.trigger_group_kill(false),
            Key::Char('F') => self.trigger_group_kill(true),
            _ => {}
        }
    }

    fn on_mouse(&mut self, x: u16, y: u16, kind: MouseKind) {
        if self.setup.is_open() {
            return;
        }
        if self.specs.reader.page.is_some() {
            self.specs_mouse(x, y, kind);
            return;
        }
        if self.agents.is_some() {
            self.agent_mouse(x, y, kind);
            return;
        }
        if self.screens.is_some() {
            match kind {
                MouseKind::WheelUp => self.display_key(Key::Up),
                MouseKind::WheelDown => self.display_key(Key::Down),
                _ => {}
            }
            return;
        }
        if self.editor.is_some() {
            match kind {
                MouseKind::WheelUp => self.configure_key(Key::Up),
                MouseKind::WheelDown => self.configure_key(Key::Down),
                _ => {}
            }
            return;
        }
        if self.room.is_some() {
            self.room_mouse(x, y, kind);
            return;
        }
        if self.io.open {
            match kind {
                MouseKind::WheelUp => self.io_page.scroll_by(-3),
                MouseKind::WheelDown => self.io_page.scroll_by(3),
                _ => {}
            }
            return;
        }
        if self.sensors.open {
            match kind {
                MouseKind::WheelUp => self.sensor_scroll = self.sensor_scroll.saturating_sub(3),
                MouseKind::WheelDown => self.sensor_scroll = self.sensor_scroll.saturating_add(3),
                _ => {}
            }
            return;
        }
        if self.memory_open {
            match kind {
                MouseKind::WheelUp => self.memory_key(Key::Up),
                MouseKind::WheelDown => self.memory_key(Key::Down),
                _ => {}
            }
            return;
        }
        if self.kill.is_some() {
            match kind {
                MouseKind::WheelUp => self.kill_scroll = self.kill_scroll.saturating_sub(2),
                MouseKind::WheelDown => {
                    let max = self
                        .kill
                        .as_ref()
                        .map_or(0, |p| p.targets.len().saturating_sub(1));
                    self.kill_scroll = (self.kill_scroll + 2).min(max);
                }
                _ => {}
            }
            return;
        }
        if self.help_open {
            if kind == MouseKind::LeftClick {
                self.help_open = false;
            }
            return;
        }
        match kind {
            MouseKind::WheelUp => {
                self.scroll = self.scroll.saturating_sub(3);
                return;
            }
            MouseKind::WheelDown => {
                let max = self.rows.len().saturating_sub(self.table_visible.max(1));
                self.scroll = (self.scroll + 3).min(max);
                return;
            }
            _ => {}
        }
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(x, y))
            .map(|h| (h.action, h.rect));
        let Some((action, hit_rect)) = hit else {
            return;
        };
        // A right-click only ever selects a row; on pills, tabs and headers it does nothing,
        // so it never behaves like a left-click the user did not make.
        if kind == MouseKind::RightClick && !matches!(action, HitAction::Row(_)) {
            return;
        }
        // These open a page over the filter, which would otherwise keep taking the keys.
        if matches!(
            action,
            HitAction::Io | HitAction::Sensor(_) | HitAction::SensorSetup
        ) {
            self.filter_focus = false;
        }
        match action {
            HitAction::Tab(t) => {
                self.tab = t;
                self.scroll = 0;
            }
            HitAction::Interval(s) => self.set_interval(s),
            HitAction::TogglePause => self.toggle_pause(),
            HitAction::CycleTheme => self.cycle_theme(),
            HitAction::ToggleAvg => self.avg_mode = !self.avg_mode,
            HitAction::ToggleCompact => self.compact_cards = !self.compact_cards,
            HitAction::SensorSetup => self.setup.open(),
            HitAction::Io => self.open_io(),
            HitAction::Sensor(group) => {
                self.sensors.open = true;
                self.sensors.dashboard.filter = Some(group);
                self.sensor_scroll = 0;
            }
            HitAction::ToggleAlertsCollapse => self.alerts_collapsed = !self.alerts_collapsed,
            HitAction::ToggleAlertsOpen => self.alerts_open = !self.alerts_open,
            HitAction::Sort(k) => self.set_sort(k),
            HitAction::SelectAlert(ai) => self.jump_to_alert(ai),
            HitAction::KillAlert(ai) => {
                if let Some(f) = &self.frame
                    && let Some(a) = f
                        .alerts
                        .iter()
                        .filter(|a| a.severity >= Severity::Warn)
                        .nth(ai)
                {
                    let plan = kill_plan_alert(f, a);
                    if plan.targets.is_empty() {
                        self.set_toast("All targets in this alert are protected", false);
                    } else {
                        self.kill = Some(plan);
                        self.kill_scroll = 0;
                    }
                }
            }
            HitAction::CloseDetail => self.detail_open = false,
            HitAction::Row(ri) => {
                if let Some(&row) = self.rows.get(ri)
                    && let Some(f) = self.frame.clone()
                {
                    match row {
                        Row::Group(g) => {
                            let k = f.groups[g].key;
                            self.selected = Some(Sel::Group(k));
                            // A click selects. The chevron or a double-click opens and closes
                            // the group; a right-click selects and shows the Inspect pane, whose
                            // footer lists the actions and their keys.
                            let on_chevron = x <= hit_rect.x + 2;
                            // The first click of a double-click on the chevron already toggled.
                            let toggle = match kind {
                                MouseKind::DoubleClick => !on_chevron,
                                MouseKind::LeftClick => on_chevron,
                                _ => false,
                            };
                            if toggle {
                                if !self.expanded.remove(&k) {
                                    self.expanded.insert(k);
                                }
                                self.expanded_gen += 1;
                            }
                            if kind == MouseKind::RightClick {
                                self.detail_open = true;
                            }
                        }
                        Row::Proc { idx, .. } => {
                            let p = &f.procs[idx];
                            self.selected = Some(Sel::Proc(p.pid, p.create_time));
                            if matches!(kind, MouseKind::RightClick | MouseKind::DoubleClick) {
                                self.detail_open = true;
                            }
                        }
                        Row::Unattributed => {}
                    }
                }
            }
        }
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.paused_at = self.paused.then(fmt::local_hms);
        if let Some(tx) = &self.cmd {
            let _ = tx.send(Command::SetPaused(self.paused));
        }
    }

    fn cycle_theme(&mut self) {
        let next = self.themes.next_after(&self.theme.id).clone();
        let msg = if next.oled_shift {
            format!("Theme: {} (OLED burn-in shift on)", next.name)
        } else {
            format!("Theme: {}", next.name)
        };
        self.theme = next;
        self.oled_origin = Instant::now();
        self.last_oled_pos = (0, 0);
        self.theme_changed = true;
        self.set_toast(msg, true);
    }

    fn set_interval(&mut self, secs: f32) {
        if (self.interval - secs).abs() > 1e-3 {
            self.interval = secs;
            if let Some(tx) = &self.cmd {
                let _ = tx.send(Command::SetInterval(Duration::from_secs_f32(secs)));
            }
        }
    }

    fn set_sort(&mut self, k: SortKey) {
        if self.sort == k {
            self.desc = !self.desc;
        } else {
            self.sort = k;
            self.desc = k != SortKey::Name;
        }
    }

    fn cycle_tab(&mut self, delta: isize) {
        let cur = TABS
            .iter()
            .position(|(t, _, _)| *t == self.tab)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(TABS.len() as isize) as usize;
        self.tab = TABS[next].0;
        self.scroll = 0;
    }

    fn set_toast(&mut self, msg: impl Into<String>, ok: bool) {
        self.toast = Some((msg.into(), Instant::now(), ok));
    }

    fn selected_row_index(&self, f: &Frame) -> Option<usize> {
        let sel = self.selected?;
        self.rows.iter().position(|&r| is_row_selected(f, r, sel))
    }

    fn step_selection(&mut self, delta: isize) {
        let Some(f) = self.frame.clone() else { return };
        self.ensure_rows(&f);
        if self.rows.is_empty() {
            return;
        }
        let next = match self.selected_row_index(&f) {
            Some(cur) => (cur as isize + delta).clamp(0, (self.rows.len() - 1) as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    self.rows.len() - 1
                }
            }
        };
        self.select_row_index(&f, next);
    }

    fn select_edge(&mut self, bottom: bool) {
        let Some(f) = self.frame.clone() else { return };
        self.ensure_rows(&f);
        if self.rows.is_empty() {
            return;
        }
        let idx = if bottom { self.rows.len() - 1 } else { 0 };
        self.select_row_index(&f, idx);
    }

    fn select_row_index(&mut self, f: &Frame, ri: usize) {
        if let Some(&r) = self.rows.get(ri) {
            self.selected = match r {
                Row::Group(g) => Some(Sel::Group(f.groups[g].key)),
                Row::Proc { idx, .. } => {
                    Some(Sel::Proc(f.procs[idx].pid, f.procs[idx].create_time))
                }
                Row::Unattributed => self.selected,
            };
            self.ensure_visible(ri);
        }
    }

    fn ensure_visible(&mut self, ri: usize) {
        let vis = self.table_visible.max(1);
        if ri < self.scroll {
            self.scroll = ri;
        } else if ri >= self.scroll + vis {
            self.scroll = ri + 1 - vis;
        }
    }

    fn expand_or_inspect(&mut self, is_enter: bool) {
        let Some(f) = self.frame.clone() else { return };
        self.ensure_rows(&f);
        let Some(ri) = self.selected_row_index(&f) else {
            self.select_edge(false);
            return;
        };
        match self.rows[ri] {
            Row::Group(g) => {
                let k = f.groups[g].key;
                if self.expanded.insert(k) {
                    self.expanded_gen += 1;
                } else if is_enter {
                    self.detail_open = !self.detail_open;
                } else if ri + 1 < self.rows.len() {
                    self.select_row_index(&f, ri + 1);
                }
            }
            Row::Proc { .. } => {
                if is_enter {
                    self.detail_open = !self.detail_open;
                }
            }
            Row::Unattributed => {}
        }
    }

    fn collapse_or_parent(&mut self) {
        let Some(f) = self.frame.clone() else { return };
        self.ensure_rows(&f);
        let Some(ri) = self.selected_row_index(&f) else {
            return;
        };
        match self.rows[ri] {
            Row::Group(g) => {
                if self.expanded.remove(&f.groups[g].key) {
                    self.expanded_gen += 1;
                }
            }
            Row::Proc { idx, .. } => {
                let gk = f.groups[f.procs[idx].group].key;
                self.selected = Some(Sel::Group(gk));
                if let Some(gi_row) = self
                    .rows
                    .iter()
                    .position(|r| matches!(r, Row::Group(g) if f.groups[*g].key == gk))
                {
                    self.ensure_visible(gi_row);
                }
            }
            Row::Unattributed => {}
        }
    }

    fn jump_to_alert(&mut self, shown_idx: usize) {
        let Some(f) = self.frame.clone() else { return };
        let Some(a) = f
            .alerts
            .iter()
            .filter(|a| a.severity >= Severity::Warn)
            .nth(shown_idx)
        else {
            return;
        };
        let g = &f.groups[a.group];
        let sel = match a.proc_ {
            Some(i) => Sel::Proc(f.procs[i].pid, f.procs[i].create_time),
            None => Sel::Group(g.key),
        };
        if self.expanded.insert(g.key) {
            self.expanded_gen += 1;
        }
        self.selected = Some(sel);
        self.detail_open = true;
        self.ensure_rows(&f);
        // Keep the user's tab and filter when the alert's row is already in view; otherwise
        // widen the view and say so.
        if self.selected_row_index(&f).is_none() {
            let switched = self.tab != Tab::All;
            let had_filter = !self.filter.is_empty();
            self.tab = Tab::All;
            if had_filter {
                self.filter.clear();
                self.filter_gen += 1;
            }
            self.ensure_rows(&f);
            if let Some(msg) = reveal_message(switched, had_filter) {
                self.set_toast(msg, true);
            }
        }
        if let Some(ri) = self.selected_row_index(&f) {
            self.ensure_visible(ri);
        }
    }

    fn copy_selected(&mut self) {
        let Some(f) = &self.frame else { return };
        let text = match self.selected {
            Some(Sel::Proc(pid, ct)) => f
                .procs
                .iter()
                .find(|p| p.pid == pid && p.create_time == ct)
                .map(|p| p.cmdline.as_deref().unwrap_or(&p.image).to_string()),
            Some(Sel::Group(k)) => f
                .groups
                .iter()
                .find(|g| g.key == k)
                .map(|g| g.title.to_string()),
            None => None,
        };
        if let Some(t) = text {
            if hogwatch_engine::clipboard::copy(&t).is_ok() {
                self.set_toast("Copied to clipboard", true);
            } else {
                self.set_toast("Clipboard copy failed", false);
            }
        }
    }

    fn open_selected_location(&mut self) {
        let Some(f) = &self.frame else { return };
        if let Some(Sel::Proc(pid, ct)) = self.selected
            && let Some(p) = f.procs.iter().find(|p| p.pid == pid && p.create_time == ct)
        {
            if let Some(exe) = &p.exe {
                if let Err(e) = fmt::open_location(exe) {
                    self.set_toast(format!("Open failed: {e}"), false);
                } else {
                    self.set_toast("Opened file location", true);
                }
            } else {
                self.set_toast("Executable path not readable", false);
            }
        }
    }

    fn trigger_kill(&mut self, tree: bool, flagged_only: bool) {
        let Some(f) = &self.frame else { return };
        match self.selected {
            Some(Sel::Proc(pid, ct)) => {
                if let Some(idx) = f
                    .procs
                    .iter()
                    .position(|p| p.pid == pid && p.create_time == ct)
                {
                    let p = &f.procs[idx];
                    if !can_kill(p) {
                        self.set_toast(cannot_kill_reason(p), false);
                        return;
                    }
                    self.kill = Some(kill_plan_proc(f, idx, tree));
                    self.kill_scroll = 0;
                }
            }
            Some(Sel::Group(_)) => self.trigger_group_kill(flagged_only),
            None => {}
        }
    }

    /// Insert: mark or unmark the selected row and move down, as in file managers.
    fn toggle_mark(&mut self) {
        let Some(sel) = self.selected else {
            self.step_selection(1);
            return;
        };
        match self.marks.iter().position(|&s| s == sel) {
            Some(i) => {
                self.marks.remove(i);
            }
            None => self.marks.push(sel),
        }
        self.step_selection(1);
    }

    /// One End confirmation for every marked row.
    fn plan_marked(&mut self, tree: bool) {
        let Some(f) = self.frame.clone() else { return };
        // Rebuilding the rows drops marks that left the view since the last draw.
        self.ensure_rows(&f);
        let marks = self.marks.clone();
        let plan = kill_plan_many(&f, &picks_of(&f, &marks), tree);
        if !cfg!(windows) {
            self.set_toast("Process management is read-only on this platform", false);
        } else if plan.targets.is_empty() {
            self.set_toast("Nothing marked can be ended (protected or exited)", false);
        } else {
            self.kill = Some(plan);
            self.kill_marks = Some(marks);
            self.kill_scroll = 0;
        }
    }

    fn trigger_group_kill(&mut self, flagged_only: bool) {
        let Some(f) = &self.frame else { return };
        let gi = match self.selected {
            Some(Sel::Group(k)) => f.groups.iter().position(|g| g.key == k),
            Some(Sel::Proc(pid, ct)) => f
                .procs
                .iter()
                .find(|p| p.pid == pid && p.create_time == ct)
                .map(|p| p.group),
            None => None,
        };
        let Some(gi) = gi else { return };
        let plan = kill_plan_group(f, gi, flagged_only);
        if plan.targets.is_empty() {
            self.set_toast("No killable targets in this group", false);
        } else {
            self.kill = Some(plan);
            self.kill_scroll = 0;
        }
    }

    fn confirm_kill(&mut self) {
        let Some(plan) = self.kill.take() else { return };
        self.kill_scroll = 0;
        self.kill_marks = None;
        if plan.grouped {
            self.marks.clear();
        }
        if plan.targets.is_empty() {
            return;
        }
        // Keep selection on the next remaining row (or parent group) instead of losing place.
        if let Some(f) = self.frame.clone() {
            self.ensure_rows(&f);
            if let Some(ri) = self.selected_row_index(&f) {
                let target_pids: HashSet<(u32, i64)> = plan
                    .targets
                    .iter()
                    .map(|t| (t.pid, t.create_time))
                    .collect();
                let next_sel = self
                    .rows
                    .iter()
                    .skip(ri + 1)
                    .chain(self.rows.iter().take(ri).rev())
                    .find_map(|&r| match r {
                        Row::Proc { idx, .. } => {
                            let p = &f.procs[idx];
                            (!target_pids.contains(&(p.pid, p.create_time)))
                                .then_some(Sel::Proc(p.pid, p.create_time))
                        }
                        Row::Group(g) => Some(Sel::Group(f.groups[g].key)),
                        Row::Unattributed => None,
                    });
                self.selected = next_sel;
            }
        }
        spawn_kill_worker(plan.targets, self.kill_tx.clone(), self.cmd.clone(), || {});
        self.set_toast("Ending processes…", true);
    }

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
            let mut stack: Vec<(usize, u8, bool)> = Vec::new();
            let rlen = roots.len();
            for (i, r) in roots.into_iter().enumerate().rev() {
                stack.push((r, 0, i + 1 == rlen));
            }
            while let Some((idx, depth, last_sibling)) = stack.pop() {
                self.rows.push(Row::Proc {
                    idx,
                    depth,
                    last_sibling,
                });
                if let Some(kids) = children.get(&idx) {
                    let klen = kids.len();
                    for (i, &k) in kids.iter().enumerate().rev() {
                        stack.push((k, depth.saturating_add(1).min(8), i + 1 == klen));
                    }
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
        // Marks on rows that are gone (exited, filtered out, another tab, a closed group) drop
        // out, so an End never reaches a row the user cannot see.
        if !self.marks.is_empty() {
            let visible: HashSet<Sel> = self.rows.iter().filter_map(|&r| row_sel(f, r)).collect();
            self.marks.retain(|s| visible.contains(s));
        }
    }

    // --------------------------------------------------------------------------------------------
    // Rendering
    // --------------------------------------------------------------------------------------------

    pub fn render(&mut self, c: &mut Canvas) {
        self.hits.clear();
        self.asked = false;
        if self.theme_changed {
            c.force_full_redraw();
            self.theme_changed = false;
        }
        c.clear(self.theme.text, self.theme.bg);

        if c.w < 40 || c.h < 12 {
            self.reviewing_helper = false;
            if let Some(view) = &mut self.agents {
                view.cancel_confirmation();
            }
            let msg = format!("Resize terminal ({}x{} -> >= 40x12)", c.w, c.h);
            let x = c.w.saturating_sub(msg.len() as u16) / 2;
            c.text_elided(
                x,
                c.h / 2,
                c.w,
                &msg,
                Style::new(self.theme.warn, self.theme.bg).bold(),
            );
            return;
        }

        // OLED burn-in protection: reserve a 2-col × 1-row true-black void around the TUI and
        // glide the entire layout smoothly across [0..=2, 0..=1] by 1 cell per interval.
        let (ox, oy, w, h, oled_pos) = if self.theme.oled_shift && c.w >= 84 && c.h >= 26 {
            let pos = self
                .theme
                .pixel_shift_cells(self.oled_origin.elapsed().as_secs());
            self.last_oled_pos = pos;
            (pos.0, pos.1, c.w - 2, c.h - 1, Some(pos))
        } else {
            (0, 0, c.w, c.h, None)
        };

        if self.setup.is_open() {
            self.draw_setup(c, Rect::new(ox, oy, w, h));
            self.asked = self.kill.is_none() && self.reviewing_helper;
            return;
        }
        if self.specs.reader.page.is_some() {
            self.draw_specs(c, Rect::new(ox, oy, w, h));
            return;
        }
        if let Some(view) = self.agents.as_mut() {
            if let Some(f) = self.frame.as_ref() {
                view.draw(
                    c,
                    Rect::new(ox, oy, w, h),
                    &self.theme,
                    f,
                    &self.sensors,
                    self.paused,
                );
                self.asked = self.kill.is_none() && view.confirming();
            } else {
                c.text_elided(
                    ox,
                    oy,
                    w,
                    "Sampling agent workloads…",
                    Style::new(self.theme.text, self.theme.bg),
                );
            }
            return;
        }
        if let Some(view) = &mut self.screens {
            view.draw(c, Rect::new(ox, oy, w, h), &self.theme);
            return;
        }
        if self.editor.is_some() {
            if let Some(f) = self.frame.as_ref() {
                self.draw_configure(c, Rect::new(ox, oy, w, h), f);
            } else {
                c.text_elided(
                    ox,
                    oy,
                    w,
                    "Checking available counters…",
                    Style::new(self.theme.text, self.theme.bg),
                );
            }
            return;
        }
        if self.room.is_some() {
            self.draw_room(c, Rect::new(ox, oy, w, h));
            return;
        }
        if self.io.open {
            self.draw_io(c, Rect::new(ox, oy, w, h));
            return;
        }
        if self.sensors.open {
            self.draw_sensors(c, Rect::new(ox, oy, w, h));
            return;
        }
        if self.memory_open {
            self.draw_memory(c, Rect::new(ox, oy, w, h));
            return;
        }
        let Some(f) = self.frame.clone() else {
            let msg = "Taking the first samples…";
            let x = ox + w.saturating_sub(msg.len() as u16) / 2;
            c.text_elided(
                x,
                oy + h / 2,
                w,
                msg,
                Style::new(self.theme.text2, self.theme.bg),
            );
            return;
        };

        self.ensure_rows(&f);

        let mut y: u16 = oy;

        // 1. Header (2 rows with cool ASCII block logo on wide/tall screens; 1 row compact).
        let big_header = w >= 98 && h >= 28 && !self.compact_cards;
        let head_h = if big_header { 2 } else { 1 };
        self.draw_header(c, Rect::new(ox, y, w, head_h), &f, big_header, oled_pos);
        y += head_h;

        // 2. Telemetry cards (4 across, 2×2, or 1-row compact bar).
        let use_compact_cards = self.compact_cards || h < 27 || w < 72;
        let n = self.layout.cards(&f).count();
        let cards_h: u16 = if n == 0 {
            0
        } else if use_compact_cards {
            1
        } else if w >= 100 || n <= 3 {
            5
        } else if h >= 34 {
            8
        } else {
            1
        };
        if cards_h > 0 {
            self.draw_cards(c, Rect::new(ox, y, w, cards_h), &f);
            y += cards_h;
        }
        if h >= 16 {
            y += self.io_overview(c, Rect::new(ox, y, w, 1));
            y += self.overview(c, Rect::new(ox, y, w, if h >= 24 { 3 } else { 2 }));
        }

        // 3. Needs attention strip (collapsible + bounded height so table never collapses).
        let warn_alerts: Vec<usize> = f
            .alerts
            .iter()
            .enumerate()
            .filter(|(_, a)| a.severity >= Severity::Warn)
            .map(|(i, _)| i)
            .collect();
        if !warn_alerts.is_empty() {
            let att_h: u16 = if self.alerts_collapsed {
                1
            } else {
                let max_lines = if self.alerts_open {
                    (h / 4).clamp(3, 10) as usize
                } else if h < 28 {
                    2
                } else {
                    3
                };
                warn_alerts.len().min(max_lines) as u16 + 2
            };
            self.draw_attention(c, Rect::new(ox, y, w, att_h), &f, &warn_alerts);
            y += att_h;
        }

        // Reserve bottom footer (1 row) and optional detail drawer (proportional so table keeps >= 6 rows).
        let footer_h = 1u16;
        let avail_after_top = (oy + h).saturating_sub(y + footer_h);
        let detail_h: u16 = if self.detail_open && self.selected.is_some() && avail_after_top >= 13
        {
            (avail_after_top / 3).clamp(6, 9)
        } else {
            0
        };
        let table_h = avail_after_top.saturating_sub(detail_h);

        // 4. Toolbar + Process table.
        self.draw_table(c, Rect::new(ox, y, w, table_h), &f);
        y += table_h;

        // 5. Detail drawer.
        if detail_h > 0 {
            self.draw_detail(c, Rect::new(ox, y, w, detail_h), &f);
        }

        // 6. Footer bar + toast.
        self.draw_footer(c, Rect::new(ox, oy + h.saturating_sub(1), w, 1));

        // 7. Overlays (Kill modal or Help).
        let vp = Rect::new(ox, oy, w, h);
        if self.kill.is_some() {
            self.draw_kill_modal(c, vp);
            self.asked = true;
        } else if self.help_open {
            self.draw_help_modal(c, vp);
        }
    }

    fn draw_header(
        &mut self,
        c: &mut Canvas,
        r: Rect,
        f: &Frame,
        big: bool,
        oled_pos: Option<(u16, u16)>,
    ) {
        c.fill_rect(r, ' ', Style::new(self.theme.text, self.theme.panel));
        let mut right_x = r.right().saturating_sub(1);

        // Right side row 0: [PAUSE/LIVE] + interval buttons.
        let (status_txt, status_col) = if self.paused {
            (
                format!("PAUSED {}", self.paused_at.as_deref().unwrap_or("")),
                self.theme.warn,
            )
        } else {
            ("● LIVE".into(), self.theme.gpu)
        };
        let sw = c.pill_right(right_x, r.y, &status_txt, status_col, self.theme.panel);
        self.hits.push(HitBox {
            rect: Rect::new(right_x.saturating_sub(sw), r.y, sw, 1),
            action: HitAction::TogglePause,
        });
        right_x = right_x.saturating_sub(sw + 1);

        if !big {
            let theme_lbl = if oled_pos.is_some() {
                format!("p:{}·shift", self.theme.name)
            } else {
                format!("p:{}", self.theme.name)
            };
            let need = theme_lbl.chars().count() as u16 + 2;
            if right_x > r.x + 28 + need {
                let tw = c.pill_right(right_x, r.y, &theme_lbl, self.theme.ram, self.theme.panel);
                self.hits.push(HitBox {
                    rect: Rect::new(right_x.saturating_sub(tw), r.y, tw, 1),
                    action: HitAction::CycleTheme,
                });
                right_x = right_x.saturating_sub(tw + 1);
            }
        }

        for &(iv, label) in [(5.0, "5s"), (2.0, "2s"), (1.0, "1s"), (0.5, "0.5s")].iter() {
            let on = (self.interval - iv).abs() < 1e-3;
            let bw = label.len() as u16 + 2;
            if right_x < r.x + 46 + bw {
                break;
            }
            let col = if on { self.theme.cpu } else { self.theme.text3 };
            let bg = if on {
                canvas::blend(self.theme.cpu, self.theme.panel, 0.22)
            } else {
                self.theme.card
            };
            let bx = right_x - bw;
            c.text_elided(
                bx,
                r.y,
                bw,
                &format!(" {label} "),
                Style::new(col, bg).bold(),
            );
            self.hits.push(HitBox {
                rect: Rect::new(bx, r.y, bw, 1),
                action: HitAction::Interval(iv),
            });
            right_x = bx.saturating_sub(1);
        }

        if big {
            let logo_w = c.draw_logo_banner(r.x + 1, r.y, self.theme.panel, &self.theme);
            let left_info_x = r.x + 1 + logo_w + 2;
            let m = &f.mem;
            let mut counts = format!(
                "{} procs · {} threads",
                fmt::thousands(m.processes as u64),
                fmt::thousands(m.threads as u64),
            );
            if !cfg!(target_os = "macos") {
                use std::fmt::Write as _;
                let _ = write!(
                    counts,
                    " · {} {}",
                    fmt::thousands(m.handles as u64),
                    fmt::HANDLE_UNIT
                );
            }
            let avail0 = right_x.saturating_sub(left_info_x + 1);
            c.text_elided(
                left_info_x,
                r.y,
                avail0,
                &counts,
                Style::new(self.theme.text3, self.theme.panel),
            );

            // Row 1 right: clickable Theme badge (shows live OLED shift status when enabled).
            let mut row1_right = r.right().saturating_sub(1);
            let theme_lbl = if let Some((dx, dy)) = oled_pos {
                format!("p:{} · shift ({dx},{dy})", self.theme.name)
            } else {
                format!("p:{}", self.theme.name)
            };
            let tw = c.pill_right(
                row1_right,
                r.y + 1,
                &theme_lbl,
                self.theme.ram,
                self.theme.panel,
            );
            if tw > 0 {
                self.hits.push(HitBox {
                    rect: Rect::new(row1_right.saturating_sub(tw), r.y + 1, tw, 1),
                    action: HitAction::CycleTheme,
                });
                row1_right = row1_right.saturating_sub(tw + 2);
            }

            let self_info = format!(
                "self {} CPU · {} · sample {:.1} ms (snap {:.1} / gpu {:.1})",
                fmt::cpu_pct(f.self_cpu, f.logical_cpus),
                fmt::bytes(f.self_mem),
                f.sample_cost.as_secs_f32() * 1000.0,
                f.snap_cost.as_secs_f32() * 1000.0,
                f.gpu_cost.as_secs_f32() * 1000.0
            );
            c.text_elided(
                left_info_x,
                r.y + 1,
                row1_right.saturating_sub(left_info_x),
                &self_info,
                Style::new(self.theme.text3, self.theme.panel),
            );
        } else {
            // Compact 1-row logo + stats.
            c.set(
                r.x + 1,
                r.y,
                '▄',
                Style::new(self.theme.cpu, self.theme.panel),
            );
            c.set(
                r.x + 2,
                r.y,
                '█',
                Style::new(self.theme.ram, self.theme.panel),
            );
            c.set(
                r.x + 3,
                r.y,
                '▆',
                Style::new(self.theme.gpu, self.theme.panel),
            );
            c.text_elided(
                r.x + 5,
                r.y,
                10,
                "HOGWATCH",
                Style::new(self.theme.text, self.theme.panel).bold(),
            );
            let info = format!(
                "{} procs · self {} · {} · {:.1}ms",
                fmt::thousands(f.mem.processes as u64),
                fmt::cpu_pct(f.self_cpu, f.logical_cpus),
                fmt::bytes(f.self_mem),
                f.sample_cost.as_secs_f32() * 1000.0
            );
            let ix = r.x + 15;
            if right_x > ix + 8 {
                c.text_elided(
                    ix,
                    r.y,
                    right_x - ix - 1,
                    &info,
                    Style::new(self.theme.text3, self.theme.panel),
                );
            }
        }
    }

    fn draw_cards(&mut self, c: &mut Canvas, r: Rect, f: &Frame) {
        let m = &f.mem;
        let used = m.phys_total.saturating_sub(m.phys_avail);
        let busy_cores = f.cpu * f.logical_cpus as f32;
        let gpu_ok = f.gpu.available;

        let count = self.layout.cards(f).count() as u16;
        let enabled =
            |(tile, _): &(Tile, _)| self.layout.enabled(*tile) && tile.resource_available(f);
        let paging = f
            .memory
            .as_deref()
            .map(hogwatch_engine::memory::view::paging_tile)
            .unwrap_or_default();
        if r.h <= 1 {
            c.fill_rect(r, ' ', Style::new(self.theme.text, self.theme.bg));
            let cell_w = r.w / count;
            let concise = cell_w < 28;
            let segs = [
                (
                    "CPU",
                    format!("{:.1}%", f.cpu * 100.0),
                    f.cpu,
                    self.theme.cpu,
                ),
                (
                    "MEM",
                    if concise {
                        fmt::bytes(used)
                    } else {
                        format!("{}/{}", fmt::bytes(used), fmt::bytes(m.phys_total))
                    },
                    used as f32 / m.phys_total.max(1) as f32,
                    self.theme.ram,
                ),
                (
                    "GPU",
                    if gpu_ok {
                        format!("{:.0}%", f.gpu.util)
                    } else {
                        "n/a".into()
                    },
                    f.gpu.util / 100.0,
                    self.theme.gpu,
                ),
                (
                    "VRAM",
                    if gpu_ok {
                        if concise {
                            fmt::bytes(f.gpu.vram_used)
                        } else {
                            format!(
                                "{}/{}",
                                fmt::bytes(f.gpu.vram_used),
                                fmt::bytes(f.gpu.vram_total)
                            )
                        }
                    } else {
                        "n/a".into()
                    },
                    f.gpu.vram_used as f32 / f.gpu.vram_total.max(1) as f32,
                    self.theme.vram,
                ),
                ("PAGE", paging.value.clone(), paging.level, self.theme.warn),
            ];
            for (i, (_, (lbl, val, frac, col))) in Tile::RESOURCES
                .into_iter()
                .chain(Tile::EXTRAS)
                .zip(segs.iter())
                .filter(enabled)
                .enumerate()
            {
                let cx = r.x + i as u16 * cell_w + 1;
                c.set(cx, r.y, '●', Style::new(*col, self.theme.bg));
                let lw = c.text_elided(
                    cx + 2,
                    r.y,
                    4,
                    lbl,
                    Style::new(self.theme.text3, self.theme.bg).bold(),
                );
                let vx = cx + 2 + lw + 1;
                let vw = c.text_elided(
                    vx,
                    r.y,
                    (cx + cell_w).saturating_sub(vx + 1),
                    val,
                    Style::new(self.theme.text, self.theme.bg).bold(),
                );
                let bar_x = vx + vw + 1;
                let bar_w = (cx + cell_w).saturating_sub(bar_x + 1);
                if bar_w >= 4 {
                    c.draw_bar(
                        Rect::new(bar_x, r.y, bar_w.min(10), 1),
                        *frac,
                        *col,
                        self.theme.track,
                        self.theme.bg,
                    );
                }
            }
            self.hits.push(HitBox {
                rect: r,
                action: HitAction::ToggleCompact,
            });
            return;
        }

        let per_row: u16 = if r.h >= 8 { count.div_ceil(2) } else { count };
        let card_h = r.h / count.div_ceil(per_row);
        let card_w = r.w / per_row;
        struct TuiCard<'a> {
            title: &'a str,
            val: String,
            sub: String,
            col: Rgb,
            hist: &'a [f32],
            cores: Option<&'a [f32]>,
        }
        let specs = [
            TuiCard {
                title: "● CPU",
                val: format!("{:.1}%", f.cpu * 100.0),
                sub: format!(
                    "{} · {busy_cores:.1}/{} thr",
                    hogwatch_engine::hardware::short_brand(),
                    f.logical_cpus
                ),
                col: self.theme.cpu,
                hist: &f.history.cpu,
                cores: Some(&f.per_core),
            },
            TuiCard {
                title: "● MEMORY",
                val: fmt::bytes(used),
                sub: fmt::memory_capacity(m),
                col: self.theme.ram,
                hist: &f.history.ram,
                cores: None,
            },
            TuiCard {
                title: "● GPU",
                val: if gpu_ok {
                    format!("{:.0}%", f.gpu.util)
                } else {
                    "n/a".into()
                },
                sub: if gpu_ok {
                    f.gpu.adapter_name.clone()
                } else {
                    "counters unavailable".into()
                },
                col: self.theme.gpu,
                hist: &f.history.gpu,
                cores: None,
            },
            TuiCard {
                title: "● VRAM",
                val: if gpu_ok {
                    fmt::bytes(f.gpu.vram_used)
                } else {
                    "n/a".into()
                },
                sub: if gpu_ok {
                    format!("of {} dedicated", fmt::bytes(f.gpu.vram_total))
                } else {
                    String::new()
                },
                col: self.theme.vram,
                hist: &f.history.vram,
                cores: None,
            },
            TuiCard {
                title: "● PAGING",
                val: paging.value.clone(),
                sub: paging.detail.clone(),
                col: self.theme.warn,
                hist: &paging.history,
                cores: None,
            },
        ];
        for (i, (_, sp)) in Tile::RESOURCES
            .into_iter()
            .chain(Tile::EXTRAS)
            .zip(specs.iter())
            .filter(|(t, _)| self.layout.enabled(*t) && t.resource_available(f))
            .enumerate()
        {
            let TuiCard {
                title,
                ref val,
                ref sub,
                col,
                hist,
                cores,
            } = *sp;
            let row = i as u16 / per_row;
            let col_i = i as u16 % per_row;
            let cx = r.x + col_i * card_w;
            let cy = r.y + row * card_h;
            let cw = if col_i + 1 == per_row {
                r.right() - cx
            } else {
                card_w
            };
            let cr = Rect::new(cx, cy, cw, card_h);
            c.draw_box(cr, self.theme.card, self.theme.border, Some((title, col)));
            let inner = cr.inner(2, 1);
            if inner.w < 6 || inner.h == 0 {
                continue;
            }
            c.text_elided(
                inner.x,
                inner.y,
                inner.w,
                val,
                Style::new(self.theme.text, self.theme.card).bold(),
            );
            if let Some(cores) = cores {
                let strip_w = (inner.w / 2).min(16);
                let strip_h = if inner.h >= 2 && cores.len() > strip_w as usize {
                    2
                } else {
                    1
                };
                c.draw_core_strip(
                    Rect::new(inner.right() - strip_w, inner.y, strip_w, strip_h),
                    cores,
                    self.theme.card,
                    &self.theme,
                );
            }
            if inner.h >= 2 {
                let sub_max = if cores.is_some() && f.per_core.len() > 16 {
                    inner.w / 2
                } else {
                    inner.w
                };
                c.text_elided(
                    inner.x,
                    inner.y + 1,
                    sub_max,
                    sub,
                    Style::new(self.theme.text3, self.theme.card),
                );
            }
            if inner.h >= 3 {
                let gh = inner.h - 2;
                c.draw_braille_graph(
                    Rect::new(inner.x, inner.y + 2, inner.w, gh),
                    hist,
                    1.0,
                    col,
                    self.theme.track,
                    self.theme.card,
                );
            }
        }
    }

    fn draw_attention(&mut self, c: &mut Canvas, r: Rect, f: &Frame, warn_alerts: &[usize]) {
        let crit = warn_alerts
            .iter()
            .filter(|&&i| f.alerts[i].severity == Severity::Critical)
            .count();
        let warn = warn_alerts.len() - crit;
        let accent = if crit > 0 {
            self.theme.crit
        } else {
            self.theme.warn
        };

        if self.alerts_collapsed || r.h <= 1 {
            c.fill_rect(r, ' ', Style::new(self.theme.text, self.theme.card));
            c.set(r.x, r.y, '▌', Style::new(accent, self.theme.card));
            let mut x = r.x + 2;
            x += c.text_elided(
                x,
                r.y,
                18,
                "Needs attention",
                Style::new(self.theme.text, self.theme.card).bold(),
            ) + 1;
            if crit > 0 {
                x += c.pill(
                    x,
                    r.y,
                    &format!("▲ {crit} CRIT"),
                    self.theme.crit,
                    self.theme.card,
                ) + 1;
            }
            if warn > 0 {
                c.pill(
                    x,
                    r.y,
                    &format!("● {warn} WARN"),
                    self.theme.warn,
                    self.theme.card,
                );
            }
            let toggle = "[A: show]";
            let tw = toggle.len() as u16;
            c.text_right(
                r.right() - 1,
                r.y,
                tw,
                toggle,
                Style::new(self.theme.cpu, self.theme.card),
            );
            self.hits.push(HitBox {
                rect: r,
                action: HitAction::ToggleAlertsCollapse,
            });
            return;
        }

        let border_col = canvas::blend(accent, self.theme.border, 0.45);
        c.draw_box(r, self.theme.card, border_col, None);
        // Header inside top border.
        let mut hx = r.x + 2;
        c.set(hx, r.y, ' ', Style::new(self.theme.text, self.theme.card));
        hx += 1;
        hx += c.text_elided(
            hx,
            r.y,
            16,
            "Needs attention",
            Style::new(self.theme.text, self.theme.card).bold(),
        );
        c.set(hx, r.y, ' ', Style::new(self.theme.text, self.theme.card));
        hx += 1;
        if crit > 0 {
            hx += c.pill(
                hx,
                r.y,
                &format!("▲ {crit} CRIT"),
                self.theme.crit,
                self.theme.card,
            );
            c.set(hx, r.y, ' ', Style::new(self.theme.text, self.theme.card));
            hx += 1;
        }
        if warn > 0 {
            hx += c.pill(
                hx,
                r.y,
                &format!("● {warn} WARN"),
                self.theme.warn,
                self.theme.card,
            );
            c.set(hx, r.y, ' ', Style::new(self.theme.text, self.theme.card));
        }

        // Right border controls: [a: all N / fewer] [A: hide].
        let mut rx = r.right().saturating_sub(2);
        let hide_lbl = "[A:hide]";
        let hw = hide_lbl.len() as u16;
        c.text_right(
            rx,
            r.y,
            hw,
            hide_lbl,
            Style::new(self.theme.text3, self.theme.card),
        );
        self.hits.push(HitBox {
            rect: Rect::new(rx.saturating_sub(hw), r.y, hw, 1),
            action: HitAction::ToggleAlertsCollapse,
        });
        rx = rx.saturating_sub(hw + 1);
        if warn_alerts.len() > 3 {
            let exp_lbl = if self.alerts_open {
                "[a:fewer]".into()
            } else {
                format!("[a:all {}]", warn_alerts.len())
            };
            let ew = exp_lbl.len() as u16;
            c.text_right(
                rx,
                r.y,
                ew,
                &exp_lbl,
                Style::new(self.theme.cpu, self.theme.card),
            );
            self.hits.push(HitBox {
                rect: Rect::new(rx.saturating_sub(ew), r.y, ew, 1),
                action: HitAction::ToggleAlertsOpen,
            });
        }

        let inner_rows = r.h.saturating_sub(2) as usize;
        for (k, &ai) in warn_alerts.iter().take(inner_rows).enumerate() {
            let ay = r.y + 1 + k as u16;
            let a = &f.alerts[ai];
            let sc = self.theme.severity_color(a.severity);
            c.set(
                r.x + 2,
                ay,
                if a.severity == Severity::Critical {
                    '▲'
                } else {
                    '●'
                },
                Style::new(sc, self.theme.card),
            );
            let g = &f.groups[a.group];
            let name: &str = a.proc_.map_or(&g.title, |i| &f.procs[i].label);
            let who = if a.count > 1 {
                format!("{}× {name}", a.count)
            } else {
                name.to_string()
            };
            let mut x = r.x + 4;
            let who_w = c.text_elided(
                x,
                ay,
                30.min(r.w / 3),
                &who,
                Style::new(self.theme.text, self.theme.card).bold(),
            );
            x += who_w + 1;
            x += c.pill(x, ay, fmt::code_name(a.flag.code), sc, self.theme.card) + 1;

            // Right-edge quick kill pill.
            let mut line_right = r.right().saturating_sub(2);
            let kill_lbl = if a.count > 1 {
                format!("End {}", a.count)
            } else {
                "End".into()
            };
            let can_act = a.proc_.map_or_else(
                || group_killable_counts(f, a.group).1 > 0,
                |i| can_kill(&f.procs[i]),
            );
            if can_act && r.w >= 84 {
                let kw = c.pill_right(line_right, ay, &kill_lbl, self.theme.crit, self.theme.card);
                self.hits.push(HitBox {
                    rect: Rect::new(line_right.saturating_sub(kw), ay, kw, 1),
                    action: HitAction::KillAlert(k),
                });
                line_right = line_right.saturating_sub(kw + 1);
            }
            if *g.title != *name && line_right > x + 28 {
                let in_txt = format!("in {}", g.title);
                let in_w = c.text_right(
                    line_right,
                    ay,
                    24,
                    &in_txt,
                    Style::new(self.theme.text3, self.theme.card),
                );
                line_right = line_right.saturating_sub(in_w + 2);
            }
            if line_right > x {
                c.text_elided(
                    x,
                    ay,
                    line_right - x,
                    &a.flag.reason,
                    Style::new(self.theme.text2, self.theme.card),
                );
            }
            self.hits.push(HitBox {
                rect: Rect::new(r.x + 1, ay, line_right.saturating_sub(r.x + 1), 1),
                action: HitAction::SelectAlert(k),
            });
        }
    }

    fn draw_table(&mut self, c: &mut Canvas, r: Rect, f: &Frame) {
        if r.h < 3 {
            return;
        }
        // Toolbar row (tabs + filter + Now/10m).
        let tb_y = r.y;
        c.fill_rect(
            Rect::new(r.x, tb_y, r.w, 1),
            ' ',
            Style::new(self.theme.text, self.theme.bg),
        );
        let mut x = r.x + 1;
        let flagged = f
            .groups
            .iter()
            .filter(|g| g.worst.is_some_and(|s| s >= Severity::Warn))
            .count();
        for &(tab, label, key) in &TABS {
            let n = match tab {
                Tab::All => f.groups.len(),
                Tab::Flagged => flagged,
                Tab::Kind(k) => f.groups.iter().filter(|g| g.kind == k).count(),
            };
            let txt = if r.w >= 112 {
                format!("{key}:{label} {n}")
            } else {
                format!("{key}:{label}")
            };
            let on = self.tab == tab;
            let (fg, bg) = if on {
                (
                    self.theme.cpu,
                    canvas::blend(self.theme.cpu, self.theme.bg, 0.24),
                )
            } else {
                (self.theme.text2, self.theme.card)
            };
            let bw = txt.len() as u16 + 2;
            if x + bw + 20 > r.right() {
                break;
            }
            c.text_elided(x, tb_y, bw, &format!(" {txt} "), Style::new(fg, bg).bold());
            self.hits.push(HitBox {
                rect: Rect::new(x, tb_y, bw, 1),
                action: HitAction::Tab(tab),
            });
            x += bw + 1;
        }

        // Right-aligned [Now/10m] + filter box.
        let mut rx = r.right().saturating_sub(1);
        let mode_lbl = if self.avg_mode { "t:10m avg" } else { "t:Now" };
        let mw = c.pill_right(rx, tb_y, mode_lbl, self.theme.cpu, self.theme.bg);
        self.hits.push(HitBox {
            rect: Rect::new(rx.saturating_sub(mw), tb_y, mw, 1),
            action: HitAction::ToggleAvg,
        });
        rx = rx.saturating_sub(mw + 1);

        let filter_w = rx.saturating_sub(x + 1).clamp(0, 30);
        if filter_w >= 10 {
            let fx = rx - filter_w;
            let fbg = if self.filter_focus {
                self.theme.card_hi
            } else {
                self.theme.card
            };
            let ffg = if self.filter_focus || !self.filter.is_empty() {
                self.theme.text
            } else {
                self.theme.text3
            };
            let shown = if self.filter.is_empty() {
                if self.filter_focus {
                    "/ ▌".into()
                } else {
                    "/ Filter…".into()
                }
            } else if self.filter_focus {
                format!("/ {}▌", self.filter)
            } else {
                format!(
                    "/ {} ({})",
                    self.filter,
                    self.rows
                        .iter()
                        .filter(|r| matches!(r, Row::Group(_)))
                        .count()
                )
            };
            c.fill_rect(Rect::new(fx, tb_y, filter_w, 1), ' ', Style::new(ffg, fbg));
            c.text_elided(
                fx + 1,
                tb_y,
                filter_w.saturating_sub(2),
                &shown,
                Style::new(ffg, fbg),
            );
        }

        // Column layout.
        let cols = TableCols::new(
            r.x,
            r.w,
            f.gpu.per_process(),
            f.gpu.per_process() && f.gpu.vram_total > 0,
        );
        let head_y = r.y + 1;
        c.fill_rect(
            Rect::new(r.x, head_y, r.w, 1),
            ' ',
            Style::new(self.theme.text3, self.theme.panel),
        );
        let arrow = if self.desc { "↓" } else { "↑" };
        let (th_text, th_text3, th_panel) = (self.theme.text, self.theme.text3, self.theme.panel);
        let draw_head = |c: &mut Canvas,
                         hits: &mut Vec<HitBox>,
                         key: Option<SortKey>,
                         x0: u16,
                         x1: u16,
                         lbl: &str,
                         right: bool| {
            let active = key == Some(self.sort);
            let txt = if active {
                format!("{lbl} {arrow}")
            } else {
                lbl.to_string()
            };
            let st = if active {
                Style::new(th_text, th_panel).bold()
            } else {
                Style::new(th_text3, th_panel).bold()
            };
            if right {
                c.text_right(
                    x1.saturating_sub(1),
                    head_y,
                    x1.saturating_sub(x0),
                    &txt,
                    st,
                );
            } else {
                c.text_elided(x0 + 1, head_y, x1.saturating_sub(x0 + 1), &txt, st);
            }
            if let Some(k) = key {
                hits.push(HitBox {
                    rect: Rect::new(x0, head_y, x1.saturating_sub(x0), 1),
                    action: HitAction::Sort(k),
                });
            }
        };
        let cpu_lbl = if self.avg_mode { "CPU 10m" } else { "CPU" };
        draw_head(
            c,
            &mut self.hits,
            Some(SortKey::Name),
            r.x,
            cols.name_end,
            "NAME",
            false,
        );
        draw_head(
            c,
            &mut self.hits,
            Some(SortKey::Cpu),
            cols.cpu.0,
            cols.cpu.1,
            cpu_lbl,
            true,
        );
        draw_head(
            c,
            &mut self.hits,
            Some(SortKey::Mem),
            cols.mem.0,
            cols.mem.1,
            "MEMORY",
            true,
        );
        if let Some(g) = cols.gpu {
            draw_head(c, &mut self.hits, Some(SortKey::Gpu), g.0, g.1, "GPU", true);
        }
        if let Some(v) = cols.vram {
            draw_head(
                c,
                &mut self.hits,
                Some(SortKey::Vram),
                v.0,
                v.1,
                "VRAM",
                true,
            );
        }
        if let Some(t) = cols.trend {
            let win = fmt::spark_window(HISTORY, self.interval);
            draw_head(
                c,
                &mut self.hits,
                None,
                t.0,
                t.1,
                &format!("CPU · {win}"),
                true,
            );
        }

        // Scrollable rows viewport.
        let body_y = r.y + 2;
        let body_h = r.h.saturating_sub(2);
        self.table_rect = Rect::new(r.x, body_y, r.w, body_h);
        self.table_visible = body_h as usize;

        if self.rows.is_empty() {
            let msg = if !self.filter.is_empty() {
                format!(
                    "No processes match \"{}\" — press Esc to clear filter",
                    self.filter
                )
            } else {
                match self.tab {
                    Tab::Flagged => "No flagged processes — everything looks clean".into(),
                    Tab::Kind(OwnerKind::Game) => "No games running".into(),
                    _ => "No groups in this category".into(),
                }
            };
            let mx = r.x + r.w.saturating_sub(msg.chars().count() as u16) / 2;
            c.text_elided(
                mx,
                body_y + body_h / 2,
                r.w,
                &msg,
                Style::new(self.theme.text3, self.theme.bg),
            );
            return;
        }

        let max_scroll = self.rows.len().saturating_sub(body_h as usize);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }

        for vy in 0..body_h {
            let ri = self.scroll + vy as usize;
            let Some(&row) = self.rows.get(ri) else { break };
            let ry = body_y + vy;
            let selected = self.selected.is_some_and(|s| is_row_selected(f, row, s));
            let marked = self.marks.iter().any(|&s| is_row_selected(f, row, s));
            let bg = if selected || marked {
                self.theme.row_sel
            } else if matches!(row, Row::Group(_)) {
                self.theme.card
            } else if ri.is_multiple_of(2) {
                self.theme.row_alt
            } else {
                self.theme.bg
            };
            c.fill_rect(
                Rect::new(r.x, ry, r.w, 1),
                ' ',
                Style::new(self.theme.text, bg),
            );
            self.hits.push(HitBox {
                rect: Rect::new(r.x, ry, r.w, 1),
                action: HitAction::Row(ri),
            });

            match row {
                Row::Group(gi) => {
                    let g = &f.groups[gi];
                    let kc = g.agent.map_or_else(
                        || self.theme.owner_color(g.kind),
                        |a| self.theme.agent_color(a),
                    );
                    let open = self.expanded.contains(&g.key);
                    if marked {
                        c.set(r.x, ry, MARK, Style::new(self.theme.warn, bg));
                    } else {
                        c.set(r.x, ry, '▌', Style::new(kc, bg));
                    }
                    c.set(
                        r.x + 1,
                        ry,
                        if open { '▾' } else { '▸' },
                        Style::new(self.theme.text2, bg),
                    );
                    let chip_txt = g.agent.map_or_else(|| short_kind(g.kind), short_agent);
                    let cw = c.pill(r.x + 3, ry, chip_txt, kc, bg);
                    let tx = r.x + 4 + cw;

                    let mut name_lim = cols.name_end.saturating_sub(1);
                    if let Some(sev) = g.worst.filter(|s| *s >= Severity::Warn) {
                        let n = g
                            .members
                            .iter()
                            .filter(|&&m| f.procs[m].worst.is_some_and(|s| s >= Severity::Warn))
                            .count()
                            .max(g.flags.len());
                        let sym = if sev == Severity::Critical {
                            '▲'
                        } else {
                            '●'
                        };
                        let bw = c.pill_right(
                            name_lim,
                            ry,
                            &format!("{sym}{n}"),
                            self.theme.severity_color(sev),
                            bg,
                        );
                        name_lim = name_lim.saturating_sub(bw + 1);
                    }
                    let tw = c.text_elided(
                        tx,
                        ry,
                        name_lim.saturating_sub(tx),
                        &g.title,
                        Style::new(self.theme.text, bg).bold(),
                    );
                    let sx = tx + tw + 1;
                    if name_lim > sx + 4 {
                        let meta = if g.subtitle.is_empty() {
                            format!("({}p)", g.members.len())
                        } else {
                            format!("({}p · {})", g.members.len(), g.subtitle)
                        };
                        c.text_elided(
                            sx,
                            ry,
                            name_lim - sx,
                            &meta,
                            Style::new(self.theme.text3, bg),
                        );
                    }

                    let cpu = if self.avg_mode { g.cpu_avg_10m } else { g.cpu };
                    let cpu_frac = cpu / f.logical_cpus.max(1) as f32;
                    c.text_right(
                        cols.cpu.1 - 1,
                        ry,
                        cols.cpu.1 - cols.cpu.0,
                        &fmt::cpu_pct(cpu, f.logical_cpus),
                        Style::new(self.theme.heat(cpu_frac, self.theme.cpu), bg).bold(),
                    );
                    let mem_frac = g.mem as f32 / f.mem.phys_total.max(1) as f32;
                    c.text_right(
                        cols.mem.1 - 1,
                        ry,
                        cols.mem.1 - cols.mem.0,
                        &fmt::bytes(g.mem),
                        Style::new(self.theme.heat(mem_frac, self.theme.ram), bg).bold(),
                    );
                    if let Some(gc) = cols.gpu {
                        c.text_right(
                            gc.1 - 1,
                            ry,
                            gc.1 - gc.0,
                            &fmt::pct(g.gpu),
                            Style::new(
                                self.theme
                                    .heat(g.gpu.unwrap_or_default() / 100.0, self.theme.gpu),
                                bg,
                            )
                            .bold(),
                        );
                    }
                    if let Some(vc) = cols.vram {
                        let txt = if g.vram == 0 && g.vram_unknown {
                            "?".into()
                        } else if g.vram == 0 {
                            "—".into()
                        } else if g.vram_unknown {
                            format!("{}+?", fmt::bytes(g.vram))
                        } else {
                            fmt::bytes(g.vram)
                        };
                        let vf = g.vram as f32 / f.gpu.vram_total.max(1) as f32;
                        c.text_right(
                            vc.1 - 1,
                            ry,
                            vc.1 - vc.0,
                            &txt,
                            Style::new(self.theme.heat(vf, self.theme.vram), bg).bold(),
                        );
                    }
                    if let Some(tc) = cols.trend {
                        let sw = (tc.1 - tc.0).saturating_sub(2);
                        let peak = g.spark.iter().copied().fold(0.0f32, f32::max).max(0.25);
                        c.draw_braille_graph(
                            Rect::new(tc.0 + 1, ry, sw, 1),
                            &g.spark,
                            peak * 1.1,
                            self.theme.cpu,
                            self.theme.track,
                            bg,
                        );
                    }
                }
                Row::Proc {
                    idx,
                    depth,
                    last_sibling,
                } => {
                    let p = &f.procs[idx];
                    if marked {
                        c.set(r.x, ry, MARK, Style::new(self.theme.warn, bg));
                    } else if selected {
                        c.set(r.x, ry, '▌', Style::new(self.theme.cpu, bg));
                    }
                    let indent = 3 + depth as u16 * 2;
                    let gx = r.x + indent;
                    if depth > 0 {
                        c.text_elided(
                            gx.saturating_sub(2),
                            ry,
                            2,
                            if last_sibling { "└─" } else { "├─" },
                            Style::new(self.theme.border, bg),
                        );
                    }
                    c.set(
                        gx,
                        ry,
                        '●',
                        Style::new(self.theme.tool_color(p.tool, p.role), bg),
                    );
                    let tx = gx + 2;
                    let mut name_lim = cols.name_end.saturating_sub(1);
                    if let Some(fl) = p.flags.iter().max_by_key(|fl| fl.severity) {
                        let tag = if p.flags.len() > 1 {
                            format!("{}+{}", fmt::code_name(fl.code), p.flags.len() - 1)
                        } else {
                            fmt::code_name(fl.code).to_string()
                        };
                        let bw = c.pill_right(
                            name_lim,
                            ry,
                            &tag,
                            self.theme.severity_color(fl.severity),
                            bg,
                        );
                        name_lim = name_lim.saturating_sub(bw + 1);
                    }
                    let tw = c.text_elided(
                        tx,
                        ry,
                        name_lim.saturating_sub(tx),
                        &p.label,
                        Style::new(self.theme.text, bg),
                    );
                    let px = tx + tw + 1;
                    if name_lim > px + 4 {
                        c.text_elided(
                            px,
                            ry,
                            name_lim - px,
                            &p.pid.to_string(),
                            Style::new(self.theme.text3, bg),
                        );
                    }

                    let cpu = if self.avg_mode { p.cpu_avg_10m } else { p.cpu };
                    let cpu_frac = cpu / f.logical_cpus.max(1) as f32;
                    c.text_right(
                        cols.cpu.1 - 1,
                        ry,
                        cols.cpu.1 - cols.cpu.0,
                        &fmt::cpu_pct(cpu, f.logical_cpus),
                        Style::new(self.theme.heat(cpu_frac, self.theme.cpu), bg),
                    );
                    let mem_frac = p.mem as f32 / f.mem.phys_total.max(1) as f32;
                    c.text_right(
                        cols.mem.1 - 1,
                        ry,
                        cols.mem.1 - cols.mem.0,
                        &fmt::bytes(p.mem),
                        Style::new(self.theme.heat(mem_frac, self.theme.ram), bg),
                    );
                    if let Some(gc) = cols.gpu {
                        c.text_right(
                            gc.1 - 1,
                            ry,
                            gc.1 - gc.0,
                            &fmt::pct(p.gpu),
                            Style::new(
                                self.theme
                                    .heat(p.gpu.unwrap_or_default() / 100.0, self.theme.gpu),
                                bg,
                            ),
                        );
                    }
                    if let Some(vc) = cols.vram {
                        let (txt, vf) = match p.vram {
                            Some(0) | None if p.vram_raw == 0 => ("—".into(), 0.0),
                            Some(0) => ("—".into(), 0.0),
                            Some(b) => (fmt::bytes(b), b as f32 / f.gpu.vram_total.max(1) as f32),
                            None => ("?".into(), 0.0),
                        };
                        c.text_right(
                            vc.1 - 1,
                            ry,
                            vc.1 - vc.0,
                            &txt,
                            Style::new(self.theme.heat(vf, self.theme.vram), bg),
                        );
                    }
                    if let Some(tc) = cols.trend {
                        c.text_right(
                            tc.1 - 1,
                            ry,
                            tc.1 - tc.0,
                            &format!("up {}", fmt::age(p.age_secs)),
                            Style::new(self.theme.text3, bg),
                        );
                    }
                }
                Row::Unattributed => {
                    c.text_elided(
                        r.x + 5,
                        ry,
                        cols.name_end.saturating_sub(r.x + 6),
                        fmt::UNATTRIBUTED,
                        Style::new(self.theme.text3, bg),
                    );
                    let frac = f.unattributed / f.logical_cpus.max(1) as f32;
                    c.text_right(
                        cols.cpu.1 - 1,
                        ry,
                        cols.cpu.1 - cols.cpu.0,
                        &fmt::cpu_pct(f.unattributed, f.logical_cpus),
                        Style::new(self.theme.heat(frac, self.theme.cpu), bg),
                    );
                }
            }
        }

        // Scrollbar thumb on right edge if rows overflow.
        if self.rows.len() > body_h as usize && body_h >= 2 {
            let thumb_h = ((body_h as usize * body_h as usize) / self.rows.len()).max(1) as u16;
            let thumb_y =
                body_y + ((self.scroll * (body_h - thumb_h) as usize) / max_scroll.max(1)) as u16;
            for sy in body_y..(body_y + body_h) {
                let (ch, col) = if sy >= thumb_y && sy < thumb_y + thumb_h {
                    ('┃', self.theme.text3)
                } else {
                    ('│', self.theme.border)
                };
                c.set(r.right() - 1, sy, ch, Style::new(col, self.theme.bg));
            }
        }
    }

    fn draw_detail(&mut self, c: &mut Canvas, r: Rect, f: &Frame) {
        let Some(sel) = self.selected else { return };
        c.draw_box(
            r,
            self.theme.panel,
            self.theme.border,
            Some(("Inspect", self.theme.text2)),
        );
        let close_lbl = "[d:close ×]";
        let cw = close_lbl.len() as u16;
        c.text_right(
            r.right() - 2,
            r.y,
            cw,
            close_lbl,
            Style::new(self.theme.text3, self.theme.panel),
        );
        self.hits.push(HitBox {
            rect: Rect::new(r.right() - 2 - cw, r.y, cw, 1),
            action: HitAction::CloseDetail,
        });

        let inner = r.inner(2, 1);
        if inner.h == 0 || inner.w < 20 {
            return;
        }
        match sel {
            Sel::Proc(pid, ct) => {
                let Some(p) = f.procs.iter().find(|p| p.pid == pid && p.create_time == ct) else {
                    c.text_elided(
                        inner.x,
                        inner.y,
                        inner.w,
                        "That process has exited.",
                        Style::new(self.theme.text3, self.theme.panel),
                    );
                    return;
                };
                let g = &f.groups[p.group];
                let mut x = inner.x;
                x += c.text_elided(
                    x,
                    inner.y,
                    inner.w / 2,
                    &p.label,
                    Style::new(self.theme.text, self.theme.panel).bold(),
                ) + 1;
                x += c.text_elided(
                    x,
                    inner.y,
                    32,
                    &format!("{} · PID {}", fmt::proc_kind_label(p), p.pid),
                    Style::new(self.theme.text3, self.theme.panel),
                ) + 1;
                for fl in &p.flags {
                    if x + 12 >= inner.right() {
                        break;
                    }
                    x += c.text_elided(
                        x,
                        inner.y,
                        inner.right().saturating_sub(x),
                        &format!("● {} ", fl.reason),
                        Style::new(self.theme.severity_color(fl.severity), self.theme.panel),
                    );
                }
                if inner.h >= 2 {
                    let parent = f
                        .procs
                        .iter()
                        .find(|q| q.pid == p.ppid && q.create_time <= p.create_time);
                    let parent_txt = match parent {
                        Some(q) => format!("{} ({})", q.label, q.pid),
                        None if p.ppid == 0 => "—".into(),
                        None => format!("{} (exited)", p.ppid),
                    };
                    let thr_txt = if p.thread_delta_10m >= 10 {
                        format!("{}(+{})", p.threads, p.thread_delta_10m)
                    } else {
                        p.threads.to_string()
                    };
                    let hnd_txt = fmt::handles(p);
                    let hung_suffix = if p.hung_secs > 0 {
                        format!("   HUNG {}s", p.hung_secs)
                    } else {
                        String::new()
                    };
                    let line1 = format!(
                        "Group: {}   Parent: {}   Up: {}   Thr/{}: {}/{}{}",
                        g.title,
                        parent_txt,
                        fmt::age(p.age_secs),
                        if cfg!(windows) { "Hnd" } else { "FD" },
                        thr_txt,
                        hnd_txt,
                        hung_suffix
                    );
                    c.text_elided(
                        inner.x,
                        inner.y + 1,
                        inner.w,
                        &line1,
                        Style::new(self.theme.text2, self.theme.panel),
                    );
                }
                if inner.h >= 3 {
                    let vram_txt = match p.vram {
                        Some(v) if v > 0 => fmt::bytes(v),
                        None if p.vram_raw > 0 => format!("? (raw {})", fmt::bytes(p.vram_raw)),
                        _ => "—".into(),
                    };
                    let line2 = format!(
                        "CPU: {} now ({:.2}c) / {} 10m   RAM: {} · {} ws   GPU: {} · VRAM: {}   I/O total: {} R · {} W",
                        fmt::cpu_pct(p.cpu, f.logical_cpus),
                        p.cpu,
                        fmt::cpu_pct(p.cpu_avg_10m, f.logical_cpus),
                        fmt::memory_detail(p.mem, p.commit),
                        fmt::bytes(p.working_set),
                        if p.gpu.is_some_and(|u| u >= 0.5) {
                            format!("{} {}", fmt::pct(p.gpu), p.gpu_engine.label())
                        } else {
                            "—".into()
                        },
                        vram_txt,
                        fmt::io_bytes(p.io_available, p.io_read),
                        fmt::io_bytes(p.io_available, p.io_write)
                    );
                    c.text_elided(
                        inner.x,
                        inner.y + 2,
                        inner.w,
                        &line2,
                        Style::new(self.theme.text2, self.theme.panel),
                    );
                }
                if inner.h >= 4 {
                    let cmd = p
                        .cmdline
                        .as_deref()
                        .or(p.exe.as_deref())
                        .unwrap_or("(command line not readable)");
                    let cmd_lines = inner.h.saturating_sub(4).max(1);
                    draw_wrapped(
                        c,
                        Rect::new(inner.x, inner.y + 3, inner.w, cmd_lines),
                        cmd,
                        Style::new(self.theme.text3, self.theme.panel),
                    );
                }
                if inner.h >= 5 {
                    let act = if can_kill(p) {
                        "[y] Copy cmd   [o] Open location   [x/Del] End process   [X] End tree   [K] End group"
                    } else {
                        cannot_kill_reason(p)
                    };
                    let col = if can_kill(p) {
                        self.theme.cpu
                    } else {
                        self.theme.text3
                    };
                    c.text_elided(
                        inner.x,
                        inner.bottom() - 1,
                        inner.w,
                        act,
                        Style::new(col, self.theme.panel),
                    );
                }
            }
            Sel::Group(k) => {
                let Some(gi) = f.groups.iter().position(|g| g.key == k) else {
                    c.text_elided(
                        inner.x,
                        inner.y,
                        inner.w,
                        "That group has exited.",
                        Style::new(self.theme.text3, self.theme.panel),
                    );
                    return;
                };
                let g = &f.groups[gi];
                let spark_w: u16 = if inner.w >= 76 { 34 } else { 0 };
                let left_w = inner
                    .w
                    .saturating_sub(if spark_w > 0 { spark_w + 2 } else { 0 });

                let mut x = inner.x;
                x += c.text_elided(
                    x,
                    inner.y,
                    left_w,
                    &g.title,
                    Style::new(self.theme.text, self.theme.panel).bold(),
                ) + 2;
                if !g.subtitle.is_empty() && x < inner.x + left_w {
                    c.text_elided(
                        x,
                        inner.y,
                        (inner.x + left_w).saturating_sub(x),
                        &g.subtitle,
                        Style::new(self.theme.text3, self.theme.panel),
                    );
                }
                if inner.h >= 2 {
                    let summary = format!(
                        "{} procs · CPU {} now / {} 10m · RAM {} · GPU {} · VRAM {}",
                        g.members.len(),
                        fmt::cpu_pct(g.cpu, f.logical_cpus),
                        fmt::cpu_pct(g.cpu_avg_10m, f.logical_cpus),
                        fmt::memory_detail(g.mem, g.commit),
                        fmt::pct(g.gpu),
                        if !cfg!(windows) {
                            "—".into()
                        } else if g.vram_unknown {
                            format!("{} + ?", fmt::bytes(g.vram))
                        } else {
                            fmt::bytes(g.vram)
                        }
                    );
                    c.text_elided(
                        inner.x,
                        inner.y + 1,
                        left_w,
                        &summary,
                        Style::new(self.theme.text2, self.theme.panel),
                    );
                }
                let mut fy = inner.y + 2;
                let max_fy = inner.bottom().saturating_sub(1);
                for fl in &g.flags {
                    if fy >= max_fy {
                        break;
                    }
                    c.text_elided(
                        inner.x,
                        fy,
                        left_w,
                        &format!("● {}: {}", fmt::code_name(fl.code), fl.reason),
                        Style::new(self.theme.severity_color(fl.severity), self.theme.panel),
                    );
                    fy += 1;
                }
                let flagged: Vec<&Proc> = g
                    .members
                    .iter()
                    .map(|&m| &f.procs[m])
                    .filter(|p| !p.flags.is_empty())
                    .collect();
                for (fi, p) in flagged.iter().enumerate() {
                    if fy >= max_fy {
                        let rem = flagged.len().saturating_sub(fi);
                        if rem > 0 && fy == max_fy && inner.h >= 4 {
                            c.text_elided(
                                inner.x,
                                fy - 1,
                                left_w,
                                &format!("… +{rem} more flagged processes"),
                                Style::new(self.theme.text3, self.theme.panel),
                            );
                        }
                        break;
                    }
                    if let Some(fl) = p.flags.first() {
                        c.text_elided(
                            inner.x,
                            fy,
                            left_w,
                            &format!("● {} ({}): {}", p.label, p.pid, fl.reason),
                            Style::new(self.theme.severity_color(fl.severity), self.theme.panel),
                        );
                        fy += 1;
                    }
                }
                let (kill_all, kill_flag) = group_killable_counts(f, gi);
                let act = if !cfg!(windows) {
                    "Process view is read-only".into()
                } else if kill_all == 0 {
                    "Protected group (no killable processes)".into()
                } else if kill_flag > 0 && kill_flag < kill_all {
                    format!("[K] End all {kill_all}   [F] End {kill_flag} flagged   [y] Copy title")
                } else {
                    format!("[K] End all {kill_all} processes   [y] Copy title")
                };
                c.text_elided(
                    inner.x,
                    inner.bottom() - 1,
                    left_w,
                    &act,
                    Style::new(
                        if kill_all > 0 {
                            self.theme.cpu
                        } else {
                            self.theme.text3
                        },
                        self.theme.panel,
                    ),
                );

                if spark_w > 0 && inner.h >= 3 {
                    let sx = inner.x + left_w + 2;
                    let peak = g.spark.iter().copied().fold(0.0f32, f32::max).max(0.25);
                    let win = fmt::spark_window(HISTORY, self.interval);
                    c.text_elided(
                        sx,
                        inner.y,
                        spark_w,
                        &format!("CPU · {win} · peak {peak:.2}c"),
                        Style::new(self.theme.text3, self.theme.panel),
                    );
                    c.draw_braille_graph(
                        Rect::new(sx, inner.y + 1, spark_w, inner.h - 1),
                        &g.spark,
                        peak * 1.1,
                        self.theme.cpu,
                        self.theme.track,
                        self.theme.panel,
                    );
                }
            }
        }
    }

    fn draw_footer(&self, c: &mut Canvas, r: Rect) {
        c.fill_rect(r, ' ', Style::new(self.theme.text3, self.theme.panel));
        let marked = format!(
            " {} marked  ·  Del/x End marked  ·  X with children  ·  Ins mark  ·  Esc clear",
            self.marks.len()
        );
        let keys = if self.marks.is_empty() {
            footer_keys(r.w)
        } else {
            marked
        };
        c.text_elided(
            r.x,
            r.y,
            r.w,
            &keys,
            Style::new(self.theme.text3, self.theme.panel),
        );
        if let Some((msg, _, ok)) = &self.toast {
            let col = if *ok { self.theme.gpu } else { self.theme.crit };
            c.pill_right(r.right() - 1, r.y, msg, col, self.theme.panel);
        }
    }

    fn draw_kill_modal(&self, c: &mut Canvas, vp: Rect) {
        let Some(plan) = &self.kill else { return };
        let mw = vp.w.saturating_sub(8).clamp(44, 72);
        let mh = vp.h.saturating_sub(6).clamp(12, 22);
        let mr = Rect::new(
            vp.x + (vp.w.saturating_sub(mw)) / 2,
            vp.y + (vp.h.saturating_sub(mh)) / 2,
            mw,
            mh,
        );
        c.draw_box(
            mr,
            self.theme.card,
            self.theme.crit,
            Some((&plan.title, self.theme.text)),
        );
        let inner = mr.inner(2, 1);
        let n = plan.targets.len();
        let mut y = inner.y;
        c.text_elided(
            inner.x,
            y,
            inner.w,
            &format!(
                "Force-ends {n} process{} (unsaved work will be lost):",
                if n == 1 { "" } else { "es" }
            ),
            Style::new(self.theme.text2, self.theme.card),
        );
        y += 1;

        let mut foreign: Vec<&str> = plan
            .targets
            .iter()
            .filter_map(|t| t.other_group.as_deref())
            .collect();
        foreign.sort_unstable();
        foreign.dedup();
        if !foreign.is_empty() && y + 3 < inner.bottom() {
            c.text_elided(
                inner.x,
                y,
                inner.w,
                &format!("▲ Includes other groups: {}", foreign.join(", ")),
                Style::new(self.theme.warn, self.theme.card).bold(),
            );
            y += 1;
        }
        if plan.orphan_children > 0 && y + 3 < inner.bottom() {
            c.text_elided(
                inner.x,
                y,
                inner.w,
                &format!(
                    "▲ Leaves {} live child process(es) orphaned — press [T] for End tree",
                    plan.orphan_children
                ),
                Style::new(self.theme.warn, self.theme.card).bold(),
            );
            y += 1;
        }

        let footer_rows = 2 + u16::from(plan.skipped > 0);
        let list_h = inner.bottom().saturating_sub(y + footer_rows) as usize;
        let ordered = kill_lines(plan);
        let scroll = self
            .kill_scroll
            .min(ordered.len().saturating_sub(list_h.max(1)));
        for (i, (line, warn, head)) in ordered.iter().skip(scroll).take(list_h).enumerate() {
            let ly = y + i as u16;
            let col = if *warn {
                self.theme.warn
            } else {
                self.theme.text
            };
            let style = Style::new(col, self.theme.card);
            c.text_elided(
                inner.x + 1,
                ly,
                inner.w.saturating_sub(2),
                line,
                if *head { style.bold() } else { style },
            );
        }
        if ordered.len() > list_h {
            let hint = format!(
                "showing {}-{} of {} (↑/↓ scroll)",
                scroll + 1,
                (scroll + list_h).min(ordered.len()),
                ordered.len()
            );
            c.text_right(
                inner.right(),
                inner.bottom() - footer_rows,
                inner.w,
                &hint,
                Style::new(self.theme.text3, self.theme.card),
            );
        }
        if plan.skipped > 0 {
            c.text_elided(
                inner.x,
                inner.bottom() - 2,
                inner.w,
                &format!(
                    "{} Windows/launcher process(es) and their subtrees are shielded.",
                    plan.skipped
                ),
                Style::new(self.theme.text3, self.theme.card),
            );
        }
        let btns = if plan.orphan_children > 0 && plan.grouped {
            "[Y] End now    [T] Include children    [N / Esc] Cancel"
        } else if plan.orphan_children > 0 {
            "[Y] End now    [T] Switch to tree    [N / Esc] Cancel"
        } else {
            "[Y] End now    [N / Esc] Cancel"
        };
        c.text_elided(
            inner.x,
            inner.bottom() - 1,
            inner.w,
            btns,
            Style::new(self.theme.crit, self.theme.card).bold(),
        );
    }

    fn draw_help_modal(&self, c: &mut Canvas, vp: Rect) {
        let mw = vp.w.saturating_sub(8).clamp(50, 74);
        let mh = vp.h.saturating_sub(4).clamp(16, 23);
        let mr = Rect::new(
            vp.x + (vp.w.saturating_sub(mw)) / 2,
            vp.y + (vp.h.saturating_sub(mh)) / 2,
            mw,
            mh,
        );
        c.draw_box(
            mr,
            self.theme.card,
            self.theme.cpu,
            Some(("hogwatch-tui · Keyboard & Mouse", self.theme.cpu)),
        );
        let inner = mr.inner(2, 1);
        let lines = [
            (
                "↑ / ↓ / j / k / PgUp / PgDn",
                "Move selection (mouse wheel scrolls)",
            ),
            (
                "→ / l / ← / h / Enter",
                "Expand/collapse group · Enter toggles Inspect",
            ),
            (
                "1 – 7  or  Tab / Shift+Tab",
                "Switch category tabs (All, Flagged, Agents…)",
            ),
            (
                "/  or  Ctrl+F",
                "Filter name, cmdline, path, cwd, flags, PID",
            ),
            (
                "c / m / g / v / n  ·  r",
                "Sort by CPU, Mem, GPU, VRAM, Name · reverse",
            ),
            (
                "t  ·  i  ·  Space",
                "Toggle Now/10m avg · cycle interval · Pause",
            ),
            (
                "p  or  Ctrl+T",
                "Cycle theme (hog, airceo, midnight, oled…)",
            ),
            ("F3", "Displays · Tab to switch · r to refresh"),
            ("F4", "Sensor setup and channel coverage"),
            ("F5", "Agent workloads, slot estimates and queue"),
            ("F6", "CPU, GPU, board, memory and disk specs"),
            ("F7", "Situation Room and live metrics"),
            ("F8", "I/O: network and disk throughput, latency"),
            ("F9", "Memory: RAM, cache, commit, paging, GPU memory"),
            (
                "F2 / ,  ·  s  ·  d  ·  z  ·  a / A",
                "Configure · Sensors · Inspect · Compact · Alerts",
            ),
            (
                "x / Del  ·  X / Shift+Del",
                "End process  ·  End process tree (confirmed)",
            ),
            (
                "K  ·  F  ·  Insert",
                "End group · End flagged · Mark row (x ends marked)",
            ),
            ("y  ·  o", "Copy command line  ·  Open file location"),
            (
                "Esc  ·  q / Ctrl+C",
                "Clear filter → close panel → deselect  ·  Quit",
            ),
        ];
        for (i, (k, desc)) in lines
            .iter()
            .filter(|(key, _)| cfg!(windows) || !(key.starts_with("x /") || key.starts_with("K  ")))
            .enumerate()
        {
            let y = inner.y + i as u16;
            if y + 1 >= inner.bottom() {
                break;
            }
            c.text_elided(
                inner.x,
                y,
                28,
                k,
                Style::new(self.theme.cpu, self.theme.card).bold(),
            );
            c.text_elided(
                inner.x + 29,
                y,
                inner.w.saturating_sub(29),
                desc,
                Style::new(self.theme.text2, self.theme.card),
            );
        }
        c.text_elided(
            inner.x,
            inner.bottom() - 1,
            inner.w,
            "Press Esc, ? or click anywhere to close.",
            Style::new(self.theme.text3, self.theme.card),
        );
    }
}

struct TableCols {
    name_end: u16,
    cpu: (u16, u16),
    mem: (u16, u16),
    gpu: Option<(u16, u16)>,
    vram: Option<(u16, u16)>,
    trend: Option<(u16, u16)>,
}

impl TableCols {
    fn new(x0: u16, width: u16, has_gpu: bool, has_vram: bool) -> Self {
        let mut x = x0 + width.saturating_sub(1);
        let mut take = |w: u16| -> (u16, u16) {
            let r = (x.saturating_sub(w), x);
            x = r.0;
            r
        };
        let trend = (width >= 116).then(|| take(16));
        let vram = (width >= 96 && has_gpu && has_vram).then(|| take(10));
        let gpu = (width >= 82 && has_gpu).then(|| take(7));
        let mem = take(10);
        let cpu = take(9);
        Self {
            name_end: x,
            cpu,
            mem,
            gpu,
            vram,
            trend,
        }
    }
}

fn is_row_selected(f: &Frame, row: Row, sel: Sel) -> bool {
    match (row, sel) {
        (Row::Group(g), Sel::Group(k)) => f.groups[g].key == k,
        (Row::Proc { idx, .. }, Sel::Proc(pid, ct)) => {
            f.procs[idx].pid == pid && f.procs[idx].create_time == ct
        }
        _ => false,
    }
}

/// The marker drawn in the first column of a row marked with Insert.
const MARK: char = '■';

fn row_sel(f: &Frame, r: Row) -> Option<Sel> {
    match r {
        Row::Group(g) => Some(Sel::Group(f.groups[g].key)),
        Row::Proc { idx, .. } => Some(Sel::Proc(f.procs[idx].pid, f.procs[idx].create_time)),
        Row::Unattributed => None,
    }
}

/// Resolve marked rows against the current frame; rows that have gone are dropped.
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

/// The confirmation's list lines: `(text, called out, group heading)`. A combined plan lists every
/// PID under its group; others list targets with any foreign group in brackets.
fn kill_lines(plan: &KillPlan) -> Vec<(String, bool, bool)> {
    let mut out = Vec::new();
    if plan.grouped {
        let mut order: Vec<&str> = Vec::new();
        for t in plan.targets.iter().rev() {
            if !order.contains(&t.group.as_str()) {
                order.push(&t.group);
            }
        }
        for g in order {
            let foreign = plan
                .targets
                .iter()
                .any(|t| t.group == g && t.other_group.is_some());
            let head = if foreign {
                format!("{g}  (not marked)")
            } else {
                g.to_string()
            };
            out.push((head, foreign, true));
            for t in plan.targets.iter().rev().filter(|t| t.group == g) {
                out.push((
                    format!("  • {} · PID {}", t.label, t.pid),
                    t.other_group.is_some(),
                    false,
                ));
            }
        }
    } else {
        for t in plan.targets.iter().rev() {
            let line = match &t.other_group {
                Some(g) => format!("• {} · PID {}  [{g}]", t.label, t.pid),
                None => format!("• {} · PID {}", t.label, t.pid),
            };
            out.push((line, t.other_group.is_some(), false));
        }
    }
    out
}

/// What an alert jump says when it had to widen the view to show the alert's row.
fn reveal_message(switched_tab: bool, cleared_filter: bool) -> Option<&'static str> {
    match (switched_tab, cleared_filter) {
        (true, true) => Some("Cleared the filter and switched to All to show the alert"),
        (true, false) => Some("Switched to All to show the alert"),
        (false, true) => Some("Cleared the filter to show the alert"),
        (false, false) => None,
    }
}

fn short_kind(k: OwnerKind) -> &'static str {
    match k {
        OwnerKind::Agent => "AGENT",
        OwnerKind::Game => "GAME",
        OwnerKind::App => "APP",
        OwnerKind::Background => "BG",
        OwnerKind::System => {
            if cfg!(windows) {
                "WIN"
            } else {
                "SYS"
            }
        }
    }
}

fn short_agent(k: hogwatch_core::AgentKind) -> &'static str {
    match k {
        hogwatch_core::AgentKind::ClaudeCode => "CLAUDE",
        hogwatch_core::AgentKind::Antigravity => "AGY",
        hogwatch_core::AgentKind::Codex => "CODEX",
        hogwatch_core::AgentKind::MistralVibe => "VIBE",
        hogwatch_core::AgentKind::GeminiCli => "GEMINI",
        hogwatch_core::AgentKind::Cursor => "CURSOR",
        hogwatch_core::AgentKind::LocalModel => "LOCAL",
        hogwatch_core::AgentKind::OtherAi => "AI",
    }
}

fn draw_wrapped(c: &mut Canvas, r: Rect, text: &str, style: Style) {
    if r.w == 0 || r.h == 0 {
        return;
    }
    // Sanitize every character through the strict 1-cell filter so untrusted command lines with
    // CJK/emoji/combining/bidi overrides can never desync the diff buffer or spoof the drawer.
    let chars: Vec<char> = text
        .chars()
        .filter_map(canvas::sanitize_cell_char)
        .collect();
    let w = r.w as usize;
    for row in 0..r.h as usize {
        let start = row * w;
        if start >= chars.len() {
            break;
        }
        let end = (start + w).min(chars.len());
        let is_last = row + 1 == r.h as usize && end < chars.len();
        for (i, &ch) in chars[start..end].iter().enumerate() {
            let ch = if is_last && i + 1 == w { '…' } else { ch };
            c.set(r.x + i as u16, r.y + row as u16, ch, style);
        }
    }
}

/// Helper kept referenced so `agent_name` stays cleanly used.
#[allow(dead_code)]
fn _agent_label(k: hogwatch_core::AgentKind) -> &'static str {
    agent_name(k)
}

/// Footer key hints in display order, each with a priority: lower numbers stay longest as the
/// terminal narrows. Quit always stays; the page keys F7 to F9 come next.
const FOOTER_KEYS: [(&str, u8); 13] = [
    ("F2 Config", 5),
    ("F3 Displays", 6),
    ("F4 Setup", 4),
    ("F5 Agents", 2),
    ("F6 Specs", 2),
    ("F7 Room", 1),
    ("F8 I/O", 1),
    ("F9 Memory", 1),
    ("s Sensors", 3),
    ("/ Filter", 7),
    ("d Inspect", 7),
    ("? Help", 2),
    ("q Quit", 0),
];

/// The dashboard footer for a width: the most key hints that fit, in display order. Below the
/// width of the shortest set the shortest set is returned and the caller elides it.
fn footer_keys(w: u16) -> String {
    let line = |max: u8| {
        let shown: Vec<&str> = FOOTER_KEYS
            .iter()
            .filter(|(_, p)| *p <= max)
            .map(|(text, _)| *text)
            .collect();
        format!(" {}", shown.join("  "))
    };
    (0..=7u8)
        .rev()
        .map(line)
        .find(|l| l.chars().count() <= usize::from(w))
        .unwrap_or_else(|| line(0))
}

#[cfg(test)]
mod click_tests {
    use super::*;

    #[test]
    fn the_footer_keeps_f8_and_f9_and_fits_every_width() {
        let shortest = footer_keys(0);
        for w in 0..=200u16 {
            let keys = footer_keys(w);
            let n = keys.chars().count();
            assert!(n <= usize::from(w) || keys == shortest, "{w}: {keys}");
            assert!(keys.contains("q Quit"), "{w}: {keys}");
            if w >= 36 {
                assert!(
                    keys.contains("F8 I/O") && keys.contains("F9 Memory"),
                    "{w}: {keys}"
                );
            }
        }
        assert!(
            footer_keys(200).contains("d Inspect"),
            "a wide footer shows every key"
        );
        assert!(
            footer_keys(80).contains("s Sensors"),
            "80 columns keep the sensors key"
        );
    }

    #[test]
    fn io_and_memory_pages_exclude_each_other_and_memory_stops_io_work() {
        let (tx, _) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
            Layout::default(),
        );
        app.layout.set(Tile::Latency, true);
        app.hide_room();
        app.sensors.open = false;
        app.open_io();
        assert_eq!(
            app.io_demand(),
            (true, true),
            "the I/O page counts and probes"
        );
        app.show_memory();
        assert!(app.memory_open && !app.io.open, "F9 replaces the I/O page");
        assert_eq!(
            app.io_demand(),
            (false, false),
            "the Memory page covers the tiles, so no counters and no probes"
        );
        app.open_io();
        assert!(
            app.io.open && !app.memory_open,
            "F8 replaces the Memory page"
        );
    }

    #[test]
    fn every_tile_on_renders_cards_the_io_row_and_the_footer() {
        let (tx, _) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
            Layout::default(),
        );
        for tile in Tile::all() {
            app.layout.set(tile, true);
        }
        app.hide_room();
        app.sensors.open = false;
        let mut f = Frame {
            logical_cpus: 4,
            groups: vec![group(1), group(2)],
            ..Frame::default()
        };
        f.mem.phys_total = 32 << 30;
        f.gpu.available = true;
        f.gpu.vram_total = 8 << 30;
        f.memory = Some(Default::default());
        app.load_qa_frame(Arc::new(f));
        assert_eq!(
            app.layout.cards(app.frame.as_ref().unwrap()).count(),
            5,
            "CPU, Memory, GPU, VRAM and Paging"
        );
        for (w, h) in [(80, 24), (132, 40)] {
            let mut c = Canvas::new(w, h);
            app.render(&mut c);
            let text = c.to_plain_text();
            // Narrow terminals abbreviate tile titles (NET, DISK, LAT, PAGE for PAGING).
            let upper = text.to_uppercase();
            for want in ["NET", "DISK", "LAT", "PAG"] {
                assert!(upper.contains(want), "{w}x{h} lacks {want}:\n{text}");
            }
            for want in ["F8 I/O", "F9 Memory"] {
                assert!(text.contains(want), "{w}x{h} lacks {want}:\n{text}");
            }
        }
    }

    fn group(key: u64) -> Group {
        Group {
            key,
            kind: OwnerKind::App,
            agent: None,
            title: format!("Group {key}").into(),
            subtitle: "".into(),
            members: vec![],
            cpu: 1.0 / key as f32,
            cpu_avg_10m: 0.0,
            mem: key << 20,
            commit: 0,
            gpu: None,
            vram: 0,
            vram_unknown: true,
            spark: Arc::from([0.0_f32]),
            flags: vec![],
            worst: None,
        }
    }

    fn row_rect(app: &TuiApp, ri: usize) -> Rect {
        app.hits
            .iter()
            .find(|h| matches!(h.action, HitAction::Row(i) if i == ri))
            .map(|h| h.rect)
            .expect("row on screen")
    }

    fn click(app: &mut TuiApp, x: u16, y: u16, kind: MouseKind) {
        app.handle_event(Event::Mouse { x, y, kind });
        let mut c = Canvas::new(140, 40);
        app.render(&mut c);
    }

    #[test]
    fn a_click_selects_a_group_and_only_the_chevron_or_a_double_click_opens_it() {
        let (tx, _) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
            Layout::default(),
        );
        app.hide_room();
        app.sensors.open = false;
        app.load_qa_frame(Arc::new(Frame {
            logical_cpus: 4,
            groups: vec![group(1), group(2)],
            ..Frame::default()
        }));
        let mut c = Canvas::new(140, 40);
        app.render(&mut c);
        let r = row_rect(&app, 0);
        let Row::Group(g) = app.rows[0] else {
            panic!("first row is a group")
        };
        let key = app.frame.as_ref().unwrap().groups[g].key;

        // The top group may start open; every check is relative to where it started.
        let open = app.expanded.contains(&key);
        click(&mut app, r.x + 12, r.y, MouseKind::LeftClick);
        assert_eq!(app.selected, Some(Sel::Group(key)));
        assert_eq!(app.expanded.contains(&key), open, "a click only selects");

        click(&mut app, r.x + 12, r.y, MouseKind::DoubleClick);
        assert_eq!(app.expanded.contains(&key), !open, "a double-click toggles");

        let r = row_rect(&app, 0);
        click(&mut app, r.x + 1, r.y, MouseKind::LeftClick);
        assert_eq!(app.expanded.contains(&key), open, "the chevron toggles");
        // A console double-click arrives as a click followed by a double-click.
        click(&mut app, r.x + 1, r.y, MouseKind::LeftClick);
        click(&mut app, r.x + 1, r.y, MouseKind::DoubleClick);
        assert_eq!(
            app.expanded.contains(&key),
            !open,
            "a double-click on the chevron toggles once"
        );

        let r = row_rect(&app, 1);
        click(&mut app, r.x + 12, r.y, MouseKind::RightClick);
        assert!(
            app.kill.is_none(),
            "a right-click never opens an End confirmation"
        );
        assert!(app.detail_open);
        assert!(matches!(app.selected, Some(Sel::Group(k)) if k != key));

        let tab = app.tab;
        let other = app
            .hits
            .iter()
            .find(|h| matches!(h.action, HitAction::Tab(t) if t != tab))
            .map(|h| h.rect)
            .expect("a category tab on screen");
        click(&mut app, other.x, other.y, MouseKind::RightClick);
        assert_eq!(app.tab, tab, "a right-click on a tab does nothing");
    }

    // Odd PIDs never exist on Windows; no test here confirms an End either way.
    fn proc_(pid: u32, group: usize) -> Proc {
        Proc {
            pid,
            ppid: 0,
            create_time: 7,
            group,
            tree_parent: None,
            image: "tool".into(),
            label: format!("tool-{pid}").into(),
            exe: None,
            cmdline: None,
            role: hogwatch_core::Role::Plain,
            tool: hogwatch_core::ToolKind::Build,
            cpu: 1.0,
            cpu_avg_10m: 1.0,
            mem: 1 << 20,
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
        }
    }

    #[test]
    fn insert_marks_rows_for_one_combined_end_and_esc_clears_them() {
        let (tx, _) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
            Layout::default(),
        );
        app.hide_room();
        app.sensors.open = false;
        let mut g1 = group(1);
        g1.members = vec![0, 1];
        let mut g2 = group(2);
        g2.members = vec![2, 3];
        app.load_qa_frame(Arc::new(Frame {
            logical_cpus: 4,
            groups: vec![g1, g2],
            procs: vec![
                proc_(900_001, 0),
                proc_(900_003, 0),
                proc_(900_005, 1),
                proc_(900_007, 1),
            ],
            ..Frame::default()
        }));
        app.expanded.extend([1, 2]);
        app.expanded_gen += 1;
        let press = |app: &mut TuiApp, key, shift| {
            let mods = Modifiers {
                shift,
                ..Modifiers::default()
            };
            app.handle_event(Event::Key(key, mods));
            let mut c = Canvas::new(140, 40);
            app.render(&mut c);
            c.to_plain_text()
        };
        press(&mut app, Key::Home, false);
        assert_eq!(app.rows.len(), 6);
        // Mark the first process of each group: rows 1 and 4.
        press(&mut app, Key::Down, false);
        press(&mut app, Key::Insert, false);
        press(&mut app, Key::Down, false);
        press(&mut app, Key::Down, false);
        let screen = press(&mut app, Key::Insert, false);
        assert_eq!(app.marks.len(), 2);
        assert!(
            screen.contains(MARK) && screen.contains("2 marked"),
            "{screen}"
        );
        assert_eq!(app.selected_row_index(app.frame.as_ref().unwrap()), Some(5));

        press(&mut app, Key::Delete, false);
        if cfg!(windows) {
            let plan = app.kill.as_ref().expect("one combined plan");
            assert!(plan.grouped);
            assert_eq!(plan.title, "End 2 processes in 2 groups?");
            let mut pids: Vec<u32> = plan.targets.iter().map(|t| t.pid).collect();
            pids.sort_unstable();
            assert_eq!(pids, vec![900_001, 900_005]);
            let screen = press(&mut app, Key::End, false);
            assert!(
                screen.contains("Group 1") && screen.contains("PID 900005"),
                "{screen}"
            );
            press(&mut app, Key::Char('n'), false);
        }
        assert!(app.kill.is_none());
        assert_eq!(app.marks.len(), 2, "cancelling keeps the marks");

        // Insert on a marked row unmarks it; Esc clears the rest before anything else.
        press(&mut app, Key::Home, false);
        press(&mut app, Key::Down, false);
        press(&mut app, Key::Insert, false);
        assert_eq!(app.marks.len(), 1);
        press(&mut app, Key::Esc, false);
        assert!(app.marks.is_empty());
        assert!(
            app.selected.is_some(),
            "Esc cleared the marks, not the selection"
        );
    }

    /// Two groups of two processes on the default dashboard.
    fn dashboard() -> TuiApp {
        let (tx, _) = mpsc::channel();
        let mut app = TuiApp::new(
            Arc::new(Mutex::new(None)),
            tx,
            &Settings::default(),
            ThemeRegistry::load(),
            Layout::default(),
        );
        app.hide_room();
        app.sensors.open = false;
        let groups = [1, 2].map(|key| Group {
            members: vec![key as usize * 2 - 2, key as usize * 2 - 1],
            ..group(key)
        });
        app.load_qa_frame(Arc::new(Frame {
            logical_cpus: 4,
            groups: groups.into(),
            procs: (0..4)
                .map(|i| proc_(900_001 + i * 2, i as usize / 2))
                .collect(),
            ..Frame::default()
        }));
        app
    }

    fn draw(app: &mut TuiApp, w: u16, h: u16) -> String {
        let mut c = Canvas::new(w, h);
        app.render(&mut c);
        c.to_plain_text()
    }

    #[test]
    fn the_io_page_keeps_keys_and_the_wheel_from_the_process_table() {
        let mut app = dashboard();
        app.selected = Some(Sel::Proc(900_001, 7));
        draw(&mut app, 140, 40);

        // A click on the I/O line leaves the filter, or it would keep taking the page's keys.
        app.filter_focus = true;
        let io = app
            .hits
            .iter()
            .find(|h| matches!(h.action, HitAction::Io))
            .map(|h| h.rect)
            .expect("the I/O line is on screen");
        click(&mut app, io.x, io.y, MouseKind::LeftClick);
        assert!(app.io.open && !app.filter_focus);

        // Too few rows on screen, so a wheel that reached the table would scroll it.
        app.table_visible = 1;
        app.handle_event(Event::Mouse {
            x: 5,
            y: 5,
            kind: MouseKind::WheelDown,
        });
        assert_eq!(app.scroll, 0);
        let detail = app.detail_open;
        for key in [
            Key::Delete,
            Key::Char('x'),
            Key::Char('X'),
            Key::Char('K'),
            Key::Char('F'),
            Key::Insert,
            Key::Char('?'),
            Key::F(1),
            Key::Char('/'),
            Key::Down,
            Key::Char('d'),
        ] {
            app.handle_event(Event::Key(key, Modifiers::default()));
            assert!(app.io.open, "{key:?} left the page");
            assert!(app.kill.is_none(), "{key:?} planned an End");
            assert!(!app.help_open && !app.filter_focus, "{key:?}");
            assert!(app.marks.is_empty() && app.detail_open == detail, "{key:?}");
            assert_eq!(app.selected, Some(Sel::Proc(900_001, 7)), "{key:?}");
        }
    }

    #[test]
    fn y_ends_only_from_a_dialog_that_has_been_on_screen() {
        let mut app = dashboard();
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let y = |app: &mut TuiApp, at| app.key_at(Key::Char('y'), Modifiers::default(), at);
        let plan = kill_plan_proc(app.frame.as_ref().unwrap(), 0, false);
        app.kill = Some(plan);

        y(&mut app, ms(0));
        assert!(app.kill.is_some(), "the dialog was never drawn");

        // Pasted text: the dialog is drawn between keys, but no key waits for it.
        for at in [1000, 1010, 1020] {
            draw(&mut app, 140, 40);
            app.shown(ms(at));
            y(&mut app, ms(at + 5));
            assert!(app.kill.is_some(), "a pasted y at {at} ms");
        }

        // Too small to draw the dialog, however long it stays that way.
        assert!(!draw(&mut app, 39, 12).contains("End now"));
        app.shown(ms(2000));
        y(&mut app, ms(9000));
        assert!(app.kill.is_some(), "the dialog is hidden");

        // Redraws while it stays on screen do not restart the wait. Any key does.
        assert!(draw(&mut app, 140, 40).contains("End now"));
        app.shown(ms(10_000));
        draw(&mut app, 140, 40);
        app.shown(ms(10_190));
        assert!(!app.answerable(ms(10_199)) && app.answerable(ms(10_200)));
        app.key_at(Key::Down, Modifiers::default(), ms(10_300));
        y(&mut app, ms(10_301));
        assert!(app.kill.is_some());

        // An empty plan, so that accepting it ends nothing.
        app.kill.as_mut().unwrap().targets.clear();
        for (at, repeat, ctrl) in [(11_000, true, false), (12_000, false, true)] {
            draw(&mut app, 140, 40);
            app.shown(ms(at));
            let mods = Modifiers {
                ctrl,
                shift: false,
                repeat,
            };
            app.key_at(Key::Char('y'), mods, ms(at + 900));
            assert!(app.kill.is_some(), "held: {repeat}, Ctrl: {ctrl}");
        }
        draw(&mut app, 140, 40);
        app.shown(ms(13_000));
        y(&mut app, ms(13_200));
        assert!(app.kill.is_none());
    }

    #[test]
    fn the_wait_starts_when_a_frame_with_the_dialog_reaches_the_terminal() {
        let mut app = dashboard();
        let mut canvas = Canvas::new(140, 40);
        app.present(&mut canvas, |_| Ok::<_, ()>(())).unwrap();
        assert!(app.asked_since.is_none(), "nothing was asked");
        app.kill = Some(kill_plan_proc(app.frame.as_ref().unwrap(), 0, false));
        app.present(&mut canvas, |_| Err(())).unwrap_err();
        assert!(app.asked_since.is_none(), "the frame never arrived");
        let mut sent = String::new();
        app.present(&mut canvas, |text| {
            sent.push_str(text);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert!(!sent.is_empty() && app.asked_since.is_some());
    }

    #[test]
    fn an_answered_or_cancelled_dialog_does_not_leave_the_wait_behind() {
        let mut app = dashboard();
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let plan = kill_plan_proc(app.frame.as_ref().unwrap(), 0, false);
        app.kill = Some(plan.clone());
        draw(&mut app, 140, 40);
        app.shown(ms(0));
        app.key_at(Key::Char('n'), Modifiers::default(), ms(500));
        assert!(app.kill.is_none());
        draw(&mut app, 140, 40);
        app.shown(ms(510));
        app.kill = Some(plan);
        assert!(!app.answerable(ms(9000)), "a new dialog waits for its own");
    }
}
