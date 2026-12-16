//! Live coordination, isolated from the process tree's input and selections.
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
        },
    ),
    (
        "Standard",
        Demand {
            millicores: 1000,
            memory_mib: 1024,
            vram_mib: 0,
        },
    ),
    (
        "Build",
        Demand {
            millicores: 2000,
            memory_mib: 4096,
            vram_mib: 0,
        },
    ),
    (
        "Large",
        Demand {
            millicores: 4000,
            memory_mib: 8192,
            vram_mib: 0,
        },
    ),
    (
        "GPU",
        Demand {
            millicores: 1000,
            memory_mib: 2048,
            vram_mib: 2048,
        },
    ),
];

#[derive(Debug)]
enum Draft {
    Add(String),
    Cancel { task: String, id: u64 },
}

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
    pending: Option<Receiver<String>>,
    message: Option<(String, Instant)>,
}

impl Screen {
    pub(super) fn cancel_confirmation(&mut self) {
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
                Err(mpsc::TryRecvError::Disconnected) => Some("Queue worker stopped".into()),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(msg) = result {
                self.pending = None;
                self.note(msg);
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
        let success = if matches!(action, Action::Add { .. }) {
            "Queued"
        } else {
            "Canceled"
        };
        let job = std::thread::Builder::new()
            .name("queue-edit".into())
            .spawn(move || {
                let answer = match Store::local().and_then(|store| store.change(action, None)) {
                    Ok(Ok(j)) => format!("{success}   {}", j.task),
                    Ok(Err(reason)) => format!("Unchanged   {}", reason.reason().replace('_', " ")),
                    Err(_) => "Queue write failed. Check storage and permissions.".into(),
                };
                let _ = tx.send(answer);
            });
        if job.is_ok() {
            self.pending = Some(rx);
        } else {
            self.note("Queue worker unavailable");
        }
    }

    fn edit_key(&mut self, key: Key) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        if matches!(key, Key::Esc | Key::F(5)) {
            self.draft = None;
            return;
        }
        match draft {
            Draft::Add(name) => match key {
                Key::Char(ch)
                    if name.len() < 48
                        && (ch.is_ascii_alphanumeric()
                            || (!name.is_empty() && "._-".contains(ch))) =>
                {
                    name.push(ch)
                }
                Key::Backspace => {
                    name.pop();
                }
                Key::Enter if queue::valid_id(name) => {
                    let task = name.clone();
                    self.draft = None;
                    self.submit(Action::Add {
                        task,
                        demand: PROFILES[self.profile].1,
                    });
                }
                _ => {}
            },
            Draft::Cancel { task, id } => match key {
                Key::Char('y' | 'Y') => {
                    let action = Action::Cancel {
                        task: task.clone(),
                        id: Some(*id),
                    };
                    self.draft = None;
                    self.submit(action);
                }
                Key::Char('n' | 'N') => self.draft = None,
                _ => {}
            },
        }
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

    pub(super) fn agent_key(&mut self, key: Key) {
        let Some(view) = &mut self.agents else {
            return;
        };
        if view.draft.is_some() {
            view.edit_key(key);
            return;
        }
        if view.pending.is_some() {
            return;
        }
        match key {
            Key::Esc | Key::F(5) => self.agents = None,
            Key::Char('q' | 'Q') => self.quit = true,
            Key::F(4) => self.setup.open(),
            Key::Char(' ') => self.toggle_pause(),
            Key::Char('p') => self.cycle_theme(),
            Key::Tab | Key::BackTab | Key::Left | Key::Right => view.task_focus = !view.task_focus,
            Key::Char('m' | 'c') => {
                view.by_memory = key == Key::Char('m');
                view.agent = 0;
                view.anchor = None;
                view.remember_selection = false;
            }
            Key::Char('[' | ']') => {
                let dir = if key == Key::Char(']') {
                    1
                } else {
                    PROFILES.len() - 1
                };
                view.profile = (view.profile + dir) % PROFILES.len();
            }
            Key::Char('a' | 'd') if self.paused => view.note("Resume before editing the queue"),
            Key::Char('a') if view.data.is_some() => {
                view.task_focus = true;
                view.draft = Some(Draft::Add(String::new()));
            }
            Key::Char('d') if view.task_focus => {
                if let Some(job) = view
                    .data
                    .as_ref()
                    .and_then(|s| s.queue.jobs().get(view.index()))
                {
                    if job.lease.is_none() {
                        view.draft = Some(Draft::Cancel {
                            task: job.task.clone(),
                            id: job.id,
                        });
                    } else {
                        view.note("Claimed task. The worker can finish or release it.");
                    }
                }
            }
            _ => view.move_cursor(key),
        }
    }

    pub(super) fn agent_mouse(&mut self, kind: MouseKind) {
        if let Some(view) = &mut self.agents
            && view.draft.is_none()
        {
            match kind {
                MouseKind::WheelUp => view.move_cursor(Key::Up),
                MouseKind::WheelDown => view.move_cursor(Key::Down),
                _ => {}
            }
        }
    }
}
