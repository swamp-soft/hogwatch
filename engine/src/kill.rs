//! PID-reuse-safe process, process-tree, group, and aggregated-alert termination planner & async worker.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
#[cfg(windows)]
use std::time::Duration;

use hogwatch_core::{Role, Severity};

use crate::model::{Alert, Frame, Proc};
use crate::sampler::Command;
#[cfg(windows)]
use crate::sys::details;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillTarget {
    pub pid: u32,
    pub create_time: i64,
    pub label: String,
    /// Set when the target belongs to a different group than the anchor process (e.g. a nested agent),
    /// so the confirmation UI can call it out in amber.
    pub other_group: Option<String>,
    /// Title of the group the target belongs to, so a combined confirmation can list targets by group.
    pub group: String,
}

#[derive(Debug, Clone)]
pub struct KillPlan {
    pub title: String,
    /// Leaves first. Every entry is shown in the confirmation before anything is requested.
    pub targets: Vec<KillTarget>,
    /// Windows / launcher / self processes encountered: excluded along with their subtrees.
    pub skipped: usize,
    /// When ending a single process (`!tree`), how many live killable descendants would be orphaned.
    pub orphan_children: usize,
    /// Optional anchor `(pid, create_time)` so single-kill modals can offer one-click switch to tree kill.
    pub single_anchor: Option<(u32, i64)>,
    /// Built from a multi-selection: the confirmation lists targets under their group titles.
    pub grouped: bool,
}

/// One selected row in a multi-selection, as an index into the frame it was planned from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Proc(usize),
    Group(usize),
}

#[derive(Debug, Clone)]
pub struct KillReport {
    pub requested: usize,
    pub already_exited: usize,
    pub reused: usize,
    pub failed: Vec<String>,
}

impl KillReport {
    pub fn is_ok(&self) -> bool {
        self.failed.is_empty() && self.reused == 0
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.requested > 0 {
            parts.push(format!(
                "Termination requested for {} process{}",
                self.requested,
                if self.requested == 1 { "" } else { "es" }
            ));
        }
        if self.already_exited > 0 {
            if self.requested == 0 && self.reused == 0 && self.failed.is_empty() {
                return format!(
                    "Already exited ({} process{})",
                    self.already_exited,
                    if self.already_exited == 1 { "" } else { "es" }
                );
            }
            parts.push(format!("{} already exited", self.already_exited));
        }
        if self.reused > 0 {
            parts.push(format!("{} skipped (PID reused)", self.reused));
        }
        if !self.failed.is_empty() {
            let head: Vec<&str> = self.failed.iter().take(3).map(String::as_str).collect();
            let extra = if self.failed.len() > 3 {
                format!(" (+{} more)", self.failed.len() - 3)
            } else {
                String::new()
            };
            parts.push(format!("failed: {}{extra}", head.join(", ")));
        }
        if parts.is_empty() {
            "Nothing to end".into()
        } else {
            parts.join("; ")
        }
    }
}

pub fn can_kill(p: &Proc) -> bool {
    crate::WINDOWS
        && p.pid > 4
        && p.pid != crate::own_pid()
        && !matches!(p.role, Role::System | Role::Launcher)
}

pub fn cannot_kill_reason(p: &Proc) -> &'static str {
    if !crate::WINDOWS {
        "Process management is read-only on this platform"
    } else if p.pid == crate::own_pid() {
        "Protected: cannot end hogwatch itself"
    } else if p.pid <= 4 || p.role == Role::System {
        "Protected: Windows system process"
    } else if p.role == Role::Launcher {
        "Protected: launcher/terminal shielded to avoid killing unrelated sessions"
    } else {
        ""
    }
}

/// Iterative postorder. A child can itself be an earlier seed (for example in a
/// filtered alert), so reversing a preorder walk would sometimes put its parent first.
fn subtree_order(f: &Frame, seeds: &[usize], skipped: &mut usize) -> Vec<usize> {
    walk(f, seeds, &mut |_| *skipped += 1)
}

/// [`subtree_order`], reporting each protected process it stops at (each at most once).
fn walk(f: &Frame, seeds: &[usize], on_protected: &mut dyn FnMut(usize)) -> Vec<usize> {
    let mut kids: HashMap<u32, Vec<usize>> = HashMap::with_capacity(f.procs.len() / 2);
    for (i, p) in f.procs.iter().enumerate() {
        kids.entry(p.ppid).or_default().push(i);
    }
    let mut order = Vec::new();
    let mut seen = vec![false; f.procs.len()];
    let mut stack: Vec<_> = seeds.iter().map(|&i| (i, false)).collect();
    while let Some((i, visited)) = stack.pop() {
        if visited {
            order.push(i);
            continue;
        }
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let me = &f.procs[i];
        if !can_kill(me) {
            on_protected(i);
            continue;
        }
        stack.push((i, true));
        if let Some(children) = kids.get(&me.pid) {
            for &child in children {
                let p = &f.procs[child];
                if p.create_time >= me.create_time && p.pid != me.pid {
                    stack.push((child, false));
                }
            }
        }
    }
    order
}

fn make_target(f: &Frame, p: &Proc, anchor_group: Option<usize>) -> KillTarget {
    KillTarget {
        pid: p.pid,
        create_time: p.create_time,
        label: p.label.to_string(),
        other_group: anchor_group
            .filter(|&ag| p.group != ag)
            .map(|_| f.groups[p.group].title.to_string()),
        group: f.groups[p.group].title.to_string(),
    }
}

/// Targets for ending process `idx` (and optionally its descendants), leaves first; each is re-verified by
/// creation time when termination is requested. The walk never passes through a protected process (Windows, launchers, self).
pub fn kill_plan_proc(f: &Frame, idx: usize, tree: bool) -> KillPlan {
    let root = &f.procs[idx];
    let mut targets = Vec::new();
    let mut skipped = 0;
    let mut orphan_children = 0;
    let mut single_anchor = None;

    if !can_kill(root) {
        skipped = 1;
    } else if tree {
        targets.extend(
            subtree_order(f, &[idx], &mut skipped)
                .into_iter()
                .map(|i| make_target(f, &f.procs[i], Some(root.group))),
        );
    } else {
        targets.push(make_target(f, root, Some(root.group)));
        orphan_children = subtree_order(f, &[idx], &mut 0).len().saturating_sub(1);
        if orphan_children > 0 {
            single_anchor = Some((root.pid, root.create_time));
        }
    }

    let title = if tree {
        format!("End {} and its children?", root.label)
    } else {
        format!("End {}?", root.label)
    };
    KillPlan {
        title,
        targets,
        skipped,
        orphan_children,
        single_anchor,
        grouped: false,
    }
}

fn has_protected_ancestor(f: &Frame, idx: usize) -> bool {
    let mut cur = f.procs[idx].tree_parent;
    let mut guard = 0;
    while let Some(pi) = cur {
        if !can_kill(&f.procs[pi]) {
            return true;
        }
        cur = f.procs[pi].tree_parent;
        guard += 1;
        if guard >= f.procs.len() {
            return true; // A cycle cannot establish a safe ancestry chain.
        }
    }
    false
}

/// Targets for ending all killable (or only flagged killable) processes in a group, leaves first.
/// Does not descend through protected nodes or seed descendants below a protected ancestor.
pub fn kill_plan_group(f: &Frame, group_idx: usize, flagged_only: bool) -> KillPlan {
    let g = &f.groups[group_idx];
    let mut skipped = 0;
    let mut seeds: Vec<usize> = Vec::new();
    for &m in &g.members {
        if flagged_only && f.procs[m].worst.is_none_or(|s| s < Severity::Warn) {
            continue;
        }
        if has_protected_ancestor(f, m) {
            skipped += 1;
            continue;
        }
        seeds.push(m);
    }
    let targets: Vec<KillTarget> = subtree_order(f, &seeds, &mut skipped)
        .into_iter()
        .map(|i| make_target(f, &f.procs[i], Some(group_idx)))
        .collect();
    let title = if flagged_only {
        format!("End flagged processes in {} (and their children)?", g.title)
    } else {
        format!("End all processes in {} (and their children)?", g.title)
    };
    KillPlan {
        title,
        targets,
        skipped,
        orphan_children: 0,
        single_anchor: None,
        grouped: false,
    }
}

/// Count `(total_killable, flagged_killable)` unshielded members in a group.
pub fn group_killable_counts(f: &Frame, group_idx: usize) -> (usize, usize) {
    let g = &f.groups[group_idx];
    let mut total = 0;
    let mut flagged = 0;
    for &m in &g.members {
        let p = &f.procs[m];
        if can_kill(p) && !has_protected_ancestor(f, m) {
            total += 1;
            if p.worst.is_some_and(|s| s >= Severity::Warn) {
                flagged += 1;
            }
        }
    }
    (total, flagged)
}

/// Targets for ending all processes represented by an aggregated `Alert` (e.g. all 48 orphaned `grep`
/// or all 36 `tail -F worker.log` copies), leaves first.
pub fn kill_plan_alert(f: &Frame, alert: &Alert) -> KillPlan {
    let Some(anchor_idx) = alert.proc_ else {
        return kill_plan_group(f, alert.group, true);
    };
    let anchor = &f.procs[anchor_idx];
    let g = &f.groups[alert.group];
    let mut skipped = 0;
    let mut seeds: Vec<usize> = Vec::new();
    for &m in &g.members {
        let p = &f.procs[m];
        if p.label == anchor.label
            && p.flags
                .iter()
                .any(|fl| fl.code == alert.flag.code && fl.severity == alert.severity)
        {
            if has_protected_ancestor(f, m) {
                skipped += 1;
            } else {
                seeds.push(m);
            }
        }
    }
    let seed_count = seeds.iter().filter(|&&m| can_kill(&f.procs[m])).count();
    let targets: Vec<KillTarget> = subtree_order(f, &seeds, &mut skipped)
        .into_iter()
        .map(|i| make_target(f, &f.procs[i], Some(alert.group)))
        .collect();
    let extra_children = targets.len().saturating_sub(seed_count);
    let title = match (seed_count, extra_children) {
        (s, 0) if s > 1 => format!("End {s}× {}?", anchor.label),
        (s, e) if s > 1 => format!(
            "End {s}× {} (+{e} child{})?",
            anchor.label,
            if e == 1 { "" } else { "ren" }
        ),
        (_, e) if e > 0 => format!("End {} and its children?", anchor.label),
        _ => format!("End {}?", anchor.label),
    };
    KillPlan {
        title,
        targets,
        skipped,
        orphan_children: 0,
        single_anchor: None,
        grouped: false,
    }
}

/// Depth of a process in the parent chain the planners walk (a parent started no later than its child).
fn depth(f: &Frame, by_pid: &HashMap<u32, usize>, idx: usize) -> usize {
    let mut d = 0;
    let mut cur = idx;
    while let Some(&pi) = by_pid.get(&f.procs[cur].ppid) {
        let (child, parent) = (&f.procs[cur], &f.procs[pi]);
        if pi == cur || parent.create_time > child.create_time || d >= f.procs.len() {
            break;
        }
        d += 1;
        cur = pi;
    }
    d
}

/// One plan for a multi-selection: each selected group's killable members with their descendants (as
/// [`kill_plan_group`]), and each selected process alone or, with `tree`, with its descendants (as
/// [`kill_plan_proc`]). Targets appear once and every process comes after its own descendants, so the
/// whole batch still ends leaves first. Protected processes and everything below them stay excluded,
/// and each target is re-verified by creation time when termination is requested.
///
/// A selected process below a protected ancestor in its group is shielded here exactly as a group
/// pick shields it, so a range or Ctrl+A over an expanded group can't pull back in what the group
/// left out. Ending such a process takes selecting it alone ([`kill_plan_proc`]).
pub fn kill_plan_many(f: &Frame, picks: &[Pick], tree: bool) -> KillPlan {
    // Distinct protected processes, so a group and its own member picked together count once.
    let mut shielded: HashSet<usize> = HashSet::new();
    let mut seeds = Vec::new();
    let mut singles = Vec::new();
    let mut chosen: HashSet<usize> = HashSet::new();
    for &pick in picks {
        match pick {
            Pick::Group(gi) => {
                chosen.insert(gi);
                for &m in &f.groups[gi].members {
                    if has_protected_ancestor(f, m) {
                        shielded.insert(m);
                    } else {
                        seeds.push(m);
                    }
                }
            }
            Pick::Proc(i) => {
                chosen.insert(f.procs[i].group);
                if !can_kill(&f.procs[i]) || has_protected_ancestor(f, i) {
                    shielded.insert(i);
                } else if tree {
                    seeds.push(i);
                } else {
                    singles.push(i);
                }
            }
        }
    }
    let mut order = walk(f, &seeds, &mut |i| {
        shielded.insert(i);
    });
    let mut taken = vec![false; f.procs.len()];
    for &i in &order {
        taken[i] = true;
    }
    for i in singles {
        if !std::mem::replace(&mut taken[i], true) {
            order.push(i);
        }
    }
    // Live killable descendants that a plain (non-tree) selection leaves behind: one walk from
    // every target reaches each of them once.
    let left_behind = subtree_order(f, &order, &mut 0)
        .into_iter()
        .filter(|&d| !taken[d])
        .count();
    let by_pid: HashMap<u32, usize> = f
        .procs
        .iter()
        .enumerate()
        .map(|(i, p)| (p.pid, i))
        .collect();
    // Stable: equal depths keep the postorder of the walk.
    order.sort_by_key(|&i| std::cmp::Reverse(depth(f, &by_pid, i)));
    let targets: Vec<KillTarget> = order
        .into_iter()
        .map(|i| {
            let p = &f.procs[i];
            let mut t = make_target(f, p, None);
            if !chosen.contains(&p.group) {
                t.other_group = Some(t.group.clone());
            }
            t
        })
        .collect();
    let mut groups: Vec<&str> = targets.iter().map(|t| t.group.as_str()).collect();
    groups.sort_unstable();
    groups.dedup();
    let n = targets.len();
    let procs = if n == 1 { "process" } else { "processes" };
    let title = match groups.as_slice() {
        [] => "End the selected processes?".to_string(),
        [one] => format!("End {n} {procs} in {one}?"),
        many => format!("End {n} {procs} in {} groups?", many.len()),
    };
    KillPlan {
        title,
        targets,
        skipped: shielded.len(),
        orphan_children: left_behind,
        single_anchor: None,
        grouped: true,
    }
}

/// Execute `plan.targets` on a background thread so Win32 `TerminateProcess` syscalls never block the UI,
/// report results via `report_tx`, wake the UI via `notify`, and trigger an immediate sampler refresh.
#[cfg(windows)]
pub fn spawn_kill_worker(
    targets: Vec<KillTarget>,
    report_tx: Sender<KillReport>,
    sampler_cmd: Option<Sender<Command>>,
    notify: impl Fn() + Send + 'static,
) {
    let report_tx_err = report_tx.clone();
    let spawn = std::thread::Builder::new()
        .name("killer".into())
        .spawn(move || {
            let mut requested = 0;
            let mut already_exited = 0;
            let mut reused = 0;
            let mut failed = Vec::new();
            for t in &targets {
                match details::terminate(t.pid, t.create_time) {
                    Ok(()) => requested += 1,
                    Err(details::KillError::AlreadyExited) => already_exited += 1,
                    Err(details::KillError::PidReused) => reused += 1,
                    Err(e) => failed.push(format!("{} ({}): {e:?}", t.label, t.pid)),
                }
            }
            let _ = report_tx.send(KillReport {
                requested,
                already_exited,
                reused,
                failed,
            });
            notify();
            // Give the kernel a short moment to finalize process teardown, then refresh immediately.
            if let Some(cmd) = sampler_cmd {
                std::thread::sleep(Duration::from_millis(60));
                let _ = cmd.send(Command::RefreshNow);
            }
        });
    if let Err(e) = spawn {
        let _ = report_tx_err.send(KillReport {
            requested: 0,
            already_exited: 0,
            reused: 0,
            failed: vec![format!("could not spawn termination worker: {e}")],
        });
    }
}

/// The web demo drops the invented processes from its next frames.
#[cfg(target_arch = "wasm32")]
pub fn spawn_kill_worker(
    targets: Vec<KillTarget>,
    report_tx: Sender<KillReport>,
    sampler_cmd: Option<Sender<Command>>,
    notify: impl Fn() + Send + 'static,
) {
    let _ = report_tx.send(KillReport {
        requested: targets.len(),
        already_exited: 0,
        reused: 0,
        failed: Vec::new(),
    });
    crate::demo::end(targets.iter().map(|t| t.pid));
    if let Some(cmd) = sampler_cmd {
        let _ = cmd.send(Command::RefreshNow);
    }
    notify();
}

#[cfg(not(any(windows, target_arch = "wasm32")))]
pub fn spawn_kill_worker(
    _targets: Vec<KillTarget>,
    report_tx: Sender<KillReport>,
    _sampler_cmd: Option<Sender<Command>>,
    notify: impl Fn() + Send + 'static,
) {
    let _ = report_tx.send(KillReport {
        requested: 0,
        already_exited: 0,
        reused: 0,
        failed: vec!["Process management is read-only on this platform".into()],
    });
    notify();
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn linux_preview_has_no_termination_targets() {
    let mut sampler = crate::sampler::Sampler::new();
    sampler.sample();
    let frame = sampler.sample().expect("live process frame");
    assert!(!frame.procs.is_empty());
    assert!(frame.procs.iter().all(|p| !can_kill(p)));
    for i in 0..frame.groups.len() {
        assert!(kill_plan_group(&frame, i, false).targets.is_empty());
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::Arc;

    use hogwatch_core::{AgentKind, Flag, FlagCode, OwnerKind, ToolKind};

    use super::*;
    use crate::model::Group;

    fn proc_(pid: u32, ppid: u32, group: usize, role: Role, label: &str) -> Proc {
        Proc {
            pid,
            ppid,
            create_time: pid as i64,
            group,
            tree_parent: None,
            image: Arc::from("x.exe"),
            label: Arc::from(label),
            exe: None,
            cmdline: None,
            role,
            tool: ToolKind::Shell,
            cpu: 0.0,
            cpu_avg_10m: 0.0,
            mem: 0,
            commit: 0,
            working_set: 0,
            gpu: None,
            gpu_engine: Default::default(),
            vram: None,
            vram_raw: 0,
            age_secs: 0,
            threads: 1,
            handles: 1,
            handle_delta_10m: 0,
            thread_delta_10m: 0,
            io_available: true,
            handles_available: true,
            io_read: 0,
            io_write: 0,
            orphaned: false,
            hung_secs: 0,
            flags: Vec::new(),
            worst: None,
        }
    }

    fn group_(title: &str, members: Vec<usize>) -> Group {
        Group {
            key: 0,
            kind: OwnerKind::App,
            agent: None,
            title: Arc::from(title),
            subtitle: Arc::from(""),
            members,
            cpu: 0.0,
            cpu_avg_10m: 0.0,
            mem: 0,
            commit: 0,
            gpu: None,
            vram: 0,
            vram_unknown: false,
            spark: Arc::from([]),
            flags: Vec::new(),
            worst: None,
        }
    }

    fn tree_frame() -> Frame {
        Frame {
            procs: vec![
                proc_(100, 1, 0, Role::Plain, "pwsh"),
                proc_(110, 100, 0, Role::Plain, "bash"),
                proc_(120, 110, 1, Role::Launcher, "WindowsTerminal"),
                proc_(130, 120, 2, Role::Agent(AgentKind::ClaudeCode), "claude"),
                proc_(140, 100, 3, Role::Agent(AgentKind::Codex), "codex"),
                proc_(150, 140, 3, Role::Plain, "cargo build"),
            ],
            groups: vec![
                group_("Shell", vec![0, 1]),
                group_("Windows Terminal", vec![2]),
                group_("session-1", vec![3]),
                group_("Codex exec", vec![4, 5]),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn tree_kill_ends_leaves_first_and_never_crosses_a_launcher() {
        let f = tree_frame();
        let plan = kill_plan_proc(&f, 0, true);
        let pids: Vec<u32> = plan.targets.iter().map(|t| t.pid).collect();
        assert!(!pids.contains(&120) && !pids.contains(&130));
        assert_eq!(plan.skipped, 1);
        assert_eq!(pids.len(), 4);
        let pos = |p: u32| pids.iter().position(|&x| x == p).unwrap();
        assert!(pos(150) < pos(140) && pos(140) < pos(100) && pos(110) < pos(100));
        let codex = plan.targets.iter().find(|t| t.pid == 140).unwrap();
        assert_eq!(codex.other_group.as_deref(), Some("Codex exec"));
    }

    #[test]
    fn single_kill_counts_orphan_children_and_protected_root_is_empty() {
        let f = tree_frame();
        let single_parent = kill_plan_proc(&f, 0, false);
        assert_eq!(single_parent.targets.len(), 1);
        assert_eq!(single_parent.orphan_children, 3);
        assert_eq!(single_parent.single_anchor, Some((100, 100)));

        let single_prot = kill_plan_proc(&f, 2, false);
        assert!(single_prot.targets.is_empty() && single_prot.skipped == 1);
        assert!(kill_plan_proc(&f, 2, true).targets.is_empty());
    }

    #[test]
    fn alert_and_group_kill_plans_batch_all_orphan_peers() {
        let mut procs = Vec::new();
        for i in 0..5u32 {
            let mut p = proc_(200 + i, 9999, 0, Role::Plain, "grep");
            p.flags.push(Flag {
                severity: Severity::Warn,
                code: FlagCode::Orphan,
                reason: "orphaned".into(),
            });
            p.worst = Some(Severity::Warn);
            procs.push(p);
        }
        let f = Frame {
            procs,
            groups: vec![group_("grep", vec![0, 1, 2, 3, 4])],
            ..Default::default()
        };
        let alert = Alert {
            severity: Severity::Warn,
            group: 0,
            proc_: Some(0),
            flag: Flag {
                severity: Severity::Warn,
                code: FlagCode::Orphan,
                reason: "orphaned".into(),
            },
            count: 5,
            max_age_secs: 3600,
        };
        let a_plan = kill_plan_alert(&f, &alert);
        assert_eq!(a_plan.targets.len(), 5);
        let g_plan = kill_plan_group(&f, 0, false);
        assert_eq!(g_plan.targets.len(), 5);
    }

    #[test]
    fn group_postorder_survives_overlapping_seeds_and_a_reused_parent_pid() {
        let mut f = tree_frame();
        f.procs[1].tree_parent = Some(0);
        let plan = kill_plan_group(&f, 0, false);
        let pos = |pid| plan.targets.iter().position(|t| t.pid == pid).unwrap();
        assert!(pos(110) < pos(100));
        assert!(pos(150) < pos(140) && pos(140) < pos(100));

        // The modal owns this exact plan even if the next snapshot replaces the parent.
        f.procs[0].create_time = 999;
        assert_eq!(plan.targets[pos(100)].create_time, 100);
        assert_eq!(kill_plan_proc(&f, 0, true).targets.len(), 1);
    }

    #[test]
    fn batch_walk_rejects_cycles_and_deep_protected_ancestry() {
        let mut f = tree_frame();
        f.procs[0].tree_parent = Some(1);
        f.procs[1].tree_parent = Some(0);
        assert!(kill_plan_group(&f, 0, false).targets.is_empty());
        f.procs[0].tree_parent = Some(2);
        for i in 6..80 {
            let mut p = proc_(1000 + i as u32, 0, 0, Role::Plain, "worker");
            p.tree_parent = Some(if i == 6 { 0 } else { i - 1 });
            f.procs.push(p);
        }
        assert!(has_protected_ancestor(&f, 79));
    }

    #[test]
    fn a_combined_plan_dedupes_orders_leaves_first_and_keeps_shields() {
        let f = tree_frame();
        // The Shell group (100, 110 and, below them, the Codex pair) plus codex itself and the
        // protected terminal: codex appears once, the launcher and its agent stay out.
        let plan = kill_plan_many(&f, &[Pick::Group(0), Pick::Proc(4), Pick::Proc(2)], false);
        let pids: Vec<u32> = plan.targets.iter().map(|t| t.pid).collect();
        let mut unique = pids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), pids.len(), "{pids:?}");
        assert!(!pids.contains(&120) && !pids.contains(&130));
        assert_eq!(pids.len(), 4);
        let pos = |p: u32| pids.iter().position(|&x| x == p).unwrap();
        assert!(pos(150) < pos(140) && pos(140) < pos(100) && pos(110) < pos(100));
        assert!(plan.grouped && plan.skipped >= 1);
        assert_eq!(plan.title, "End 4 processes in 2 groups?");
        // Codex exec was picked through codex itself, so nothing is called out as foreign.
        assert!(plan.targets.iter().all(|t| t.other_group.is_none()));
        assert_eq!(plan.targets[pos(150)].group, "Codex exec");

        // Picking only the shell process pulls in nothing else; a tree pick adds its children,
        // and the child from an unselected group is called out.
        let single = kill_plan_many(&f, &[Pick::Proc(0), Pick::Proc(1)], false);
        assert_eq!(single.targets.len(), 2);
        assert_eq!(single.targets[0].pid, 110);
        assert_eq!(single.orphan_children, 2);
        let tree = kill_plan_many(&f, &[Pick::Proc(0)], true);
        assert_eq!(tree.targets.len(), 4);
        assert_eq!(tree.orphan_children, 0);
        let codex = tree.targets.iter().find(|t| t.pid == 140).unwrap();
        assert_eq!(codex.other_group.as_deref(), Some("Codex exec"));

        // A selection of protected processes plans nothing.
        let none = kill_plan_many(&f, &[Pick::Proc(2), Pick::Group(1)], true);
        assert!(none.targets.is_empty());
    }

    #[test]
    fn a_bulk_pick_never_pulls_back_a_member_its_group_shields() {
        // An agent below a protected launcher in the same group, plus an ordinary member.
        let mut agent = proc_(301, 300, 0, Role::Agent(AgentKind::ClaudeCode), "claude");
        agent.tree_parent = Some(0);
        let f = Frame {
            procs: vec![
                proc_(300, 1, 0, Role::Launcher, "conhost"),
                agent,
                proc_(302, 1, 0, Role::Plain, "worker"),
            ],
            groups: vec![group_("Terminal", vec![0, 1, 2])],
            ..Default::default()
        };
        // Ctrl+A over the expanded group picks the group and each of its rows.
        let all = [Pick::Group(0), Pick::Proc(0), Pick::Proc(1), Pick::Proc(2)];
        for tree in [false, true] {
            let plan = kill_plan_many(&f, &all, tree);
            let pids: Vec<u32> = plan.targets.iter().map(|t| t.pid).collect();
            assert_eq!(pids, [302], "tree={tree}");
            assert_eq!(plan.skipped, 2, "the launcher and the agent, once each");
        }
        // Picking the agent among other rows shields it too. Selected alone, it can still be
        // ended on its own, as before.
        assert!(
            kill_plan_many(&f, &[Pick::Proc(1), Pick::Proc(2)], false)
                .targets
                .iter()
                .all(|t| t.pid != 301)
        );
        assert_eq!(kill_plan_proc(&f, 1, false).targets.len(), 1);
    }

    #[test]
    fn kill_report_distinguishes_already_exited_and_reused_from_requested() {
        let r = KillReport {
            requested: 0,
            already_exited: 2,
            reused: 0,
            failed: Vec::new(),
        };
        assert!(r.is_ok());
        assert_eq!(r.summary(), "Already exited (2 processes)");
        let r2 = KillReport {
            requested: 3,
            already_exited: 1,
            reused: 0,
            failed: Vec::new(),
        };
        assert!(r2.is_ok());
        assert_eq!(
            r2.summary(),
            "Termination requested for 3 processes; 1 already exited"
        );
        let r3 = KillReport {
            requested: 2,
            already_exited: 0,
            reused: 1,
            failed: Vec::new(),
        };
        assert!(!r3.is_ok());
        assert_eq!(
            r3.summary(),
            "Termination requested for 2 processes; 1 skipped (PID reused)"
        );
    }

    #[test]
    fn group_kill_shields_members_under_protected_ancestor_and_alert_title_counts_seeds() {
        let mut child = proc_(301, 300, 0, Role::Plain, "worker");
        child.tree_parent = Some(0);
        let f = Frame {
            procs: vec![proc_(300, 1, 0, Role::Launcher, "conhost"), child],
            groups: vec![group_("ProtectedHost", vec![0, 1])],
            ..Default::default()
        };
        let gp = kill_plan_group(&f, 0, false);
        assert!(
            gp.targets.is_empty(),
            "descendant below protected node must be shielded"
        );
        assert!(gp.skipped >= 1);
        assert_eq!(group_killable_counts(&f, 0), (0, 0));

        // Alert with 2 seeds where one seed has a child -> title reports "2× grep (+1 child)?".
        let mut s1 = proc_(400, 1, 0, Role::Plain, "grep");
        s1.flags.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::Orphan,
            reason: "orphaned".into(),
        });
        let mut s2 = proc_(401, 1, 0, Role::Plain, "grep");
        s2.flags.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::Orphan,
            reason: "orphaned".into(),
        });
        let c1 = proc_(402, 400, 0, Role::Plain, "sub");
        let f2 = Frame {
            procs: vec![s1, s2, c1],
            groups: vec![group_("grep", vec![0, 1, 2])],
            ..Default::default()
        };
        let alert = Alert {
            severity: Severity::Warn,
            group: 0,
            proc_: Some(0),
            flag: Flag {
                severity: Severity::Warn,
                code: FlagCode::Orphan,
                reason: "orphaned".into(),
            },
            count: 2,
            max_age_secs: 3600,
        };
        let ap = kill_plan_alert(&f2, &alert);
        assert_eq!(ap.targets.len(), 3);
        assert_eq!(ap.title, "End 2× grep (+1 child)?");
    }
}
