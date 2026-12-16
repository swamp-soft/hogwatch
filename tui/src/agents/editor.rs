//! Local task form. IDs and numeric fields are ASCII, so cursor offsets are
//! byte boundaries and map directly to the single-column terminal cells.
use super::{
    Action, Canvas, Demand, Hit, Key, Modifiers, PROFILES, Rect, Style, Theme, queue, render,
};
use hogwatch_engine::queue::Job;

const LABELS: [&str; 5] = ["Task ID", "CPU cores", "RAM MiB", "VRAM MiB", "GPU %"];

#[derive(Debug)]
pub(super) struct Form {
    original: Option<(String, u64)>,
    fields: [String; 5],
    field: usize,
    cursor: usize,
    selected: bool,
    pub(super) error: Option<String>,
}

impl Form {
    pub(super) fn new(original: Option<&Job>, cost: Demand) -> Self {
        let mut f = Self {
            original: original.map(|j| (j.task.clone(), j.id)),
            fields: [
                original.map(|j| j.task.clone()).unwrap_or_default(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ],
            field: 0,
            cursor: 0,
            selected: false,
            error: None,
        };
        f.set_cost(cost);
        f.select(0);
        f
    }

    fn set_cost(&mut self, d: Demand) {
        self.fields[1] = render::cpu(d.millicores.into());
        self.fields[2] = d.memory_mib.to_string();
        self.fields[3] = d.vram_mib.to_string();
        self.fields[4] = d.gpu_pct.to_string();
    }

    pub(super) fn select(&mut self, i: usize) {
        self.field = i;
        self.cursor = self.fields[i].len();
        self.selected = self.cursor > 0;
        self.error = None;
    }

    fn cost(&self) -> Result<Demand, &'static str> {
        Demand::from_fields(
            &self.fields[1],
            &self.fields[2],
            &self.fields[3],
            &self.fields[4],
        )
    }

    fn change(&self) -> Result<Action, &'static str> {
        let name = &self.fields[0];
        if !queue::valid_id(name) {
            return Err("Start ID with a letter or digit");
        }
        let demand = self.cost()?;
        Ok(if let Some((task, id)) = &self.original {
            Action::Edit {
                task: task.clone(),
                id: Some(*id),
                name: Some(name.clone()),
                cost: demand.into(),
            }
        } else {
            Action::Add {
                task: name.clone(),
                demand,
            }
        })
    }

    pub(super) fn input(&mut self, key: Key, mods: Modifiers) -> Option<Action> {
        self.error = None;
        let i = self.field;
        let value = &mut self.fields[i];
        match key {
            Key::Enter => match self.change() {
                Ok(action) => return Some(action),
                Err(reason) => self.error = Some(reason.into()),
            },
            Key::Tab | Key::Down => self.select((i + 1) % LABELS.len()),
            Key::BackTab | Key::Up => self.select((i + LABELS.len() - 1) % LABELS.len()),
            Key::Char('a') if mods.ctrl => self.select(i),
            Key::Char(_) if mods.ctrl => {}
            Key::Char('[' | ']') => {
                let cost = self.cost().ok();
                let index = PROFILES.iter().position(|(_, d)| Some(*d) == cost);
                let n = PROFILES.len();
                let next = if key == Key::Char(']') {
                    (index.unwrap_or(n - 1) + 1) % n
                } else {
                    (index.unwrap_or(0) + n - 1) % n
                };
                self.set_cost(PROFILES[next].1);
                self.select(i);
            }
            Key::Left | Key::Right | Key::Home | Key::End => {
                self.cursor = match key {
                    Key::Left => self.cursor.saturating_sub(1),
                    Key::Right => (self.cursor + 1).min(value.len()),
                    Key::Home => 0,
                    _ => value.len(),
                };
                self.selected = false;
            }
            Key::Backspace | Key::Delete => {
                if self.selected {
                    value.clear();
                    self.cursor = 0;
                } else if key == Key::Backspace && self.cursor > 0 {
                    self.cursor -= 1;
                    value.remove(self.cursor);
                } else if key == Key::Delete && self.cursor < value.len() {
                    value.remove(self.cursor);
                }
                self.selected = false;
            }
            Key::Char(ch) => {
                let allowed = if i == 0 {
                    ch.is_ascii_alphanumeric() || "._-".contains(ch)
                } else {
                    ch.is_ascii_digit() || (i == 1 && ch == '.')
                };
                let limit = if i == 0 { 48 } else { 8 };
                if !allowed {
                    self.error = Some(
                        if i == 0 {
                            "Use letters, digits or . _ -"
                        } else {
                            "Enter a number"
                        }
                        .into(),
                    );
                } else if !self.selected && value.len() >= limit {
                    self.error = Some(format!("Limit of {limit} characters"));
                } else {
                    if self.selected {
                        value.clear();
                        self.cursor = 0;
                    }
                    value.insert(self.cursor, ch);
                    self.cursor += 1;
                    self.selected = false;
                }
            }
            _ => {}
        }
        None
    }

    pub(super) fn draw(
        &self,
        c: &mut Canvas,
        r: Rect,
        t: &Theme,
        hits: &mut Vec<(Rect, Hit)>,
        pending: bool,
    ) {
        let w = (r.w - 2).min(76);
        let h = r.h.min(19);
        let x = r.x + (r.w - w) / 2;
        let y = r.y + (r.h - h) / 2;
        let wide = w >= 66;
        let roomy = h >= 17;
        let title = if self.original.is_some() {
            "Edit task"
        } else {
            "Add task"
        };
        let normal = Style::new(t.text, t.panel);
        let dim = Style::new(t.text2, t.panel);
        let accent = Style::new(t.cpu, t.card_hi).bold();
        c.fill_rect(Rect::new(x, y, w, h), ' ', normal);
        c.fill_rect(Rect::new(x, y, w, 1), ' ', accent);
        c.text_elided(x + 1, y, w - 2, title, accent);
        let cost = self.cost().ok();
        let preset = PROFILES
            .iter()
            .find(|(_, v)| Some(*v) == cost)
            .map_or("Custom", |p| p.0);
        c.text_right(x + w - 1, y, 18, preset, accent);
        if roomy {
            let intro = if self.original.is_some() {
                "Edit this waiting task in place."
            } else {
                "Only queue an ID. No commands."
            };
            c.text_elided(x + 1, y + 1, w - 2, intro, dim);
        }
        let first = y + if roomy { 3 } else { 2 };
        let step = if roomy { 2 } else { 1 };
        for (i, label) in LABELS.iter().enumerate() {
            let line = first + (i as u16) * step;
            let active = i == self.field;
            let style = if active {
                Style::new(t.cpu, t.row_sel).bold()
            } else {
                Style::new(t.text, t.card)
            };
            let rect = Rect::new(x + 1, line, w - 2, 1);
            hits.push((rect, Hit::Field(i)));
            c.fill_rect(rect, ' ', style);
            c.text_elided(x + 2, line, 10, label, style);
            let mut field = self.fields[i].clone();
            let width = w - 16;
            if active {
                field.insert(self.cursor, if self.selected { '▏' } else { '_' });
                let offset = (self.cursor + 1).saturating_sub(usize::from(width));
                field.drain(..offset);
            }
            let input = if active && self.selected {
                Style::new(t.bg, t.cpu).bold()
            } else {
                style
            };
            c.text_elided(x + 13, line, width, &field, input);
        }
        let bottom = y + h;
        let tip = match self.field {
            0 if wide => "1-48 characters. Start with a letter or digit. Use . _ - inside.",
            0 => "1-48 characters. Letters, 0-9, . _ -",
            1 => "0.001 to 1024 logical cores",
            2 => "1 to 16777216 MiB of RAM",
            3 => "Set to 0 to skip the VRAM check",
            _ => "0-100% of GPU. 0 skips usage.",
        };
        c.text_elided(x + 1, bottom - 5, w - 2, tip, dim);
        let (feedback, style) = if pending {
            ("Saving…", accent)
        } else if let Some(reason) = &self.error {
            (reason.as_str(), Style::new(t.warn, t.panel).bold())
        } else if self.selected {
            ("Type to replace or ← → to edit", normal)
        } else {
            ("Tab Next field    ← → Cursor", dim)
        };
        c.text_elided(x + 1, bottom - 4, w - 2, feedback, style);
        if roomy {
            c.text_elided(
                x + 1,
                bottom - 3,
                w - 2,
                "↑↓ Fields   Ctrl+A Select   [ ] Cost",
                dim,
            );
        }
        let save = if self.original.is_some() {
            "Enter Save"
        } else {
            "Enter Queue task"
        };
        render::buttons(
            c,
            hits,
            x + 1,
            bottom - 2,
            accent,
            &[(save, Key::Enter), ("Esc Cancel", Key::Esc)],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_keeps_the_original_row_version_and_validates_the_new_budget() {
        let job = Job {
            task: "job-a".into(),
            id: 9,
            demand: Demand::default(),
            lease: None,
        };
        let mut form = Form::new(Some(&job), job.demand);
        let mods = Modifiers::default();
        for key in [
            Key::Left,
            Key::Delete,
            Key::Char('b'),
            Key::Tab,
            Key::Char('0'),
            Key::Enter,
        ] {
            assert!(form.input(key, mods).is_none());
        }
        assert!(form.error.is_some());
        form.input(Key::Char('.'), mods);
        form.input(Key::Char('5'), mods);
        let Some(Action::Edit {
            task,
            id,
            name,
            cost,
        }) = form.input(Key::Enter, mods)
        else {
            panic!("expected an edit");
        };
        assert_eq!((task, id), (job.task, Some(job.id)));
        assert_eq!(name.as_deref(), Some("job-b"));
        assert_eq!(
            cost,
            Demand {
                millicores: 500,
                ..job.demand
            }
            .into()
        );
    }

    #[test]
    fn invalid_keys_do_not_replace_a_selected_field() {
        let mut form = Form::new(None, Demand::default());
        let mods = Modifiers::default();
        form.input(Key::Char('a'), mods);
        form.input(Key::Char('a'), Modifiers { ctrl: true, ..mods });
        form.input(Key::Char('界'), mods);
        assert!(form.error.is_some());
        assert_eq!(form.fields[0], "a");
        form.input(Key::Char('b'), mods);
        assert_eq!(form.fields[0], "b");
        form.input(Key::BackTab, mods);
        assert_eq!(form.field, 4);
        form.input(Key::Delete, mods);
        assert!(form.input(Key::Enter, mods).is_none());
        assert!(form.error.is_some());
    }
}
