//! The sampler thread: one snapshot per tick, deltas, ownership rollup, flags, and a published `Frame`.
//!
//! Cost model: per tick one `NtQuerySystemInformation` call, one `GetSystemTimes`, one per-core query, one
//! `GetPerformanceInfo`, one PDH collect, plus O(n) work over live processes. Per-process handles and
//! static flags (`TempDirExe`, `KnownBadName`, `SuspiciousSpawn`) are evaluated once per program a process runs. Steady-state ticks
//! reuse scratch buffers, and paused/minimized ticks skip building UI `Frame` allocations altogether.

use crate::clock::{Instant, SystemTime, UNIX_EPOCH};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hogwatch_core::{
    AgentKind, Class, Flag, FlagCode, FlagInput, GroupFlagInput, OwnerKind, ProcFacts, Role,
    Severity, Thresholds, ToolKind, classify, dynamic_process_flags, group_flags,
    static_process_flags,
};

use crate::model::GpuProc;
use crate::model::{Alert, Frame, Group, HISTORY, Proc, Totals};
use crate::sys::gpu::GpuSampler;
use crate::sys::ntproc::{CoreSampler, Snapshotter};
use crate::sys::sessions::ClaudeSessions;
use crate::sys::{CpuTotal, SYSTEM_NAME, details, mem_stats};
#[cfg(windows)]
use crate::sys::{dos_device_map, hung, ntproc};

/// Lightweight string interner for repeated process image names, labels, and app names
/// (e.g. 90× `svchost.exe`, 48× `grep`), sharing a single `Arc<str>` across identical instances.
#[derive(Debug, Default)]
struct StrPool(HashSet<Arc<str>>);

impl StrPool {
    fn intern(&mut self, s: &str) -> Arc<str> {
        if let Some(existing) = self.0.get(s) {
            return existing.clone();
        }
        let arc: Arc<str> = Arc::from(s);
        self.0.insert(arc.clone());
        arc
    }

    fn prune_if_large(&mut self) {
        if self.0.len() > 2048 {
            self.0.retain(|a| Arc::strong_count(a) > 1);
        }
    }
}

/// Compact per-process rolling checkpoint (40 bytes, 61 entries ≈ 2.4 KB per live process).
#[derive(Debug, Clone, Copy)]
struct Checkpoint {
    ts: f64,
    cpu: u64,
    commit: u64,
    handles: Option<u32>,
    threads: u32,
    io_total: Option<u64>,
}

/// Checkpoint spacing for rolling averages; 61 checkpoints cover 10 minutes.
const CHECKPOINT_SECS: f64 = 10.0;
const CHECKPOINTS: usize = 61;

#[derive(Debug, Clone, Copy)]
pub enum Command {
    SetInterval(Duration),
    /// While paused the sampler keeps history warm but skips building frames and waking the UI.
    SetPaused(bool),
    /// While minimized the sampler relaxes cadence (>= 2 s) and skips building frames / waking the UI.
    SetMinimized(bool),
    /// Trigger an immediate sample (e.g. right after ending processes).
    RefreshNow,
}

/// Everything known about one process lifetime (pid + creation time).
#[derive(Debug)]
struct Tracked {
    image: Arc<str>,
    exe: Option<Arc<str>>,
    cmdline: Option<Arc<str>>,
    class: Class,
    label: Arc<str>,
    app_name: Arc<str>,
    /// Flags that depend only on the program (`TempDirExe`, `KnownBadName`, `SuspiciousSpawn`).
    static_flags: Vec<Flag>,
    /// What was read above no longer needs a second look. See `sample_impl`.
    settled: bool,
    last_cpu: u64,
    cpu_now: f32,
    /// Sampler timestamp when a visible window of this process first became unresponsive (`None` if responsive).
    hung_since: Option<f64>,
    /// Strictly increasing by timestamp (`CHECKPOINT_SECS` spacing, up to 10 minutes).
    checkpoints: VecDeque<Checkpoint>,
    seen: u64,
}

impl Tracked {
    /// First checkpoint within `window` seconds of `now`, located in O(log N) via `partition_point`.
    #[inline]
    fn checkpoint_for(&self, now: f64, window: f64) -> Option<&Checkpoint> {
        let cutoff = now - window - 0.5;
        let idx = self.checkpoints.partition_point(|cp| cp.ts < cutoff);
        self.checkpoints
            .get(idx)
            .or_else(|| self.checkpoints.back())
    }

    /// Average cores over the last `window` seconds of observed history (shorter if we have less).
    #[inline]
    fn avg_cores(&self, now: f64, cpu: u64, window: f64) -> f32 {
        match self.checkpoint_for(now, window) {
            Some(cp) if now - cp.ts >= 1.0 => {
                (cpu.saturating_sub(cp.cpu) as f64 / 1e7 / (now - cp.ts)) as f32
            }
            _ => self.cpu_now,
        }
    }

    #[inline]
    fn private_delta(&self, now: f64, private: u64, window: f64) -> i64 {
        let cutoff = now - window - 0.5;
        let idx = self.checkpoints.partition_point(|cp| cp.ts < cutoff);
        self.checkpoints
            .get(idx)
            .map_or(0, |cp| private as i64 - cp.commit as i64)
    }

    /// Sustained handle growth over `window` seconds; returns `0` until at least 90% of `window` has been
    /// observed so newly started browsers, IDEs, and games never trigger false-positive leak alerts.
    #[inline]
    fn handle_delta(&self, now: f64, handles: u32, window: f64) -> i64 {
        let cutoff = now - window - 0.5;
        let idx = self.checkpoints.partition_point(|cp| cp.ts < cutoff);
        self.checkpoints
            .get(idx)
            .filter(|cp| now - cp.ts >= window * 0.9)
            .and_then(|cp| cp.handles)
            .map_or(0, |base| i64::from(handles) - i64::from(base))
    }

    /// Sustained thread growth over `window` seconds; returns `0` until at least 90% of `window` has been observed.
    #[inline]
    fn thread_delta(&self, now: f64, threads: u32, window: f64) -> i64 {
        let cutoff = now - window - 0.5;
        let idx = self.checkpoints.partition_point(|cp| cp.ts < cutoff);
        self.checkpoints
            .get(idx)
            .filter(|cp| now - cp.ts >= window * 0.9)
            .map_or(0, |cp| threads as i64 - cp.threads as i64)
    }

    /// Total I/O delta over `window` seconds, returning `Some` only once at least 90% of `window` has been observed.
    #[inline]
    fn io_delta_full_window(&self, now: f64, io_total: u64, window: f64) -> Option<u64> {
        let cutoff = now - window - 0.5;
        let idx = self.checkpoints.partition_point(|cp| cp.ts < cutoff);
        let cp = self.checkpoints.get(idx)?;
        if now - cp.ts >= window * 0.9 {
            io_total.checked_sub(cp.io_total?)
        } else {
            None
        }
    }
}

/// Per-group history kept across ticks.
#[derive(Debug, Default)]
struct GroupHist {
    cpu: VecDeque<f32>,
    last_seen: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Agent(usize),
    Game(usize),
    App(usize),
    System,
}

/// System-wide memory detail, collected only when a caller asks for it.
#[derive(Debug)]
struct MemoryDetail {
    collector: crate::memory::Collector,
    history: crate::memory::History,
}

#[derive(Debug)]
pub struct Sampler {
    snap: Snapshotter,
    memory: Option<MemoryDetail>,
    cores: CoreSampler,
    cpu_total: CpuTotal,
    gpu: Option<GpuSampler>,
    sessions: ClaudeSessions,
    tracked: HashMap<(u32, i64), Tracked>,
    group_hist: HashMap<u64, GroupHist>,
    interner: StrPool,
    totals: [VecDeque<f32>; 4],
    thresholds: Thresholds,
    start: Instant,
    last: Option<Instant>,
    tick: u64,
    self_pid: u32,
    logical_cpus: u32,
    system_root: Option<String>,
    #[cfg(windows)]
    dos_map: Vec<(String, char)>,
    // Scratch reused every tick.
    keys: Vec<(u32, i64)>,
    raws: Vec<RawLite>,
    parent: Vec<Option<usize>>,
    roles: Vec<Role>,
    owner: Vec<Option<Owner>>,
    chain: Vec<usize>,
    index: HashMap<u32, usize>,
    hung_pids: HashSet<u32>,
    group_of_key: HashMap<u64, usize>,
    group_cpu_light: HashMap<u64, f32>,
    label_counts: HashMap<Arc<str>, u32>,
    scratch_flags: Vec<Flag>,
    group_flags_buf: Vec<Flag>,
    per_core_buf: Vec<f32>,
}

impl Sampler {
    pub fn new() -> Self {
        let logical_cpus = crate::sys::logical_cpus();
        Self {
            snap: Snapshotter::default(),
            memory: None,
            cores: CoreSampler::default(),
            cpu_total: CpuTotal::default(),
            gpu: GpuSampler::new(),
            sessions: ClaudeSessions::new(),
            tracked: HashMap::with_capacity(512),
            group_hist: HashMap::with_capacity(128),
            interner: StrPool::default(),
            totals: Default::default(),
            thresholds: Thresholds::default(),
            start: Instant::now(),
            last: None,
            tick: 0,
            self_pid: crate::own_pid(),
            logical_cpus,
            #[cfg(windows)]
            system_root: Some(crate::sys::system_root()),
            #[cfg(not(windows))]
            system_root: None,
            #[cfg(windows)]
            dos_map: dos_device_map(),
            keys: Vec::with_capacity(512),
            raws: Vec::with_capacity(512),
            parent: Vec::with_capacity(512),
            roles: Vec::with_capacity(512),
            owner: Vec::with_capacity(512),
            chain: Vec::with_capacity(32),
            index: HashMap::with_capacity(512),
            hung_pids: HashSet::with_capacity(16),
            group_of_key: HashMap::with_capacity(128),
            group_cpu_light: HashMap::with_capacity(128),
            label_counts: HashMap::with_capacity(64),
            scratch_flags: Vec::with_capacity(8),
            group_flags_buf: Vec::with_capacity(4),
            per_core_buf: Vec::with_capacity(logical_cpus as usize),
        }
    }

    /// Also collect system-wide memory detail each tick and publish it in [`Frame::memory`]. The
    /// window app, the terminal UI and `--bench` turn this on; one-shot commands do not.
    #[must_use]
    pub fn with_memory(mut self) -> Self {
        self.memory = Some(MemoryDetail {
            collector: crate::memory::Collector::new(),
            history: crate::memory::History::default(),
        });
        self
    }

    /// Take one full sample and build a `Frame`. The first call primes the rate counters and returns `None`.
    pub fn sample(&mut self) -> Option<Frame> {
        self.sample_impl(true)
    }

    /// Background tick when paused or minimized: keeps checkpoints, machine totals, and group sparklines
    /// warm without allocating UI `Frame` structures.
    pub fn sample_background(&mut self) {
        let _ = self.sample_impl(false);
    }

    fn sample_impl(&mut self, build_frame: bool) -> Option<Frame> {
        let t0 = Instant::now();
        // GPU counters first, so their (variable) collection time never lands inside the process-CPU interval.
        if let Some(g) = self.gpu.as_mut() {
            g.sample();
        }
        let gpu_cost = t0.elapsed();
        let mem = mem_stats();
        // Snapshot first so a refresh failure leaves CPU baselines untouched; sample machine CPU and
        // per-core totals immediately afterward so their deltas cover the same interval.
        let ts = Instant::now();
        if self.snap.refresh().is_err() {
            return None; // time base untouched: the next tick's dt still matches its CPU deltas
        }
        let cpu = self.cpu_total.sample();
        if build_frame {
            self.cores.sample(&mut self.per_core_buf);
        }
        let snap_cost = ts.elapsed();
        let thung = Instant::now();
        #[cfg(windows)]
        hung::collect_hung_pids(&mut self.hung_pids);
        let hung_cost = thung.elapsed();
        let dt = self
            .last
            .map_or(0.0, |l| ts.duration_since(l).as_secs_f64()) as f32;
        self.last = Some(ts);
        self.tick += 1;
        let tick = self.tick;
        let now_s = ts.duration_since(self.start).as_secs_f64();
        let (now_ft, ts_unix_ms) = wall_clock_now();

        // 1. Update tracked processes from the snapshot.
        self.keys.clear();
        self.raws.clear();
        self.index.clear();
        for p in self.snap.iter() {
            if p.pid == 0 {
                continue; // System Idle Process
            }
            let key = (p.pid, p.create_time);
            // Outside Windows a process can turn into another program, as a start script does when
            // it ends in `exec`, and keep its PID and start time. It is read again when its name
            // changes. A new one is read twice, because it may be on its way to another program or
            // have no arguments yet.
            #[cfg(windows)]
            let renamed = |_: &Tracked| false;
            #[cfg(not(windows))]
            let renamed = |t: &Tracked| *t.image != *p.name;
            let t = match self.tracked.entry(key) {
                Entry::Occupied(o) if o.get().settled && !renamed(o.get()) => o.into_mut(),
                entry => {
                    #[cfg(windows)]
                    let image: Arc<str> = if p.name_utf16.is_empty() {
                        self.interner
                            .intern(if p.pid == 4 { "System" } else { "?" })
                    } else {
                        let s = String::from_utf16_lossy(p.name_utf16);
                        self.interner.intern(&s)
                    };
                    #[cfg(windows)]
                    let mut d = details::query(p.pid, p.create_time);
                    #[cfg(windows)]
                    if d.exe_path.is_none() && p.pid > 4 {
                        // Fallback via `SystemProcessIdInformation` (no process handle required) so a
                        // process with a restrictive self-DACL cannot hide its path from anti-spoofing rules.
                        d.exe_path =
                            ntproc::image_path_by_pid(p.pid, &self.dos_map).filter(|path| {
                                !ntproc::is_kernel_image_label(p.ppid, p.session_id, &image, path)
                            });
                    }
                    #[cfg(not(windows))]
                    let (image, d) = (self.interner.intern(&p.name), details::query(p));
                    let facts = ProcFacts {
                        pid: p.pid,
                        parent_pid: p.ppid,
                        image: &image,
                        exe_path: d.exe_path.as_deref(),
                        cmdline: d.cmdline.as_deref(),
                        session_id: p.session_id,
                        system_root: self.system_root.as_deref(),
                        windows: crate::WINDOWS,
                    };
                    let class = classify(&facts);
                    #[cfg(not(windows))]
                    let class = crate::sys::platform_role(p, class);
                    let mut static_flags = Vec::new();
                    static_process_flags(&facts, &mut static_flags);
                    // A process born during the last interval did all its work inside it.
                    let age = ((now_ft - p.create_time).max(0) as f32) / 1e7;
                    let prior = if self.tick <= 1 || dt <= 0.0 {
                        p.cpu_time_100ns
                    } else if age <= dt {
                        0
                    } else {
                        p.cpu_time_100ns // existed before but unseen (pid race): no delta this tick
                    };
                    let label = self.interner.intern(&class.label);
                    let app_name = self.interner.intern(&class.app_name);
                    let read = Tracked {
                        label,
                        app_name,
                        image,
                        exe: d.exe_path,
                        cmdline: d.cmdline,
                        class,
                        static_flags,
                        settled: cfg!(windows),
                        last_cpu: prior,
                        cpu_now: 0.0,
                        hung_since: None,
                        checkpoints: VecDeque::new(),
                        seen: tick,
                    };
                    match entry {
                        Entry::Occupied(o) => {
                            let t = o.into_mut();
                            // Still the same process, so what it used so far stays.
                            *t = Tracked {
                                settled: true,
                                last_cpu: t.last_cpu,
                                hung_since: t.hung_since,
                                checkpoints: std::mem::take(&mut t.checkpoints),
                                ..read
                            };
                            t
                        }
                        Entry::Vacant(v) => {
                            let t = v.insert(read);
                            t.checkpoints.reserve_exact(CHECKPOINTS);
                            t
                        }
                    }
                }
            };
            t.seen = tick;
            t.cpu_now = if dt > 0.0 {
                (p.cpu_time_100ns.saturating_sub(t.last_cpu)) as f32 / 1e7 / dt
            } else {
                0.0
            };
            t.last_cpu = p.cpu_time_100ns;
            if self.hung_pids.contains(&p.pid) {
                t.hung_since.get_or_insert(now_s);
            } else {
                t.hung_since = None;
            }
            if t.checkpoints
                .back()
                .is_none_or(|cp| now_s - cp.ts >= CHECKPOINT_SECS)
            {
                if t.checkpoints.len() == CHECKPOINTS {
                    t.checkpoints.pop_front();
                }
                t.checkpoints.push_back(Checkpoint {
                    ts: now_s,
                    cpu: p.cpu_time_100ns,
                    commit: p.private_bytes,
                    handles: p.handles_available.then_some(p.handles),
                    threads: p.threads,
                    io_total: p
                        .io_available
                        .then(|| p.io_read_bytes.saturating_add(p.io_write_bytes)),
                });
            }
            self.index.insert(p.pid, self.keys.len());
            self.keys.push(key);
            self.raws.push(RawLite {
                pid: p.pid,
                ppid: p.ppid,
                create_time: p.create_time,
                cpu_time: p.cpu_time_100ns,
                ws: p.working_set,
                pws: p.private_working_set,
                commit: p.private_bytes,
                handles: p.handles,
                threads: p.threads,
                session: p.session_id,
                io_available: p.io_available,
                handles_available: p.handles_available,
                io_r: p.io_read_bytes,
                io_w: p.io_write_bytes,
            });
        }
        self.tracked.retain(|_, t| t.seen == tick);
        let tracked_ref = &self.tracked;
        self.sessions.retain(|key| tracked_ref.contains_key(&key));
        self.interner.prune_if_large();
        if tick == 1 {
            return None; // rates need two samples
        }

        #[cfg(unix)]
        let mem = crate::sys::with_process_counts(
            mem,
            self.raws.len(),
            self.raws.iter().map(|p| p.threads),
            self.raws.iter().map(|p| p.handles),
        );
        let n = self.raws.len();
        // 2. Valid parent links: parent alive and not younger than the child (pid reuse guard).
        self.parent.clear();
        self.parent.extend(self.raws.iter().map(|r| {
            let &pi = self.index.get(&r.ppid)?;
            (pi != self.index[&r.pid] && self.raws[pi].create_time <= r.create_time).then_some(pi)
        }));
        self.roles.clear();
        self.roles
            .extend(self.keys.iter().map(|k| self.tracked[k].class.role));

        // 3. Ownership.
        self.owner.clear();
        self.owner.resize(n, None);
        for i in 0..n {
            resolve_owner(
                i,
                &self.roles,
                &self.parent,
                &mut self.owner,
                &mut self.chain,
            );
        }

        // Record machine-wide history unconditionally so graphs stay continuous across pause/minimize.
        let gpu_totals = self
            .gpu
            .as_ref()
            .map(|g| g.totals.clone())
            .unwrap_or_default();
        let used = mem.phys_total.saturating_sub(mem.phys_avail);
        let points = [
            cpu,
            ratio(used, mem.phys_total),
            gpu_totals.util / 100.0,
            ratio(gpu_totals.vram_used, gpu_totals.vram_total),
        ];
        for (h, v) in self.totals.iter_mut().zip(points) {
            if h.len() == HISTORY {
                h.pop_front();
            }
            h.push_back(v);
        }
        // Memory detail too, from the same `MemStats` and process snapshot.
        let tmem = Instant::now();
        let memory = self.memory.as_mut().map(|m| {
            #[cfg(windows)]
            let compressed = crate::memory::compressed_bytes(&self.snap);
            #[cfg(not(windows))]
            let compressed = None;
            let detail = m.collector.collect(&mem, compressed);
            m.history.record(&detail);
            detail
        });
        let memory_cost = tmem.elapsed();

        // Fast background exit: update group CPU history without building any UI structs.
        if !build_frame {
            self.group_cpu_light.clear();
            for i in 0..n {
                let o = self.owner[i].unwrap_or(Owner::System);
                let (key, _) = group_key(o, &self.keys, &self.raws, &self.tracked);
                *self.group_cpu_light.entry(key).or_insert(0.0) +=
                    self.tracked[&self.keys[i]].cpu_now;
            }
            for (&key, &g_cpu) in &self.group_cpu_light {
                let h = self.group_hist.entry(key).or_default();
                if h.cpu.len() == HISTORY {
                    h.cpu.pop_front();
                }
                h.cpu.push_back(g_cpu);
                h.last_seen = tick;
            }
            self.group_hist.retain(|_, h| tick - h.last_seen < 120);
            return None;
        }

        // 4. Groups.
        #[cfg(windows)]
        let gpu_map = self.gpu.as_ref().map(|g| &g.per_pid);
        #[cfg(not(windows))]
        let gpu_map: Option<&HashMap<u32, GpuProc>> = None;
        let no_gpu = GpuProc::default();
        let mut groups: Vec<Group> = Vec::with_capacity(self.group_of_key.len().max(64));
        self.group_of_key.clear();
        let mut procs: Vec<Proc> = Vec::with_capacity(n);
        for i in 0..n {
            let r = &self.raws[i];
            let t = &self.tracked[&self.keys[i]];
            let o = self.owner[i].unwrap_or(Owner::System);
            let (key, kind) = group_key(o, &self.keys, &self.raws, &self.tracked);
            let gi = *self.group_of_key.entry(key).or_insert_with(|| {
                groups.push(new_group(
                    key,
                    kind,
                    o,
                    &self.keys,
                    &self.raws,
                    &self.tracked,
                    &mut self.sessions,
                ));
                groups.len() - 1
            });
            let gp = gpu_map.and_then(|m| m.get(&r.pid)).unwrap_or(&no_gpu);
            procs.push(Proc {
                pid: r.pid,
                ppid: r.ppid,
                create_time: r.create_time,
                group: gi,
                tree_parent: None,
                image: t.image.clone(),
                label: t.label.clone(),
                exe: t.exe.clone(),
                cmdline: t.cmdline.clone(),
                role: t.class.role,
                tool: t.class.tool,
                cpu: t.cpu_now,
                cpu_avg_10m: t.avg_cores(now_s, r.cpu_time, 600.0),
                mem: r.pws,
                commit: r.commit,
                working_set: r.ws,
                gpu: gp.util,
                gpu_engine: gp.engine,
                vram: gp.vram,
                vram_raw: gp.vram_raw,
                age_secs: ((now_ft - r.create_time).max(0) / 10_000_000) as u64,
                threads: r.threads,
                handles: r.handles,
                handle_delta_10m: if r.handles_available {
                    t.handle_delta(now_s, r.handles, 600.0)
                } else {
                    0
                },
                thread_delta_10m: t.thread_delta(now_s, r.threads, 600.0),
                io_available: r.io_available,
                handles_available: r.handles_available,
                io_read: r.io_r,
                io_write: r.io_w,
                orphaned: r.ppid != 0 && self.parent[i].is_none() && r.pid != 4,
                hung_secs: t
                    .hung_since
                    .map_or(0, |t0| (now_s - t0).max(0.0).round() as u64),
                flags: Vec::new(),
                worst: None,
            });
            groups[gi].members.push(i);
        }
        for i in 0..n {
            if let Some(p) = self.parent[i]
                && procs[p].group == procs[i].group
            {
                procs[i].tree_parent = Some(p);
            }
        }

        // 5. Flags. Only watchers read `same_label_count`, so skip hashing non-watcher labels.
        self.label_counts.clear();
        for p in &procs {
            if p.tool == ToolKind::Watcher {
                *self.label_counts.entry(p.label.clone()).or_insert(0) += 1;
            }
        }
        let th = self.thresholds;
        let mut alerts: Vec<Alert> = Vec::new();
        for i in 0..n {
            let t = &self.tracked[&self.keys[i]];
            let g = &groups[procs[i].group];
            let p = &procs[i];
            self.scratch_flags.clear();
            let same_label_count = if p.tool == ToolKind::Watcher {
                self.label_counts.get(&p.label).copied().unwrap_or(1)
            } else {
                1
            };
            dynamic_process_flags(
                &FlagInput {
                    facts: ProcFacts {
                        pid: p.pid,
                        parent_pid: p.ppid,
                        image: &t.image,
                        exe_path: t.exe.as_deref(),
                        cmdline: t.cmdline.as_deref(),
                        session_id: self.raws[i].session,
                        system_root: self.system_root.as_deref(),
                        windows: crate::WINDOWS,
                    },
                    class: &t.class,
                    owner: g.kind,
                    owner_alive: true,
                    orphaned: p.orphaned,
                    age_secs: p.age_secs,
                    cpu_cores_now: p.cpu,
                    // Unused by current rules; avoids an O(N·log K) scan every tick.
                    cpu_cores_avg_1m: 0.0,
                    cpu_cores_avg_10m: p.cpu_avg_10m,
                    private_bytes: p.commit,
                    private_delta_10m: t.private_delta(now_s, p.commit, 600.0),
                    gpu_pct: p.gpu.unwrap_or_default(),
                    same_label_count,
                    logical_cpus: self.logical_cpus,
                    handle_count: p.handles,
                    handle_delta_10m: p.handle_delta_10m,
                    thread_count: p.threads,
                    thread_delta_10m: p.thread_delta_10m,
                    io_delta_10m: if !p.io_available {
                        None
                    } else {
                        t.io_delta_full_window(now_s, p.io_read.saturating_add(p.io_write), 600.0)
                    },
                    hung_secs: p.hung_secs,
                },
                &th,
                &mut self.scratch_flags,
            );
            if !t.static_flags.is_empty() {
                self.scratch_flags.extend(t.static_flags.iter().cloned());
            }
            if !self.scratch_flags.is_empty() {
                let worst = self.scratch_flags.iter().map(|f| f.severity).max();
                let gi = p.group;
                let age = p.age_secs;
                for f in &self.scratch_flags {
                    alerts.push(Alert {
                        severity: f.severity,
                        group: gi,
                        proc_: Some(i),
                        flag: f.clone(),
                        count: 1,
                        max_age_secs: age,
                    });
                }
                let pm = &mut procs[i];
                pm.flags = self.scratch_flags.clone();
                pm.worst = worst;
            }
        }

        // 6. Group totals, history, group flags.
        for (gi, g) in groups.iter_mut().enumerate() {
            let mut watchers = 0;
            for &m in &g.members {
                let p = &procs[m];
                g.cpu += p.cpu;
                g.cpu_avg_10m += p.cpu_avg_10m;
                g.mem += p.mem;
                g.commit += p.commit;
                // The busiest observed member. Peaks on unrelated engines are not additive.
                if let Some(util) = p.gpu {
                    g.gpu = Some(g.gpu.unwrap_or_default().max(util));
                }
                match p.vram {
                    Some(v) => g.vram += v,
                    None if p.vram_raw > 0 => g.vram_unknown = true,
                    None => {}
                }
                if p.tool == ToolKind::Watcher {
                    watchers += 1;
                }
                g.worst = g.worst.max(p.worst);
            }
            if let Some(name) = host_subtitle(g, &procs) {
                g.subtitle = name;
            }
            let h = self.group_hist.entry(g.key).or_default();
            if h.cpu.len() == HISTORY {
                h.cpu.pop_front();
            }
            h.cpu.push_back(g.cpu);
            h.last_seen = tick;
            g.spark = h.cpu.iter().copied().collect();
            self.group_flags_buf.clear();
            group_flags(
                &GroupFlagInput {
                    owner: g.kind,
                    name: &g.title,
                    process_count: g.members.len() as u32,
                    watcher_count: watchers,
                    cpu_cores_avg_10m: g.cpu_avg_10m,
                    private_bytes: g.commit,
                    logical_cpus: self.logical_cpus,
                },
                &th,
                &mut self.group_flags_buf,
            );
            for f in &self.group_flags_buf {
                alerts.push(Alert {
                    severity: f.severity,
                    group: gi,
                    proc_: None,
                    flag: f.clone(),
                    count: 1,
                    max_age_secs: 0,
                });
            }
            g.worst = g
                .worst
                .max(self.group_flags_buf.iter().map(|f| f.severity).max());
            if !self.group_flags_buf.is_empty() {
                g.flags = self.group_flags_buf.clone();
            }
        }
        self.group_hist.retain(|_, h| tick - h.last_seen < 120);
        sort_alerts(&mut alerts, &procs, &groups);
        let alerts = aggregate_alerts(alerts, &procs, &groups);

        // 7. Publish frame.
        let charged: f32 = procs.iter().map(|p| p.cpu).sum();
        let unattributed = (cpu * self.logical_cpus as f32 - charged).max(0.0);
        let me = self.index.get(&self.self_pid).map(|&i| &procs[i]);

        Some(Frame {
            seq: tick,
            ts_unix_ms,
            logical_cpus: self.logical_cpus,
            cpu,
            per_core: self.per_core_buf.clone(),
            mem,
            gpu: gpu_totals,
            history: Totals {
                cpu: self.totals[0].iter().copied().collect(),
                ram: self.totals[1].iter().copied().collect(),
                gpu: self.totals[2].iter().copied().collect(),
                vram: self.totals[3].iter().copied().collect(),
            },
            // Averaged: per-tick CPU time moves in 15.6 ms clock quanta, so one tick reads 0 or 1.6%.
            self_cpu: me.map_or(0.0, |p| p.cpu_avg_10m),
            self_mem: me.map_or(0, |p| p.mem),
            groups,
            procs,
            alerts,
            sample_cost: t0.elapsed(),
            gpu_cost,
            snap_cost,
            hung_cost,
            memory_cost,
            unattributed,
            memory: memory.zip(self.memory.as_ref()).map(|(detail, m)| {
                Arc::new(crate::memory::Snapshot {
                    detail,
                    history: m.history.publish(),
                })
            }),
        })
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy)]
struct RawLite {
    pid: u32,
    ppid: u32,
    create_time: i64,
    cpu_time: u64,
    ws: u64,
    pws: u64,
    commit: u64,
    handles: u32,
    threads: u32,
    session: u32,
    io_available: bool,
    handles_available: bool,
    io_r: u64,
    io_w: u64,
}

fn ratio(a: u64, b: u64) -> f32 {
    if b == 0 {
        0.0
    } else {
        (a as f64 / b as f64) as f32
    }
}

fn wall_clock_now() -> (i64, i64) {
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ft = ((d.as_secs() + EPOCH_DIFF_SECS) * 10_000_000 + d.subsec_nanos() as u64 / 100) as i64;
    let unix_ms = (d.as_secs() * 1000 + d.subsec_millis() as u64) as i64;
    (ft, unix_ms)
}

/// Priority order among alerts of equal severity so security anomalies, hung apps, and genuine hogs outrank idle orphans.
fn flag_priority(code: FlagCode) -> u8 {
    match code {
        FlagCode::SuspiciousSpawn | FlagCode::KnownBadName => 10,
        FlagCode::Runaway | FlagCode::Hung => 8,
        FlagCode::MemoryHog => 7,
        FlagCode::MemoryGrowth | FlagCode::HandleLeak | FlagCode::ThreadLeak => 6,
        FlagCode::UnexpectedGpu => 5,
        FlagCode::LeakedWatcher => 4,
        FlagCode::Orphan => 3,
        FlagCode::Swarm => 2,
        FlagCode::TempDirExe => 1,
    }
}

fn alert_impact(a: &Alert, procs: &[Proc], groups: &[Group]) -> f64 {
    match (a.flag.code, a.proc_) {
        (FlagCode::MemoryHog | FlagCode::MemoryGrowth, Some(p)) => procs[p].commit as f64,
        (FlagCode::HandleLeak, Some(p)) => procs[p].handles as f64,
        (FlagCode::ThreadLeak, Some(p)) => procs[p].threads as f64,
        (FlagCode::Hung, Some(p)) => procs[p].hung_secs as f64 + procs[p].cpu_avg_10m as f64 * 10.0,
        (FlagCode::UnexpectedGpu, Some(p)) => procs[p].gpu.unwrap_or_default() as f64,
        (_, Some(p)) => procs[p].cpu_avg_10m as f64,
        (_, None) => groups[a.group].cpu_avg_10m as f64,
    }
}

fn sort_alerts(alerts: &mut [Alert], procs: &[Proc], groups: &[Group]) {
    alerts.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| flag_priority(b.flag.code).cmp(&flag_priority(a.flag.code)))
            .then_with(|| alert_impact(b, procs, groups).total_cmp(&alert_impact(a, procs, groups)))
            .then_with(|| b.max_age_secs.cmp(&a.max_age_secs))
            .then_with(|| {
                let pa = a.proc_.map_or(u32::MAX, |i| procs[i].pid);
                let pb = b.proc_.map_or(u32::MAX, |i| procs[i].pid);
                pa.cmp(&pb)
            })
    });
}

/// Who is charged for process `i`: the nearest Agent/Game ancestor-or-self; else the topmost
/// non-launcher ancestor below a launcher ("app root"); System processes go to Windows.
/// Iterative with memoisation, so deep chains cost O(depth) once.
fn resolve_owner(
    i: usize,
    roles: &[Role],
    parent: &[Option<usize>],
    memo: &mut [Option<Owner>],
    chain: &mut Vec<usize>,
) -> Owner {
    chain.clear();
    let mut cur = i;
    let result = loop {
        if let Some(o) = memo[cur] {
            break o;
        }
        // `Err(next)` = inherit the owner of `next`.
        let step: Result<Owner, usize> = match (roles[cur], parent[cur]) {
            (Role::Agent(_), _) => Ok(Owner::Agent(cur)),
            (Role::Game, _) => Ok(Owner::Game(cur)),
            (Role::System, _) => Ok(Owner::System),
            // A launcher started by real work (conhost under pwsh, a terminal under an agent) is charged to
            // that work; one started by other plumbing heads its own group ("Windows Terminal", "Service Host").
            (Role::Launcher, Some(p))
                if matches!(roles[p], Role::Plain | Role::Agent(_) | Role::Game) =>
            {
                Err(p)
            }
            (Role::Launcher, _) => Ok(Owner::App(cur)),
            (Role::Plain, None) => Ok(Owner::App(cur)),
            // Work started by OS plumbing (a launcher, or a System process such as WmiPrvSE or dllhost) is its own
            // app root: it must never disappear into the Windows group.
            (Role::Plain, Some(p)) if matches!(roles[p], Role::Launcher | Role::System) => {
                Ok(Owner::App(cur))
            }
            (Role::Plain, Some(p)) => Err(p),
        };
        match step {
            Ok(o) => {
                memo[cur] = Some(o);
                break o;
            }
            Err(next) => {
                chain.push(cur);
                if chain.len() >= roles.len() {
                    break Owner::App(cur); // equal start times can still form a cycle
                }
                cur = next;
            }
        }
    };
    for &c in chain.iter() {
        memo[c] = Some(result);
    }
    result
}

/// Collapse alerts with the same rule and subject label ("36 copies of tail -F worker.log") into one entry
/// that keeps the first (highest-impact) instance, total count, and maximum age across collapsed copies.
/// Input must already be sorted.
fn aggregate_alerts(alerts: Vec<Alert>, procs: &[Proc], groups: &[Group]) -> Vec<Alert> {
    // A group-level alert adds nothing when one of its members already carries an alert at least as severe
    // (the group row still shows its own flags).
    let mut member_worst: HashMap<usize, Severity> = HashMap::new();
    for a in alerts.iter().filter(|a| a.proc_.is_some()) {
        let e = member_worst.entry(a.group).or_insert(a.severity);
        *e = (*e).max(a.severity);
    }
    let mut out: Vec<Alert> = Vec::with_capacity(alerts.len());
    // Keyed per group: the same label in two different agent sessions stays two alerts.
    let mut seen: HashMap<(FlagCode, Severity, usize, Arc<str>), usize> =
        HashMap::with_capacity(alerts.len());
    for a in alerts {
        if a.proc_.is_none() && member_worst.get(&a.group).is_some_and(|&w| w >= a.severity) {
            continue;
        }
        let subject = a
            .proc_
            .map_or_else(|| groups[a.group].title.clone(), |p| procs[p].label.clone());
        match seen.entry((a.flag.code, a.severity, a.group, subject)) {
            Entry::Occupied(o) => {
                let entry = &mut out[*o.get()];
                entry.count += 1;
                entry.max_age_secs = entry.max_age_secs.max(a.max_age_secs);
            }
            Entry::Vacant(v) => {
                v.insert(out.len());
                out.push(a);
            }
        }
    }
    for a in &mut out {
        if a.count > 1 {
            refine_aggregated_reason(a);
        }
    }
    out
}

/// Polish aggregated alert reason strings: replace single-instance `up X` with `up to <max_age>` and
/// remove redundant `, N copies` when the UI/CLI already prefixes `N×`.
fn refine_aggregated_reason(a: &mut Alert) {
    if a.flag.code == FlagCode::LeakedWatcher {
        // Strip trailing ", N copies" because "N× <label>" already shows the exact count.
        if let Some(idx) = a.flag.reason.rfind(", ")
            && a.flag.reason[idx + 2..].ends_with(" copies")
        {
            a.flag.reason.truncate(idx);
        }
    }
    if a.max_age_secs > 0 && matches!(a.flag.code, FlagCode::Orphan | FlagCode::LeakedWatcher) {
        let max_dur = fmt_short_duration(a.max_age_secs);
        if let Some(idx) = a.flag.reason.find("up ") {
            let tail = &a.flag.reason[idx..];
            let end = tail.find(',').map_or(a.flag.reason.len(), |c| idx + c);
            a.flag
                .reason
                .replace_range(idx..end, &format!("up to {max_dur}"));
        }
    }
}

fn fmt_short_duration(secs: u64) -> String {
    if secs >= 3600 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 || h >= 10 {
            format!("{h} h")
        } else {
            format!("{h} h {m} min")
        }
    } else if secs >= 60 {
        format!("{} min", secs / 60)
    } else {
        format!("{secs} s")
    }
}

fn hash_of(parts: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

fn group_key(
    o: Owner,
    keys: &[(u32, i64)],
    raws: &[RawLite],
    tracked: &HashMap<(u32, i64), Tracked>,
) -> (u64, OwnerKind) {
    match o {
        Owner::Agent(i) => (hash_of(("agent", keys[i])), OwnerKind::Agent),
        Owner::Game(i) => {
            let t = &tracked[&keys[i]];
            let title = t.class.game_title.as_deref().unwrap_or(&t.app_name);
            (hash_of(("game", title)), OwnerKind::Game)
        }
        Owner::App(i) => {
            let t = &tracked[&keys[i]];
            let kind = match (t.class.role, raws[i].session) {
                // OS launchers (winlogon, sihost, per-user svchost, RuntimeBroker, explorer, conhost) stay
                // under Windows regardless of session; only user-facing terminal apps stay under Apps.
                (Role::Launcher, _) if t.app_name.as_ref() != "Windows Terminal" => {
                    OwnerKind::System
                }
                (_, 0) => OwnerKind::Background,
                _ => OwnerKind::App,
            };
            (hash_of(("app", kind as u8, &*t.app_name)), kind)
        }
        Owner::System => (hash_of(SYSTEM_NAME), OwnerKind::System),
    }
}

/// A display hint for a generic script host. Only use the sampled tree
/// (already checked for PID reuse), never arguments or a window title.
/// Keep the group key, title, membership and action scope exactly as sampled.
fn host_subtitle(g: &Group, procs: &[Proc]) -> Option<Arc<str>> {
    fn stem(image: &str) -> &str {
        match image.rsplit_once('.') {
            Some((name, ext)) if ext.eq_ignore_ascii_case("exe") => name,
            _ => image,
        }
    }
    fn host(name: &str) -> bool {
        [
            "wscript",
            "cscript",
            "cmd",
            "pwsh",
            "powershell",
            "piro",
            "sh",
            "bash",
            "dash",
            "zsh",
            "fish",
            "nu",
        ]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(name))
    }
    if g.members.len() < 2
        || !matches!(g.kind, OwnerKind::App | OwnerKind::Background)
        || g.agent.is_some()
        || !g.subtitle.is_empty()
        || !host(&g.title)
    {
        return None;
    }
    let mut root = None;
    let mut worker: Option<&str> = None;
    for &i in &g.members {
        let p = procs.get(i)?;
        let name = stem(&p.image);
        let Some(parent) = p.tree_parent else {
            // Two independent shells can share a group. Never label both
            // with one job's name, even if the other looks idle.
            if root.is_some() || !name.eq_ignore_ascii_case(&g.title) {
                return None;
            }
            root = Some(i);
            continue;
        };
        let parent = procs.get(parent)?;
        if parent.group != p.group {
            return None;
        }
        if !host(stem(&parent.image))
            || host(name)
            || name.eq_ignore_ascii_case("conhost")
            || name.eq_ignore_ascii_case("OpenConsole")
        {
            continue;
        }
        // Ignore a worker's own tools. Several distinct jobs in a
        // pipeline have no single representative.
        if worker.is_some_and(|seen| seen != name) {
            return None;
        }
        worker = Some(name);
    }
    root?;
    let name = worker?;
    if name.is_empty()
        || name.contains(['/', '\\', ':', '\u{061c}'])
        || crate::fmt::sanitize_meta(name, 48) != name
    {
        return None;
    }
    Some(Arc::from(name))
}

fn new_group(
    key: u64,
    kind: OwnerKind,
    o: Owner,
    keys: &[(u32, i64)],
    raws: &[RawLite],
    tracked: &HashMap<(u32, i64), Tracked>,
    sessions: &mut ClaudeSessions,
) -> Group {
    let (agent, title, subtitle): (Option<AgentKind>, String, String) = match o {
        Owner::Agent(i) => {
            let t = &tracked[&keys[i]];
            let kind = match t.class.role {
                Role::Agent(k) => k,
                _ => AgentKind::OtherAi,
            };
            // "Codex app-server daemon", "Antigravity conv 1a2b3c4d"; Claude Code sessions use their name.
            let mut title = match &t.class.agent_detail {
                Some(d) => format!("{} {d}", agent_name(kind)),
                None => agent_name(kind).to_string(),
            };
            let mut sub = String::new();
            let is_desktop = t
                .class
                .agent_detail
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case("desktop"));
            if kind == AgentKind::ClaudeCode
                && !is_desktop
                && let Some(s) = sessions.get(raws[i].pid, raws[i].create_time)
            {
                if let Some(n) = &s.name {
                    title.clone_from(n);
                }
                if let Some(c) = &s.cwd {
                    sub = tail_path(c, 2);
                }
                if let Some(st) = &s.status {
                    sub = if sub.is_empty() {
                        st.clone()
                    } else {
                        format!("{st} · {sub}")
                    };
                }
            }
            // Disambiguate multiple unnamed agent instances (e.g. two bare Antigravity or Codex daemons).
            if sub.is_empty() {
                sub = format!("PID {}", raws[i].pid);
            }
            (Some(kind), title, sub)
        }
        Owner::Game(i) => {
            let t = &tracked[&keys[i]];
            (
                None,
                t.class
                    .game_title
                    .clone()
                    .unwrap_or_else(|| t.app_name.to_string()),
                String::new(),
            )
        }
        Owner::App(i) => (None, tracked[&keys[i]].app_name.to_string(), String::new()),
        Owner::System => (
            None,
            SYSTEM_NAME.to_string(),
            if cfg!(windows) {
                "kernel, drivers, security, desktop"
            } else {
                "init, service managers, kernel threads"
            }
            .to_string(),
        ),
    };
    Group {
        key,
        kind,
        agent,
        title: Arc::from(title),
        subtitle: Arc::from(subtitle),
        members: Vec::new(),
        cpu: 0.0,
        cpu_avg_10m: 0.0,
        mem: 0,
        commit: 0,
        gpu: None,
        vram: 0,
        vram_unknown: !cfg!(windows),
        spark: Arc::from([]),
        flags: Vec::new(),
        worst: None::<Severity>,
    }
}

pub fn agent_name(k: AgentKind) -> &'static str {
    match k {
        AgentKind::ClaudeCode => "Claude",
        AgentKind::Antigravity => "Antigravity",
        AgentKind::Codex => "Codex",
        AgentKind::MistralVibe => "Vibe",
        AgentKind::GeminiCli => "Gemini CLI",
        AgentKind::Cursor => "Cursor",
        AgentKind::LocalModel => "Local model",
        AgentKind::OtherAi => "AI agent",
    }
}

fn tail_path(p: &str, n: usize) -> String {
    let parts: Vec<&str> = p.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    let k = parts.len().saturating_sub(n);
    let sep = if p.starts_with('/') { "/" } else { "\\" };
    let tail = parts[k..].join(sep);
    if k > 0 {
        format!("…{sep}{tail}")
    } else {
        tail
    }
}

/// Run the sampler loop until the receiver's sender is dropped. Publishes each frame into `slot` and calls
/// `notify` (which requests a UI repaint). Ticks are scheduled on a fixed cadence, not "sleep after work".
pub fn run(
    slot: Arc<Mutex<Option<Arc<Frame>>>>,
    commands: Receiver<Command>,
    notify: impl Fn(),
    mut interval: Duration,
) {
    let mut s = Sampler::new().with_memory();
    let _ = s.sample();
    std::thread::sleep(Duration::from_millis(250));
    let mut next = Instant::now();
    let mut paused = false;
    let mut minimized = false;
    let mut force_publish = false;
    loop {
        if (paused || minimized) && !force_publish {
            s.sample_background();
        } else {
            force_publish = false;
            if let Some(f) = s.sample() {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
                notify();
            }
        }
        let step = if minimized {
            interval.max(Duration::from_secs(2))
        } else {
            interval
        };
        next += step;
        let now = Instant::now();
        if next < now {
            next = now; // fell behind (system was suspended): don't burst
        }
        // Sleep until the next tick. Interval changes, un-pausing, un-minimizing, or RefreshNow take effect at once.
        loop {
            match commands.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(Command::SetInterval(d)) => {
                    interval = d;
                    next = Instant::now();
                    break;
                }
                Ok(Command::SetPaused(p)) => {
                    let resuming = paused && !p;
                    paused = p;
                    if resuming && !minimized {
                        next = Instant::now();
                        break;
                    }
                }
                Ok(Command::SetMinimized(m)) => {
                    let restoring = minimized && !m;
                    minimized = m;
                    if restoring && !paused {
                        next = Instant::now();
                        break;
                    }
                }
                Ok(Command::RefreshNow) => {
                    if !minimized {
                        force_publish = true;
                        next = Instant::now();
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_that_becomes_another_program_is_read_again() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};

        // Each step answers, so a sample is taken only once the program it names is running.
        let script = "echo first; read go; exec sh -c 'echo second; read go; exec cat -u' renamed";
        let mut child = Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut sampler = Sampler::new();
        let mut look = || {
            sampler.sample_background();
            let mut found = sampler.tracked.iter().filter(|(k, _)| k.0 == child.id());
            let (key, t) = found.next().unwrap();
            assert!(found.next().is_none());
            let cmdline = t.cmdline.as_deref().unwrap().to_string();
            let first = t.checkpoints.front().unwrap().ts;
            (*key, first, t.image.to_string(), cmdline)
        };

        // The arguments of a new process can still be empty when `spawn` returns.
        assert_eq!(output.next().unwrap().unwrap(), "first");
        let (key, first, image, cmdline) = look();
        assert_eq!(image, "sh");
        assert!(!cmdline.ends_with("renamed"), "{cmdline}");

        // The name stays the same, so only the second look at a new process can tell.
        writeln!(input, "go").unwrap();
        assert_eq!(output.next().unwrap().unwrap(), "second");
        let (same, _, image, cmdline) = look();
        assert_eq!((same, &*image), (key, "sh"));
        assert!(cmdline.ends_with("renamed"), "{cmdline}");

        writeln!(input, "go\nthird").unwrap();
        assert_eq!(output.next().unwrap().unwrap(), "third");
        // It is still the same process, so its history goes on.
        assert_eq!(look(), (key, first, "cat".into(), "cat -u".into()));

        drop(input);
        child.wait().unwrap();
    }

    #[test]
    fn owner_is_nearest_agent_then_app_root_below_launcher() {
        let roles = [
            Role::Launcher,
            Role::Launcher,
            Role::Plain,
            Role::Agent(AgentKind::ClaudeCode),
            Role::Plain,
            Role::Plain,
            Role::Plain,
            Role::Agent(AgentKind::Codex),
            Role::Plain,
            Role::Plain,
            Role::Plain,
            Role::Plain,
            Role::System,
            Role::Launcher,
            Role::Launcher,
            Role::Plain,
        ];
        let parent = [
            None,
            Some(0),
            Some(1),
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(3),
            Some(7),
            Some(0),
            Some(9),
            None,
            Some(0),
            Some(6),
            Some(0),
            Some(12),
        ];
        let mut memo = vec![None; roles.len()];
        let mut chain = Vec::new();
        let o: Vec<Owner> = (0..roles.len())
            .map(|i| resolve_owner(i, &roles, &parent, &mut memo, &mut chain))
            .collect();
        assert_eq!(
            o[6],
            Owner::Agent(3),
            "script charged to its claude session"
        );
        assert_eq!(o[4], Owner::Agent(3));
        assert_eq!(o[7], Owner::Agent(7), "nested agent owns itself");
        assert_eq!(o[8], Owner::Agent(7), "cargo charged to codex, not claude");
        assert_eq!(o[2], Owner::App(2), "terminal shell is an app root");
        assert_eq!(
            o[1],
            Owner::App(1),
            "launcher's own cost goes to its own app group"
        );
        assert_eq!(
            o[10],
            Owner::App(9),
            "firefox child rolls up to the firefox root"
        );
        assert_eq!(o[11], Owner::App(11), "orphan heads its own group");
        assert_eq!(o[12], Owner::System);
        assert_eq!(
            o[13],
            Owner::Agent(3),
            "conhost under script is charged to the claude session"
        );
        assert_eq!(
            o[14],
            Owner::App(14),
            "a launcher started by plumbing heads its own group"
        );
        assert_eq!(
            o[15],
            Owner::App(15),
            "work spawned by a System process is visible, not hidden in Windows"
        );
    }

    #[test]
    fn tail_path_keeps_last_components() {
        assert_eq!(tail_path(r"C:\Users\me\work\project", 2), r"…\work\project");
        assert_eq!(tail_path("C:/a", 2), r"C:\a");
    }

    #[test]
    fn rolling_average_uses_observed_history() {
        let mut t = Tracked {
            image: Arc::from("x.exe"),
            exe: None,
            cmdline: None,
            class: classify(&ProcFacts {
                pid: 1,
                parent_pid: 0,
                image: "x.exe",
                exe_path: None,
                cmdline: None,
                session_id: 1,
                system_root: None,
                windows: true,
            }),
            label: Arc::from("x"),
            app_name: Arc::from("x"),
            static_flags: Vec::new(),
            settled: true,
            last_cpu: 0,
            cpu_now: 0.25,
            hung_since: None,
            checkpoints: VecDeque::new(),
            seen: 0,
        };
        assert_eq!(
            t.avg_cores(0.0, 0, 600.0),
            0.25,
            "no history: falls back to now"
        );
        t.checkpoints.push_back(Checkpoint {
            ts: 0.0,
            cpu: 0,
            commit: 1000,
            handles: Some(100),
            threads: 4,
            io_total: Some(500),
        });
        t.checkpoints.push_back(Checkpoint {
            ts: 10.0,
            cpu: 10 * 10_000_000,
            commit: 2000,
            handles: Some(180),
            threads: 12,
            io_total: Some(500),
        });
        let cpu_now = 10 * 10_000_000 + 15 * 10_000_000;
        assert!((t.avg_cores(20.0, cpu_now, 600.0) - 1.25).abs() < 1e-4);
        assert!((t.avg_cores(20.0, cpu_now, 10.0) - 1.5).abs() < 1e-4);
        assert_eq!(t.private_delta(20.0, 5000, 600.0), 4000);
        // Handle/thread/IO deltas require >= 90% of the 600 s window before reporting sustained growth.
        assert_eq!(t.handle_delta(20.0, 350, 600.0), 0);
        assert_eq!(t.thread_delta(20.0, 44, 600.0), 0);
        assert_eq!(t.io_delta_full_window(20.0, 500, 600.0), None);
        assert_eq!(t.handle_delta(600.0, 350, 600.0), 250);
        assert_eq!(t.thread_delta(600.0, 44, 600.0), 40);
        assert_eq!(t.io_delta_full_window(600.0, 500, 600.0), Some(0));
        assert_eq!(t.io_delta_full_window(600.0, 100, 600.0), None);
        t.checkpoints[0].io_total = None;
        assert_eq!(t.io_delta_full_window(600.0, 500, 600.0), None);

        // Interning shares a single allocation for identical strings.
        let mut pool = StrPool::default();
        let a = pool.intern("svchost.exe");
        let b = pool.intern("svchost.exe");
        assert!(Arc::ptr_eq(&a, &b));
    }

    fn test_proc(pid: u32, group: usize, label: &str) -> Proc {
        Proc {
            pid,
            ppid: 1,
            create_time: pid as i64,
            group,
            tree_parent: None,
            image: Arc::from("x.exe"),
            label: Arc::from(label),
            exe: None,
            cmdline: None,
            role: Role::Plain,
            tool: ToolKind::Watcher,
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
            orphaned: true,
            hung_secs: 0,
            flags: Vec::new(),
            worst: None,
        }
    }

    fn test_group(title: &str) -> Group {
        let mut g = new_group(
            0,
            OwnerKind::App,
            Owner::System,
            &[],
            &[],
            &HashMap::new(),
            &mut ClaudeSessions::new(),
        );
        g.title = Arc::from(title);
        g
    }

    #[test]
    fn script_host_hint_is_unambiguous_and_uses_no_arguments() {
        let mut group = test_group("wscript");
        group.subtitle = Arc::from("");
        let mut procs = vec![];
        for (image, parent) in [
            ("WScript.EXE", None),
            ("pwsh.exe", Some(0)),
            ("conhost.exe", Some(1)),
            ("encoder.exe", Some(1)),
            ("plugin.exe", Some(3)),
            ("OpenConsole.exe", Some(3)),
        ] {
            let mut p = test_proc(procs.len() as u32 + 1, 0, "untrusted label");
            p.image = Arc::from(image);
            p.cmdline = Some(Arc::from("private arguments"));
            p.tree_parent = parent;
            group.members.push(procs.len());
            procs.push(p);
        }
        let hint = host_subtitle(&group, &procs).unwrap();
        assert_eq!(&*hint, "encoder");
        group.members.reverse();
        assert_eq!(host_subtitle(&group, &procs).as_deref(), Some("encoder"));
        procs[4].tree_parent = Some(1);
        assert!(host_subtitle(&group, &procs).is_none());
        procs[4].tree_parent = None;
        assert!(host_subtitle(&group, &procs).is_none());
        procs[4].tree_parent = Some(3);
        for bad in [
            "dir/secret",
            "line\nbreak",
            "\u{202e}name",
            "a\\b",
            "cmd.exe",
        ] {
            procs[3].image = Arc::from(bad);
            // Only console infrastructure beneath the candidate.
            procs[4].image = Arc::from("conhost.exe");
            assert!(host_subtitle(&group, &procs).is_none(), "{bad:?}");
        }
        procs[3].image = Arc::from("encoder.exe");
        group.subtitle = hint;
        assert_eq!(group.hosted_program(), Some("encoder"));
        assert!(host_subtitle(&group, &procs).is_none());
        group.kind = OwnerKind::Agent;
        assert!(group.hosted_program().is_none());
        group.subtitle = Arc::from("");
        assert!(host_subtitle(&group, &procs).is_none());
    }

    fn alert(
        sev: Severity,
        code: FlagCode,
        group: usize,
        proc_: Option<usize>,
        reason: &str,
        age: u64,
    ) -> Alert {
        Alert {
            severity: sev,
            group,
            proc_,
            flag: Flag {
                severity: sev,
                code,
                reason: reason.into(),
            },
            count: 1,
            max_age_secs: age,
        }
    }

    #[test]
    fn alerts_merge_tracks_max_age_and_strips_duplicate_copies_text() {
        let procs: Vec<Proc> = (0..36)
            .map(|i| test_proc(100 + i, 0, "tail -F worker.log"))
            .chain([test_proc(9, 1, "grep")])
            .collect();
        let groups = vec![test_group("tail -F worker.log"), test_group("grep")];
        let mut input: Vec<Alert> = (0..36)
            .map(|i| {
                alert(
                    Severity::Warn,
                    FlagCode::LeakedWatcher,
                    0,
                    Some(i),
                    "orphaned, up 151 h, 36 copies",
                    if i == 10 { 380 * 3600 } else { 151 * 3600 },
                )
            })
            .collect();
        input.push(alert(
            Severity::Warn,
            FlagCode::Orphan,
            1,
            Some(36),
            "orphaned, up 10 h",
            10 * 3600,
        ));
        let out = aggregate_alerts(input, &procs, &groups);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].count, 36);
        assert_eq!(out[0].max_age_secs, 380 * 3600);
        assert_eq!(out[0].flag.reason, "orphaned, up to 380 h");
        assert_eq!(out[1].count, 1);
    }

    #[test]
    fn memory_hog_outranks_idle_orphan_of_same_severity() {
        let mut hog = test_proc(200, 0, "agy");
        hog.commit = 6 << 30;
        let orphan = test_proc(100, 1, "grep");
        let procs = vec![hog, orphan];
        let groups = vec![test_group("Antigravity"), test_group("grep")];
        let mut alerts = vec![
            alert(
                Severity::Warn,
                FlagCode::Orphan,
                1,
                Some(1),
                "orphaned, up 380 h",
                380 * 3600,
            ),
            alert(
                Severity::Warn,
                FlagCode::MemoryHog,
                0,
                Some(0),
                "6.0 GB commit",
                20 * 3600,
            ),
        ];
        sort_alerts(&mut alerts, &procs, &groups);
        assert_eq!(alerts[0].flag.code, FlagCode::MemoryHog);
    }

    #[test]
    fn group_alert_is_dropped_only_when_a_member_alert_is_at_least_as_severe() {
        let procs = vec![test_proc(1, 0, "tail -F a.log"), test_proc(2, 1, "x")];
        let groups = vec![test_group("watchers"), test_group("other")];
        let input = vec![
            alert(Severity::Warn, FlagCode::LeakedWatcher, 0, Some(0), "r", 0),
            alert(Severity::Warn, FlagCode::Swarm, 0, None, "r", 0),
            alert(Severity::Critical, FlagCode::Swarm, 1, None, "r", 0),
            alert(Severity::Info, FlagCode::Orphan, 1, Some(1), "r", 0),
        ];
        let out = aggregate_alerts(input, &procs, &groups);
        let codes: Vec<(FlagCode, Option<usize>)> =
            out.iter().map(|a| (a.flag.code, a.proc_)).collect();
        assert_eq!(
            codes,
            vec![
                (FlagCode::LeakedWatcher, Some(0)),
                (FlagCode::Swarm, None),
                (FlagCode::Orphan, Some(1))
            ]
        );
    }

    #[test]
    fn session1_os_launchers_route_to_system_while_terminal_stays_app() {
        let winlogon = classify(&ProcFacts {
            pid: 500,
            parent_pid: 4,
            image: "winlogon.exe",
            exe_path: Some(r"C:\Windows\System32\winlogon.exe"),
            cmdline: None,
            session_id: 1,
            system_root: None,
            windows: true,
        });
        let wt = classify(&ProcFacts {
            pid: 600,
            parent_pid: 4,
            image: "WindowsTerminal.exe",
            exe_path: Some(
                r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.0\WindowsTerminal.exe",
            ),
            cmdline: None,
            session_id: 1,
            system_root: None,
            windows: true,
        });
        let mut tracked = HashMap::new();
        for (pid, cls) in [(500u32, winlogon), (600u32, wt)] {
            tracked.insert(
                (pid, 1),
                Tracked {
                    image: Arc::from("x.exe"),
                    exe: None,
                    cmdline: None,
                    label: Arc::from(cls.label.as_str()),
                    app_name: Arc::from(cls.app_name.as_str()),
                    class: cls,
                    static_flags: Vec::new(),
                    settled: true,
                    last_cpu: 0,
                    cpu_now: 0.0,
                    hung_since: None,
                    checkpoints: VecDeque::new(),
                    seen: 1,
                },
            );
        }
        let keys = vec![(500, 1), (600, 1)];
        let raw = |pid| RawLite {
            pid,
            ppid: 4,
            create_time: 1,
            cpu_time: 0,
            ws: 0,
            pws: 0,
            commit: 0,
            handles: 0,
            threads: 1,
            session: 1,
            io_available: true,
            handles_available: true,
            io_r: 0,
            io_w: 0,
        };
        let raws = vec![raw(500), raw(600)];
        assert_eq!(
            group_key(Owner::App(0), &keys, &raws, &tracked).1,
            OwnerKind::System
        );
        assert_eq!(
            group_key(Owner::App(1), &keys, &raws, &tracked).1,
            OwnerKind::App
        );
    }

    #[test]
    fn a_timeout_wrapped_run_is_grouped_and_titled_as_its_command() {
        // Git Bash: timeout → timeout (MSYS exec) → solver, after the starting shell exited.
        let git = r"C:\Users\me\scoop\apps\git\2.56.0.2\usr\bin\timeout.exe";
        let exe = r"D:\sim\target\release\solver.exe";
        let run = "timeout 5400 D:/sim/target/release/solver.exe relief D:/sim/models/wing.bin";
        let direct = "D:/sim/target/release/solver.exe relief D:/sim/models/wing.bin";
        let procs = [
            (33820u32, 24124u32, "timeout.exe", git, run),
            (36588, 33820, "timeout.exe", git, run),
            (30288, 36588, "solver.exe", exe, direct),
        ];
        let mut tracked = HashMap::new();
        let mut keys = Vec::new();
        let mut roles = Vec::new();
        for (pid, ppid, image, exe, cmdline) in procs {
            let class = classify(&ProcFacts {
                pid,
                parent_pid: ppid,
                image,
                exe_path: Some(exe),
                cmdline: Some(cmdline),
                session_id: 1,
                system_root: None,
                windows: true,
            });
            roles.push(class.role);
            keys.push((pid, 1));
            tracked.insert(
                (pid, 1),
                Tracked {
                    image: Arc::from(image),
                    exe: Some(Arc::from(exe)),
                    cmdline: Some(Arc::from(cmdline)),
                    label: Arc::from(class.label.as_str()),
                    app_name: Arc::from(class.app_name.as_str()),
                    class,
                    static_flags: Vec::new(),
                    settled: true,
                    last_cpu: 0,
                    cpu_now: 0.0,
                    hung_since: None,
                    checkpoints: VecDeque::new(),
                    seen: 1,
                },
            );
        }
        // The wrappers stay plain processes, so the outer timeout is the app root as before.
        assert_eq!(roles, [Role::Plain; 3]);
        let parent = [None, Some(0), Some(1)];
        let mut memo = vec![None; roles.len()];
        let mut chain = Vec::new();
        let owners: Vec<Owner> = (0..roles.len())
            .map(|i| resolve_owner(i, &roles, &parent, &mut memo, &mut chain))
            .collect();
        assert_eq!(owners, [Owner::App(0); 3]);
        let raws: Vec<RawLite> = procs
            .iter()
            .map(|&(pid, ppid, ..)| RawLite {
                pid,
                ppid,
                create_time: 1,
                cpu_time: 0,
                ws: 0,
                pws: 0,
                commit: 0,
                handles: 0,
                threads: 1,
                session: 1,
                io_available: true,
                handles_available: true,
                io_r: 0,
                io_w: 0,
            })
            .collect();
        let (key, kind) = group_key(owners[0], &keys, &raws, &tracked);
        let group = new_group(
            key,
            kind,
            owners[0],
            &keys,
            &raws,
            &tracked,
            &mut ClaudeSessions::new(),
        );
        assert_eq!(&*group.title, "solver");
        assert_eq!(&*tracked[&keys[0]].label, "timeout · solver");
        // A run started without the wrapper lands in the same group.
        assert_eq!(
            group_key(Owner::App(2), &keys, &raws, &tracked),
            (key, kind)
        );
    }

    #[test]
    fn live_sample_produces_consistent_frame() {
        let mut s = Sampler::new();
        assert!(s.sample().is_none(), "first sample primes");
        std::thread::sleep(Duration::from_millis(300));
        let f = s.sample().expect("frame");
        assert!(!f.procs.is_empty());
        assert_eq!(
            f.groups.iter().map(|g| g.members.len()).sum::<usize>(),
            f.procs.len(),
            "every process in exactly one group"
        );
        for (i, p) in f.procs.iter().enumerate() {
            assert!(f.groups[p.group].members.contains(&i));
            #[cfg(windows)]
            if p.ppid == 4 && matches!(&*p.image, "Registry" | "Memory Compression") {
                assert_eq!(p.role, Role::System, "{}", p.image);
                assert_eq!(f.groups[p.group].kind, OwnerKind::System);
                assert!(p.exe.is_none());
                assert!(!crate::kill::can_kill(p));
            }
            if let Some(tp) = p.tree_parent {
                assert_eq!(f.procs[tp].group, p.group);
                assert_eq!(f.procs[tp].pid, p.ppid);
            }
            assert!(
                p.cpu >= 0.0 && p.cpu <= f.logical_cpus as f32 + 0.5,
                "{} cpu {}",
                p.label,
                p.cpu
            );
        }
        let me = f
            .procs
            .iter()
            .find(|p| p.pid == crate::own_pid())
            .expect("self");
        assert!(me.mem > 0);
        // A sandboxed macOS session can omit launchd from libproc entirely.
        // When it is readable it must always appear under the system group.
        if !cfg!(target_os = "macos") || f.procs.iter().any(|p| p.pid == 1) {
            assert!(f.groups.iter().any(|g| &*g.title == SYSTEM_NAME));
        }
        assert!((0.0..=1.0).contains(&f.cpu));
    }
}
