//! Live coordination, isolated from the process tree's input and selections.
#[path = "agents/editor.rs"]
mod editor;
use crate::term::Modifiers;
use editor::Form;
#[path = "agents/render.rs"]
mod render;
#[cfg(test)]
#[path = "agents/tests.rs"]
mod tests;
use super::{Canvas, Frame, Key, MouseKind, Rect, Style, Theme, TuiApp};
use hogwatch_engine::queue::{self, Action, Capacity, Demand, Snapshot, Store};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const PROFILES: [(&str, Demand); 5] = [
    (
        "Light",
        Demand {
            millicores: 250,
            memory_mib: 256,
            vram_mib: 0,
            gpu_pct: 0,
        },
    ),
    (
        "Standard",
        Demand {
            millicores: 1000,
            memory_mib: 1024,
            vram_mib: 0,
            gpu_pct: 0,
        },
    ),
    (
        "Build",
        Demand {
            millicores: 2000,
            memory_mib: 4096,
            vram_mib: 0,
            gpu_pct: 0,
        },
    ),
    (
        "Large",
        Demand {
            millicores: 4000,
            memory_mib: 8192,
            vram_mib: 0,
            gpu_pct: 0,
        },
    ),
    (
        "GPU",
        Demand {
            millicores: 1000,
            memory_mib: 2048,
            vram_mib: 2048,
            gpu_pct: 20,
        },
    ),
];

#[derive(Debug)]
enum Draft {
    Form(Form),
    Cancel { task: String, id: u64 },
}

#[derive(Debug, Clone, Copy)]
enum Hit {
    Task(u64),
    Agent(usize),
    Press(Key),
    Field(usize),
}

type Outcome = Result<(String, Option<u64>), String>;

#[derive(Debug)]
pub(super) struct Screen {
    data: Option<Snapshot>,
    last: Instant,
    task_focus: bool,
    task: Option<u64>,
    agent: usize,
    anchor: Option<u64>,
    remember_selection: bool,
    by_memory: bool,
    profile: usize,
    draft: Option<Draft>,
    pending: Option<Receiver<Outcome>>,
    hits: Vec<(Rect, Hit)>,
    message: Option<(String, Instant)>,
}

impl Screen {
    pub(super) fn confirming(&self) -> bool {
        self.pending.is_none() && matches!(self.draft, Some(Draft::Cancel { .. }))
    }

    pub(super) fn cancel_confirmation(&mut self) {
        self.hits.clear();
        if matches!(self.draft, Some(Draft::Cancel { .. })) {
            self.draft = None;
        }
    }

    fn new() -> Self {
        let mut view = Self {
            data: None,
            last: Instant::now(),
            task_focus: false,
            task: None,
            agent: 0,
            anchor: None,
            remember_selection: false,
            by_memory: false,
            profile: 1,
            draft: None,
            pending: None,
            hits: Vec::new(),
            message: None,
        };
        view.refresh();
        view
    }

    fn note(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), Instant::now()));
    }

    fn index(&self) -> usize {
        self.data
            .as_ref()
            .and_then(|s| s.queue.jobs().iter().position(|j| Some(j.id) == self.task))
            .unwrap_or(0)
    }

    fn refresh(&mut self) {
        self.data = Store::local().and_then(|s| s.snapshot()).ok();
        self.task = self
            .data
            .as_ref()
            .and_then(|s| s.queue.jobs().get(self.index()))
            .map(|j| j.id);
        self.last = Instant::now();
    }

    pub(super) fn tick(&mut self, paused: bool) -> bool {
        let mut dirty = false;
        if let Some(rx) = &self.pending {
            let result = match rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("Queue worker stopped".into())),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(msg) = result {
                self.pending = None;
                match msg {
                    Ok((text, selected)) => {
                        self.draft = None;
                        self.task = selected;
                        self.note(text);
                    }
                    Err(text) => {
                        if let Some(Draft::Form(form)) = &mut self.draft {
                            form.error = Some(text);
                        } else {
                            self.draft = None;
                            self.note(text);
                        }
                    }
                }
                self.refresh();
                dirty = true;
            }
        }
        if self
            .message
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(5))
        {
            self.message = None;
            dirty = true;
        }
        if !paused && self.last.elapsed() >= Duration::from_secs(1) {
            self.refresh();
            dirty = true;
        }
        dirty
    }

    fn submit(&mut self, action: Action) {
        let (tx, rx) = mpsc::sync_channel(1);
        let (success, keep) = match action {
            Action::Add { .. } => ("Queued", true),
            Action::Edit { .. } => ("Saved", true),
            Action::Cancel { .. } => ("Deleted", false),
            _ => return,
        };
        let job = std::thread::Builder::new()
            .name("queue-edit".into())
            .spawn(move || {
                let answer = match Store::local().and_then(|store| store.change(action, None)) {
                    Ok(Ok(j)) => Ok((format!("{success}   {}", j.task), keep.then_some(j.id))),
                    Ok(Err(queue::Rejection::Duplicate)) => Err("Task ID already in use".into()),
                    Ok(Err(queue::Rejection::Conflict | queue::Rejection::Missing)) => {
                        Err("Task changed. Reopen it to retry.".into())
                    }
                    Ok(Err(reason)) => {
                        Err(format!("Unchanged   {}", reason.reason().replace('_', " ")))
                    }
                    Err(_) => Err("Queue write failed. Check permissions.".into()),
                };
                let _ = tx.send(answer);
            });
        if job.is_ok() {
            self.pending = Some(rx);
        } else if let Some(Draft::Form(form)) = &mut self.draft {
            form.error = Some("Queue worker unavailable".into());
        } else {
            self.draft = None;
            self.note("Queue worker unavailable");
        }
    }

    fn edit_key(&mut self, key: Key, mods: Modifiers) {
        if matches!(key, Key::Esc | Key::F(5)) {
            self.draft = None;
            return;
        }
        match &mut self.draft {
            Some(Draft::Form(form)) => {
                if let Some(action) = form.input(key, mods) {
                    self.submit(action);
                }
            }
            Some(Draft::Cancel { task, id }) => match key {
                Key::Char('y' | 'Y') => {
                    let action = Action::Cancel {
                        task: task.clone(),
                        id: Some(*id),
                    };
                    self.submit(action);
                }
                Key::Char('n' | 'N') => self.draft = None,
                _ => {}
            },
            None => {}
        }
    }

    fn change_selected(&mut self, delete: bool) {
        let Some(snapshot) = &self.data else {
            self.note("Queue unavailable. Check permissions.");
            return;
        };
        let jobs = snapshot.queue.jobs();
        // Never infer a destructive selection from another pane.
        if !self.task_focus && jobs.len() > 1 {
            self.task_focus = true;
            self.note("Select a task, then Enter or Delete");
            return;
        }
        let Some(job) = jobs.get(self.index()) else {
            self.note("No tasks. Press a to add one.");
            return;
        };
        self.task_focus = true;
        if job.lease.is_some() {
            self.note("Claimed. The worker must release it.");
            return;
        }
        self.message = None;
        self.draft = Some(if delete {
            Draft::Cancel {
                task: job.task.clone(),
                id: job.id,
            }
        } else {
            Draft::Form(Form::new(Some(job), job.demand))
        });
    }

    fn move_cursor(&mut self, key: Key) {
        let next = |i: usize| match key {
            Key::Up | Key::Char('k') => i.saturating_sub(1),
            Key::Down | Key::Char('j') => i.saturating_add(1),
            Key::PageUp => i.saturating_sub(5),
            Key::PageDown => i.saturating_add(5),
            Key::Home => 0,
            Key::End => usize::MAX,
            _ => i,
        };
        if self.task_focus {
            if let Some(s) = &self.data {
                let jobs = s.queue.jobs();
                let index = next(self.index()).min(jobs.len().saturating_sub(1));
                self.task = jobs.get(index).map(|j| j.id);
            }
        } else {
            let index = next(self.agent);
            if index != self.agent || key == Key::Home {
                self.agent = index;
                self.anchor = None;
                self.remember_selection = key != Key::Home;
            }
        }
    }
}

impl TuiApp {
    pub fn show_agents(&mut self) {
        self.agents = Some(Screen::new());
    }

    pub(super) fn agent_key(&mut self, key: Key, mods: Modifiers) {
        let Some(view) = &mut self.agents else {
            return;
        };
        if view.pending.is_some() {
            return;
        }
        if view.draft.is_some() {
            view.edit_key(key, mods);
            return;
        }
        match key {
            Key::Esc | Key::F(5) => self.agents = None,
            Key::Char('q' | 'Q') => self.quit = true,
            Key::F(4) => self.setup.open(),
            Key::F(6) => self.show_specs(hogwatch_engine::hardware::Page::Overview),
            Key::F(7) => self.show_room(),
            Key::Char(' ') => self.toggle_pause(),
            Key::Char('p') => self.cycle_theme(),
            Key::Tab | Key::BackTab | Key::Left | Key::Right => view.task_focus = !view.task_focus,
            Key::Char('m' | 'c') => {
                view.by_memory = key == Key::Char('m');
                view.agent = 0;
                view.anchor = None;
                view.remember_selection = false;
            }
            Key::Char('g') => {
                view.profile = if view.profile == PROFILES.len() - 1 {
                    1
                } else {
                    PROFILES.len() - 1
                }
            }
            Key::Char('[' | ']') => {
                let dir = if key == Key::Char(']') {
                    1
                } else {
                    PROFILES.len() - 1
                };
                view.profile = (view.profile + dir) % PROFILES.len();
            }
            Key::Char('a' | 'd' | 'e') | Key::Enter | Key::F(2) | Key::Delete if self.paused => {
                view.note("Resume before editing the queue")
            }
            Key::Char('a') if view.data.is_some() => {
                view.task_focus = true;
                view.message = None;
                view.draft = Some(Draft::Form(Form::new(None, PROFILES[view.profile].1)));
            }
            Key::Char('a') => view.note("Queue unavailable. Check permissions."),
            Key::Char('e') | Key::F(2) | Key::Enter => view.change_selected(false),
            Key::Char('d') | Key::Delete => view.change_selected(true),
            _ => view.move_cursor(key),
        }
    }

    pub(super) fn agent_mouse(&mut self, x: u16, y: u16, kind: MouseKind) {
        let Some(view) = &mut self.agents else { return };
        if view.pending.is_some() {
            return;
        }
        let hit = view
            .hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(x, y))
            .map(|(_, h)| *h);
        match kind {
            MouseKind::WheelUp | MouseKind::WheelDown if view.draft.is_none() => {
                if matches!(hit, Some(Hit::Task(_))) {
                    view.task_focus = true;
                }
                if matches!(hit, Some(Hit::Agent(_))) {
                    view.task_focus = false;
                }
                view.move_cursor(if kind == MouseKind::WheelUp {
                    Key::Up
                } else {
                    Key::Down
                });
            }
            MouseKind::LeftClick | MouseKind::DoubleClick => match hit {
                Some(Hit::Field(i)) => {
                    if let Some(Draft::Form(f)) = &mut view.draft {
                        f.select(i);
                    }
                }
                Some(Hit::Task(id)) => {
                    if view
                        .data
                        .as_ref()
                        .is_some_and(|s| s.queue.jobs().iter().any(|j| j.id == id))
                    {
                        view.task = Some(id);
                        view.task_focus = true;
                        view.message = None;
                        if kind == MouseKind::DoubleClick {
                            self.agent_key(Key::Enter, Modifiers::default());
                        }
                    }
                }
                Some(Hit::Agent(i)) => {
                    view.task_focus = false;
                    view.agent = i;
                    view.anchor = None;
                    view.remember_selection = true;
                }
                Some(Hit::Press(key)) if kind == MouseKind::LeftClick => {
                    self.agent_key(key, Modifiers::default())
                }
                _ => {}
            },
            _ => {}
        }
    }
}
