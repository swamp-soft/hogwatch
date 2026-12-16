use super::*;
use hogwatch_core::{OwnerKind, ToolKind};
use hogwatch_engine::queue::Estimate;
use hogwatch_engine::{
    fmt,
    model::Group,
    sampler::agent_name,
    sensors::{Group as Sensor, Monitor},
};

fn metric(v: Option<u64>, unit: &str) -> String {
    v.map_or_else(|| "n/a".to_string(), |n| format!("{n} {unit}"))
}

pub(super) fn cpu(milli: u64) -> String {
    format!("{:.3}", milli as f64 / 1000.)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn fit(d: Demand) -> String {
    fn size(mib: u32) -> String {
        if mib.is_multiple_of(1024) {
            format!("{} GiB", mib / 1024)
        } else {
            format!("{mib} MiB")
        }
    }
    let mut s = format!("{}c  {}", cpu(u64::from(d.millicores)), size(d.memory_mib));
    if d.gpu_pct > 0 {
        s.push_str(&format!("  {}% GPU", d.gpu_pct));
    }
    if d.vram_mib > 0 {
        s.push_str(&format!(" + {} VRAM", size(d.vram_mib)));
    }
    s
}

fn resource(e: Estimate) -> &'static str {
    match e.limiting {
        "cpu" => "CPU",
        "memory" => "RAM",
        "gpu" => "GPU",
        _ => "VRAM",
    }
}

fn range_label(start: usize, visible: usize, len: usize) -> String {
    if len > visible {
        format!("{}–{} / {len}", start + 1, (start + visible).min(len))
    } else {
        len.to_string()
    }
}

fn estimate_label(e: Estimate) -> String {
    let resource = resource(e);
    match e.slots {
        None => format!("Unknown · {resource} unavailable"),
        Some(0) => format!("0 slots · {resource} busy"),
        Some(n) => format!(
            "{n} slot{} · {resource} limit",
            if n == 1 { "" } else { "s" }
        ),
    }
}

impl Screen {
    pub(in crate::app) fn draw(
        &mut self,
        c: &mut Canvas,
        r: Rect,
        t: &Theme,
        f: &Frame,
        monitor: &Monitor,
        paused: bool,
    ) {
        self.hits.clear();
        if let Some(Draft::Form(form)) = &self.draft {
            form.draw(c, r, t, &mut self.hits, self.pending.is_some());
            return;
        }
        let (x, y, w, h) = (r.x + 1, r.y, r.w - 2, r.h);
        let text = Style::new(t.text, t.bg);
        let muted = Style::new(t.text2, t.bg);
        let focus = Style::new(t.cpu, t.bg).bold();
        let warning = Style::new(t.warn, t.bg).bold();
        let mini = h < 19 || w < 54;
        let split = w >= 116 && h >= 20;
        let mut groups: Vec<_> = f
            .groups
            .iter()
            .filter(|g| g.kind == OwnerKind::Agent)
            .collect();
        groups.sort_unstable_by(|a, b| {
            (if self.by_memory {
                b.mem.cmp(&a.mem)
            } else {
                b.cpu.total_cmp(&a.cpu)
            })
            .then_with(|| a.key.cmp(&b.key))
        });
        if let Some(key) = self.anchor {
            self.agent = groups.iter().position(|g| g.key == key).unwrap_or(0);
            if groups.get(self.agent).is_none_or(|g| g.key != key) {
                self.remember_selection = false;
            }
        }
        self.agent = self.agent.min(groups.len().saturating_sub(1));
        self.anchor = groups
            .get(self.agent)
            .filter(|_| self.remember_selection)
            .map(|g| g.key);
        let state = if paused { "Paused" } else { "Live" };
        let head = if w < 94 {
            format!("Agents  ·  {state}  ·  {} groups", groups.len())
        } else {
            format!(
                "HOGWATCH  /  Agents    ·    {state}    ·    {} groups",
                groups.len()
            )
        };
        let top = Style::new(t.text, t.panel).bold();
        c.fill_rect(Rect::new(r.x, y, r.w, 1), ' ', top);
        c.text_elided(x, y, w, &head, top);
        let d = &monitor.dashboard;
        let temp = |g: Sensor| {
            d.peak(g)
                .map_or_else(|| "—".into(), |s| format!("{:.0}°C", s.reading.value))
        };
        if w >= 58 {
            let readings = format!(
                "CPU {}   GPU {}   Board {}",
                temp(Sensor::Cpu),
                temp(Sensor::Gpu),
                temp(Sensor::Board)
            );
            if w >= (head.chars().count() + readings.chars().count() + 2) as u16 {
                c.text_right(
                    x + w,
                    y,
                    w - head.chars().count() as u16 - 1,
                    &readings,
                    Style::new(t.text2, t.panel),
                );
            }
        }

        let profile = PROFILES[self.profile];
        let capacity = self
            .data
            .as_ref()
            .map(|s| Capacity::from_frame(f, &s.queue));
        if let Some(cap) = capacity {
            let estimate = cap.estimate(profile.1);
            let style = if estimate.slots.is_some_and(|n| n > 0) {
                focus
            } else {
                warning
            };
            let label = if w < 60 {
                format!("{}   {}", estimate_label(estimate), profile.0)
            } else {
                format!(
                    "{}    {}   {}",
                    estimate_label(estimate),
                    profile.0,
                    fit(profile.1)
                )
            };
            let label = if label.chars().count() + 5 <= usize::from(w) {
                format!("Est. {label}")
            } else {
                label
            };
            c.text_elided(x, y + 1, w, &label, style);
            if w >= 124 {
                // The floating-point Sum identity is -0.0 on an empty host.
                let used = groups.iter().fold(0.0_f32, |total, g| total + g.cpu);
                let memory: u64 = groups.iter().map(|g| g.mem).sum();
                let totals = format!("All agents   {used:.2}c   {}", fmt::bytes(memory));
                c.text_right(x + w, y + 1, 46, &totals, text);
            }
            let slots = cap.compare(profile.1);
            let each = w / 3;
            let wide = w >= 69;
            let labels = if wide {
                ["CPU + RAM", "GPU + VRAM", "Combined"]
            } else {
                ["CPU", "GPU", "Combined"]
            };
            for (i, (count, color)) in [
                (slots.cpu, t.cpu),
                (slots.gpu, t.gpu),
                (slots.combined, t.text),
            ]
            .into_iter()
            .enumerate()
            {
                let start = x + each * i as u16;
                let width = if i == 2 { w - each * 2 } else { each - 1 };
                let style =
                    Style::new(if count == Some(0) { t.warn } else { color }, t.card).bold();
                c.fill_rect(Rect::new(start, y + 2, width, 1), ' ', style);
                let value = count.map_or_else(|| "—".into(), |n| n.to_string());
                let label = format!("{}  {value}", labels[i]);
                c.text_elided(start + 1, y + 2, width - 1, &label, style);
            }
            if !mini {
                let a = cap.available;
                let cores = a.millicores.map(cpu).unwrap_or_else(|| "—".into());
                let avail = format!(
                    "Free  {cores}c  RAM {}  GPU {}  VRAM {}",
                    metric(a.memory_mib, "MiB"),
                    metric(a.gpu_pct, "%"),
                    metric(a.vram_mib, "MiB")
                );
                c.text_elided(x, y + 3, w, &avail, muted);
                if h >= 21 {
                    let costs = format!(
                        "Per slot  {}c + {} MiB RAM   ·   {}% GPU + {} MiB VRAM",
                        cpu(profile.1.millicores.into()),
                        profile.1.memory_mib,
                        slots.gpu_pct,
                        slots.vram_mib
                    );
                    c.text_elided(x, y + 4, w, &costs, muted);
                }
                if w >= 116 {
                    let claims = format!(
                        "Claimed  {}c  {} MiB  {}% GPU  {} MiB VRAM",
                        cpu(cap.claimed.millicores.into()),
                        cap.claimed.memory_mib,
                        cap.claimed.gpu_pct,
                        cap.claimed.vram_mib
                    );
                    c.text_right(x + w, y + 3, 51, &claims, muted);
                }
            }
        } else {
            c.text_elided(
                x,
                y + 1,
                w,
                "Queue unavailable · Check storage and permissions",
                warning,
            );
        }
        let top = y + if mini {
            3
        } else if h >= 21 {
            6
        } else {
            5
        };
        let footer = r.bottom() - if mini { 2 } else { 3 };
        let area = Rect::new(x, top, w, footer - top);
        let (agent_area, task_area) = if split {
            let aw = (u32::from(w) * 46 / 100) as u16;
            (
                Some(Rect::new(x, top, aw, area.h)),
                Some(Rect::new(x + aw + 2, top, w - aw - 2, area.h)),
            )
        } else if !mini {
            let ah = (area.h / 2).min((groups.len() as u16).saturating_add(2).max(4));
            (
                Some(Rect::new(x, top, w, ah)),
                Some(Rect::new(x, top + ah + 1, w, area.h - ah - 1)),
            )
        } else {
            (
                (!self.task_focus).then_some(area),
                self.task_focus.then_some(area),
            )
        };
        if let Some(rect) = agent_area {
            self.groups(c, rect, t, f, &groups);
        }
        if let Some(rect) = task_area {
            self.tasks(c, rect, t, capacity.as_ref());
        }

        // Use a dedicated two-line prompt at all widths. Even a 48-character
        // ID is visible in full at 40x12 before a cancellation is accepted.
        if let Some(Draft::Cancel { task, .. }) = &self.draft {
            self.hits.clear();
            let prompt = format!("Delete waiting task {task}?");
            let line = r.bottom() - 3;
            c.fill_rect(Rect::new(x, line, w, 2), ' ', text);
            super::super::draw_wrapped(c, Rect::new(x, line, w, 2), &prompt, warning);
            if self.pending.is_some() {
                c.text_elided(x, line + 2, w, "Deleting…", focus);
            } else {
                buttons(
                    c,
                    &mut self.hits,
                    x,
                    line + 2,
                    focus,
                    &[("Y Delete", Key::Char('y')), ("Esc Keep task", Key::Esc)],
                );
            }
            return;
        }
        let note = if self.pending.is_some() {
            "Updating queue…".into()
        } else if let Some((s, _)) = &self.message {
            s.clone()
        } else if self.task_focus {
            self.data
                .as_ref()
                .and_then(|s| s.queue.jobs().get(self.index()))
                .map(|job| {
                    let state = job.lease.as_ref().map_or_else(
                        || "Waiting".into(),
                        |l| format!("{}   {}%", l.worker, l.progress),
                    );
                    format!("{}   ·   {state}   ·   {}", job.task, fit(job.demand))
                })
                .unwrap_or_else(|| "Workers use --queue claim".into())
        } else if let Some(g) = groups.get(self.agent) {
            let builds = g
                .members
                .iter()
                .filter(|&&i| f.procs[i].tool == ToolKind::Build)
                .count();
            let name = g.agent.map_or("Agent", agent_name);
            let key = g.key;
            let count = g.members.len();
            if w < 60 {
                format!("{name}  {key:016x}  ·  {count}p")
            } else {
                format!("{name}   {key:016x}   ·   {count} processes   ·   {builds} builds")
            }
        } else if w < 65 {
            "Workers use --queue claim".into()
        } else {
            "Hogwatch estimates capacity. Workers claim tasks through --queue.".into()
        };
        c.text_elided(x, footer, w, &note, text);
        if !mini {
            let tip = match (self.task_focus, w >= 70) {
                (true, true) => {
                    "Enter Edit task   Delete Remove task    ·    Workers use --queue claim"
                }
                (true, false) => "Enter Edit task   Delete Remove task",
                (false, true) => {
                    "c CPU   m Memory   g GPU budget   F6 Specs   F7 Room   Space Pause"
                }
                (false, false) => "c CPU  m RAM  g GPU  F6 Specs  F7 Room  q Quit",
            };
            c.text_elided(x, footer + 1, w, tip, muted);
        }
        let hints = match w {
            0..=52 if self.task_focus => "Tab Pane  Enter Edit  Del Remove  Esc",
            0..=52 => "Tab Tasks  [] Cost  a Add  Esc  q Quit",
            _ if mini && self.task_focus => "Tab Agents  Enter Edit  Del Remove  Esc Back  q Quit",
            _ if mini => "Tab Tasks  [] Cost  a Add  Esc Back  q Quit",
            53..=69 => "Tab Pane  ↑↓ Move  [] Cost  a Add  Esc Back  q Quit",
            _ => "Tab Agents / Tasks   ↑↓ Select   [ ] Slot size   a Add task   Esc Back",
        };
        c.text_elided(x, r.bottom() - 1, w, hints, focus);
    }

    fn groups(&mut self, c: &mut Canvas, r: Rect, t: &Theme, f: &Frame, groups: &[&Group]) {
        let sort = if self.by_memory { "RAM" } else { "CPU" };
        let visible = usize::from(r.h - 2);
        let start = self.agent.saturating_sub(visible - 1);
        let range = range_label(start, visible, groups.len());
        heading(
            c,
            r,
            t,
            !self.task_focus,
            &format!("Agents  {range}  ·  {sort}"),
        );
        let sub = Style::new(t.text2, t.bg);
        if groups.is_empty() {
            c.text_elided(r.x, r.y + 1, r.w, "No agent groups detected", sub);
            return;
        }
        let right = r.right();
        let wide = r.w >= 53;
        let processes = r.w >= 45;
        let cpu_x = right - if wide { 20 } else { 11 };
        let title_space = cpu_x - r.x - if processes { 17 } else { 10 };
        let name_width = title_space.min(22);
        c.text_elided(r.x + 2, r.y + 1, name_width, "AGENT / ID", sub);
        let chart = title_space.saturating_sub(name_width + 1);
        let chart_x = r.x + name_width + 3;
        if chart >= 9 {
            c.text_elided(chart_x, r.y + 1, chart, "CPU TREND", sub);
        }
        if processes {
            c.text_right(cpu_x - 9, r.y + 1, 6, "PROCS", sub);
        }
        c.text_right(cpu_x, r.y + 1, 8, "CORES", sub);
        c.text_right(cpu_x + 11, r.y + 1, 10, "MEMORY", sub);
        if wide {
            c.text_right(right, r.y + 1, 8, "BUILDS", sub);
        }
        for (i, g) in groups.iter().enumerate().skip(start).take(visible) {
            let y = r.y + 2 + (i - start) as u16;
            self.hits.push((Rect::new(r.x, y, r.w, 1), Hit::Agent(i)));
            let current = i == self.agent && !self.task_focus;
            let bg = row(c, r, t, y, current, i);
            let who = g.agent.map_or("Agent", agent_name);
            let who = if who.len() + 7 > usize::from(name_width) {
                g.agent.map_or("Agent", super::super::short_agent)
            } else {
                who
            };
            let name = format!("{who} {:06x}", g.key & 0xffffff);
            c.text_elided(r.x + 2, y, name_width, &name, Style::new(t.text, bg).bold());
            if chart >= 9 {
                let peak = g.spark.iter().copied().fold(1.0, f32::max);
                c.draw_braille_graph(
                    Rect::new(chart_x, y, chart, 1),
                    &g.spark,
                    peak,
                    t.cpu,
                    t.track,
                    bg,
                );
            }
            if processes {
                c.text_right(
                    cpu_x - 9,
                    y,
                    6,
                    &g.members.len().to_string(),
                    Style::new(t.text2, bg),
                );
            }
            c.text_right(
                cpu_x,
                y,
                8,
                &format!("{:.2}", g.cpu),
                Style::new(t.cpu, bg).bold(),
            );
            c.text_right(cpu_x + 11, y, 10, &fmt::bytes(g.mem), Style::new(t.ram, bg));
            if wide {
                let builds = g
                    .members
                    .iter()
                    .filter(|&&i| f.procs[i].tool == ToolKind::Build)
                    .count();
                c.text_right(right, y, 8, &builds.to_string(), Style::new(t.text2, bg));
            }
        }
    }

    fn tasks(&mut self, c: &mut Canvas, r: Rect, t: &Theme, capacity: Option<&Capacity>) {
        let Some(s) = &self.data else {
            heading(c, r, t, self.task_focus, "Queue unavailable");
            return;
        };
        let jobs = s.queue.jobs();
        let active = s.queue.active();
        let visible = usize::from(r.h - 2);
        let current = self.index();
        let start = current.saturating_sub(visible - 1);
        let range = range_label(start, visible, jobs.len());
        let title = if r.w >= 70 {
            format!("Tasks  {range}  ·  {active} claimed")
        } else {
            format!("Tasks  {}", jobs.len())
        };
        heading(c, r, t, self.task_focus, &title);
        let controls: &[(&str, Key)] = if jobs.is_empty() {
            &[("a Add", Key::Char('a'))]
        } else if r.w >= 50 {
            &[
                ("a Add", Key::Char('a')),
                ("e Edit", Key::Char('e')),
                ("Del Delete", Key::Delete),
            ]
        } else {
            &[
                ("Add", Key::Char('a')),
                ("Edit", Key::Char('e')),
                ("Delete", Key::Delete),
            ]
        };
        let length: u16 = controls.iter().map(|(s, _)| s.len() as u16 + 3).sum();
        buttons(
            c,
            &mut self.hits,
            r.right() - length,
            r.y,
            Style::new(t.cpu, t.card).bold(),
            controls,
        );
        let dim = Style::new(t.text2, t.bg);
        if jobs.is_empty() {
            c.text_elided(r.x, r.y + 1, r.w, "No tasks. Press a to add one.", dim);
            return;
        }
        let wide = r.w >= 56;
        let x = r.x + 2;
        let right = r.right();
        // Let long GPU + VRAM requests use available space without crowding
        // out the task name in narrow terminals.
        let request = r.w.saturating_sub(38).clamp(29, 49);
        let state = right - if wide { request + 11 } else { 18 };
        c.text_elided(x, r.y + 1, 10, "TASK", dim);
        c.text_elided(state, r.y + 1, 10, "STATE", dim);
        if wide {
            c.text_elided(
                state + 11,
                r.y + 1,
                request,
                "REQUEST / WORKER · % · LEASE",
                dim,
            );
        } else {
            c.text_right(right, r.y + 1, 7, "LEASE", dim);
        }
        for (i, job) in jobs.iter().enumerate().skip(start).take(visible) {
            let y = r.y + 2 + (i - start) as u16;
            self.hits
                .push((Rect::new(r.x, y, r.w, 1), Hit::Task(job.id)));
            let bg = row(c, r, t, y, self.task_focus && i == current, i);
            let normal = Style::new(t.text, bg);
            c.text_elided(x, y, state - x - 1, &job.task, normal.bold());
            if let Some(l) = &job.lease {
                c.text_elided(state, y, 10, "Claimed", Style::new(t.cpu, bg).bold());
                if wide {
                    c.text_elided(state + 11, y, request - 16, &l.worker, normal);
                    c.text_right(right - 8, y, 5, &format!("{}%", l.progress), normal);
                }
                let left = l.expires_unix_ms.saturating_sub(s.at).div_ceil(1000);
                let col = if left <= 15 { t.warn } else { t.text2 };
                c.text_right(right, y, 7, &format!("{left}s"), Style::new(col, bg));
            } else {
                let estimate = capacity.map(|cap| cap.estimate(job.demand));
                let (label, col) = match estimate {
                    Some(e) if e.slots == Some(0) => (format!("{} busy", resource(e)), t.warn),
                    Some(e) if e.slots.is_none() => (format!("No {}", resource(e)), t.warn),
                    Some(_) => ("Ready".into(), t.gpu),
                    None => ("Unknown".into(), t.warn),
                };
                c.text_elided(state, y, 10, &label, Style::new(col, bg).bold());
                if wide {
                    c.text_elided(
                        state + 11,
                        y,
                        request,
                        &fit(job.demand),
                        Style::new(t.text2, bg),
                    );
                }
            }
        }
    }
}

pub(super) fn buttons(
    c: &mut Canvas,
    hits: &mut Vec<(Rect, Hit)>,
    mut x: u16,
    y: u16,
    style: Style,
    items: &[(&str, Key)],
) {
    for &(label, key) in items {
        let w = label.len() as u16 + 2;
        c.text_elided(x, y, w, &format!("[{label}]"), style);
        hits.push((Rect::new(x, y, w, 1), Hit::Press(key)));
        x += w + 1;
    }
}

fn heading(c: &mut Canvas, r: Rect, t: &Theme, active: bool, title: &str) {
    let style = if active {
        Style::new(t.cpu, t.card_hi)
    } else {
        Style::new(t.text, t.panel)
    };
    c.fill_rect(Rect::new(r.x, r.y, r.w, 1), ' ', style);
    c.text_elided(r.x + 1, r.y, r.w - 2, title, style.bold());
}

fn row(
    c: &mut Canvas,
    r: Rect,
    t: &Theme,
    y: u16,
    active: bool,
    index: usize,
) -> super::super::Rgb {
    let bg = if active {
        t.row_sel
    } else if index.is_multiple_of(2) {
        t.row_alt
    } else {
        t.bg
    };
    c.fill_rect(Rect::new(r.x, y, r.w, 1), ' ', Style::new(t.text, bg));
    if active {
        c.set(r.x, y, '›', Style::new(t.cpu, bg).bold());
    }
    bg
}
