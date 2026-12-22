//! Pure, deterministic per-process and per-group suspicion rules for `hogwatch`.
//!
//! Runs at ~1 Hz across hundreds of live processes, so neither [`process_flags`] nor
//! [`group_flags`] allocates on the heap unless a rule actually fires and pushes a [`Flag`].
//! Both functions always **append** to `out` and never clear existing entries.
//!
//! Boundary convention: every numeric threshold is inclusive (`>=` triggers, just below does not).

use std::fmt::Write as _;

use crate::types::{
    AgentKind, Flag, FlagCode, FlagInput, GroupFlagInput, OwnerKind, ProcFacts, Role, Severity,
    Thresholds, ToolKind,
};

/// Minimum 10-minute average CPU (in logical cores) that escalates an orphaned tool from `Info`
/// to `Warn`.
const ORPHAN_ACTIVE_CPU_CORES: f32 = 0.05;

/// Minimum number of live processes sharing the same watcher label before `LeakedWatcher` fires.
const LEAKED_WATCHER_DUP_COUNT: u32 = 3;

/// Evaluate all per-process suspicion rules against `i` and append any triggered [`Flag`]s to
/// `out` without clearing it.
pub fn process_flags(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    dynamic_process_flags(i, t, out);
    static_process_flags(&i.facts, out);
}

/// Evaluate only the process-lifetime-invariant rules (`TempDirExe`, `KnownBadName`, `SuspiciousSpawn`)
/// that depend purely on `facts.image`, `facts.exe_path`, and `facts.cmdline`. Collectors can run this
/// once per `(pid, create_time)` lifetime and reuse the result across ticks.
pub fn static_process_flags(facts: &ProcFacts<'_>, out: &mut Vec<Flag>) {
    check_temp_dir_exe(facts, out);
    check_known_bad_name(facts, out);
    check_suspicious_spawn(facts, out);
}

/// Evaluate only the time-varying per-process rules (`Runaway`, `MemoryHog`, `MemoryGrowth`,
/// `HandleLeak`, `ThreadLeak`, `Hung`, `LeakedWatcher`/`Orphan`, `UnexpectedGpu`). Callers that cache
/// [`static_process_flags`] once per process lifetime call this on each tick.
pub fn dynamic_process_flags(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    check_runaway(i, t, out);
    check_memory_hog(i, t, out);
    check_memory_growth(i, t, out);
    check_handle_leak(i, t, out);
    check_thread_leak(i, t, out);
    check_hung(i, t, out);
    if !check_leaked_watcher(i, t, out) {
        check_orphan(i, t, out);
    }
    check_unexpected_gpu(i, t, out);
}

/// Evaluate group-level suspicion rules against `g` and append any triggered [`Flag`]s to `out`
/// without clearing it.
///
/// ### `FlagCode::Swarm`
/// - **Problem detected**: Uncontrolled fan-out of background watchers (e.g. 49 leaked `tail -F`
///   processes) or anomalous subprocess proliferation inside an App or Background group.
/// - **Thresholds**:
///   - `watcher_count >= t.swarm_count` (default 10) → [`Severity::Warn`] (e.g. `"49 watchers"`).
///     Ten simultaneous log followers in a single group almost always indicates leaked monitors.
///   - Otherwise, for `OwnerKind::App | OwnerKind::Background`,
///     `process_count >= 5 * t.swarm_count` (default 50) → [`Severity::Info`]. Agents and games
///     are excluded from the total-process Info notice because busy agent swarms legitimately hold
///     many short-lived helpers, whereas 50+ processes in a single app/service group is worth
///     noticing.
/// - **Known false positives**: Heavy browser sessions with 50+ content/extension processes (Info
///   only).
pub fn group_flags(g: &GroupFlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if t.swarm_count == 0 {
        return;
    }

    if g.watcher_count >= t.swarm_count {
        out.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::Swarm,
            reason: format!("{} watchers", g.watcher_count),
        });
    } else if matches!(g.owner, OwnerKind::App | OwnerKind::Background)
        && g.process_count >= t.swarm_count.saturating_mul(5)
    {
        out.push(Flag {
            severity: Severity::Info,
            code: FlagCode::Swarm,
            reason: format!("{} processes", g.process_count),
        });
    }
}

/// ### `FlagCode::Runaway`
/// - **Problem detected**: A shell, script, runtime, build, search, VCS, watcher, or plain tool
///   stuck burning sustained CPU for hours (e.g. `pwsh -File scripts/diff.ps1` spinning at 1.6
///   cores for 30 hours).
/// - **Thresholds**: Only [`Role::Plain`] processes not owned by a [`OwnerKind::Game`] whose
///   [`ToolKind`] is one of `Shell`, `Runtime`, `Build`, `Search`, `Vcs`, `Watcher`, or `Other`.
///   Requires `age_secs >= t.runaway_min_age_secs` (default 2 h) and
///   `cpu_cores_avg_10m >= t.runaway_min_cores` (default 0.5 cores) → [`Severity::Warn`],
///   escalating to [`Severity::Critical`] at `cpu_cores_avg_10m >= t.runaway_critical_cores`
///   (default 1.0 core). The 2-hour age floor lets normal 20-minute builds finish quietly while
///   still catching a 3-hour agent-spawned `cargo build` stuck burning cores — which is intended,
///   because an unattended multi-hour build warrants owner inspection.
/// - **Known false positives**: Genuinely multi-hour clean builds of massive codebases (LLVM,
///   Chromium, Unreal) or long-running scientific compute scripts launched via `python`/`pwsh`.
fn check_runaway(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if !matches!(i.class.role, Role::Plain) || i.owner == OwnerKind::Game {
        return;
    }
    if !matches!(
        i.class.tool,
        ToolKind::Shell
            | ToolKind::Runtime
            | ToolKind::Build
            | ToolKind::Search
            | ToolKind::Vcs
            | ToolKind::Watcher
            | ToolKind::Other
    ) {
        return;
    }
    if i.age_secs < t.runaway_min_age_secs
        || i.cpu_cores_avg_10m.is_nan()
        || t.runaway_min_cores.is_nan()
        || i.cpu_cores_avg_10m < t.runaway_min_cores
    {
        return;
    }

    let severity = if i.cpu_cores_avg_10m >= t.runaway_critical_cores {
        Severity::Critical
    } else {
        Severity::Warn
    };
    out.push(Flag {
        severity,
        code: FlagCode::Runaway,
        reason: format!(
            "{:.1} cores avg (up to 10 min), up {}",
            i.cpu_cores_avg_10m,
            fmt_duration(i.age_secs)
        ),
    });
}

/// ### `FlagCode::MemoryHog`
/// - **Problem detected**: A process holding abnormally large private committed memory (e.g. a
///   leaking PowerShell array at 7.3 GB).
/// - **Thresholds**:
///   - Default processes: `private_bytes >= t.memory_warn_bytes` (4 GiB) → [`Severity::Warn`],
///     `>= t.memory_critical_bytes` (8 GiB) → [`Severity::Critical`].
///   - Browsers, Content tools (`blender`, `Unity`, `ffmpeg`), and `LocalModel` servers: expected
///     to hold multi-gigabyte working sets, so both thresholds are doubled (2× warn = 8 GiB,
///     2× critical = 16 GiB).
///   - Games (`Role::Game` or `OwnerKind::Game`): chosen deliberately and large by nature, so
///     they emit at most [`Severity::Info`] at `>= 2 * t.memory_critical_bytes` (16 GiB). Active
///     leaks inside a game are still caught at [`Severity::Warn`] by [`check_memory_growth`].
/// - **Known false positives**: Large local LLM quantizations (>16 GB), huge Blender/Unity
///   scenes, or sprawling browser tabs with heavy WebGL pages.
fn check_memory_hog(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    let is_game = i.class.role == Role::Game || i.owner == OwnerKind::Game;
    if is_game {
        let game_info = t.memory_critical_bytes.saturating_mul(2);
        if i.private_bytes >= game_info {
            out.push(Flag {
                severity: Severity::Info,
                code: FlagCode::MemoryHog,
                reason: format!("{} commit", fmt_bytes(i.private_bytes)),
            });
        }
        return;
    }

    let is_heavy_expected = matches!(i.class.tool, ToolKind::Browser | ToolKind::Content)
        || matches!(i.class.role, Role::Agent(AgentKind::LocalModel));

    let (warn_bytes, crit_bytes) = if is_heavy_expected {
        (
            t.memory_warn_bytes.saturating_mul(2),
            t.memory_critical_bytes.saturating_mul(2),
        )
    } else {
        (t.memory_warn_bytes, t.memory_critical_bytes)
    };

    let severity = if i.private_bytes >= crit_bytes {
        Severity::Critical
    } else if i.private_bytes >= warn_bytes {
        Severity::Warn
    } else {
        return;
    };

    out.push(Flag {
        severity,
        code: FlagCode::MemoryHog,
        reason: format!("{} commit", fmt_bytes(i.private_bytes)),
    });
}

/// ### `FlagCode::MemoryGrowth`
/// - **Problem detected**: Rapid expansion of private committed memory over the last 10 minutes,
///   indicating an active memory leak before the process even hits the absolute `MemoryHog` cap.
/// - **Thresholds**: `private_delta_10m >= t.growth_warn_bytes` (default +1 GiB in 10 min) →
///   [`Severity::Warn`].
/// - **Known false positives**: Initial asset loading in games, loading weights into a local LLM
///   server, or large linker/compiler peaks during their first 10 minutes (clears naturally once
///   memory stabilizes).
fn check_memory_growth(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if i.private_delta_10m < t.growth_warn_bytes {
        return;
    }
    let delta = u64::try_from(i.private_delta_10m).unwrap_or(0);
    out.push(Flag {
        severity: Severity::Warn,
        code: FlagCode::MemoryGrowth,
        reason: format!("+{} within 10 min", fmt_bytes(delta)),
    });
}

/// ### `FlagCode::Orphan`
/// - **Problem detected**: A CLI utility, shell, runtime, watcher, build, search/pipeline stage,
///   VCS command, or network transfer whose parent process has exited (or had its PID reused),
///   leaving nothing to reap it (e.g. 48 orphaned `grep`/`sed`/`cut`/`sleep` processes left over
///   from dead `tail -F | grep` pipelines).
/// - **Thresholds**: `orphaned == true` on a [`Role::Plain`] process of kind `Shell`, `Runtime`,
///   `Watcher`, `Build`, `Search`, `Vcs`, or `Network` → [`Severity::Info`], escalating to
///   [`Severity::Warn`] if it is also actively using CPU (`cpu_cores_avg_10m >= 0.05` cores) or
///   old (`age_secs >= t.watcher_max_age_secs`, default 6 h). Suppressed when `LeakedWatcher`
///   already fired for the same process so watchers do not receive duplicate flags.
///   GUI apps (`Other`, `Browser`, `Editor`, `Content`, `Backup`) and launchers (`explorer.exe`)
///   are deliberately excluded because their launcher often exits normally.
///   `git fsmonitor--daemon` is also excluded because it intentionally runs with `--detach`.
/// - **Known false positives**: Intentionally detached background servers started from a short-
///   lived shell (e.g. `python -m http.server` or a detached daemon like `worker.py daemon`).
fn check_orphan(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if !i.orphaned || !matches!(i.class.role, Role::Plain) {
        return;
    }
    if !matches!(
        i.class.tool,
        ToolKind::Shell
            | ToolKind::Runtime
            | ToolKind::Watcher
            | ToolKind::Build
            | ToolKind::Search
            | ToolKind::Vcs
            | ToolKind::Network
    ) {
        return;
    }
    if i.class.label == "git fsmonitor--daemon" {
        return;
    }

    let busy = i.cpu_cores_avg_10m >= ORPHAN_ACTIVE_CPU_CORES;
    let old = i.age_secs >= t.watcher_max_age_secs;

    let (severity, reason) = match (busy, old) {
        (true, true) => (
            Severity::Warn,
            format!(
                "{:.2} cores avg (up to 10 min), orphaned, up {}",
                i.cpu_cores_avg_10m,
                fmt_duration(i.age_secs)
            ),
        ),
        (true, false) => (
            Severity::Warn,
            format!(
                "{:.2} cores avg (up to 10 min), orphaned",
                i.cpu_cores_avg_10m
            ),
        ),
        (false, true) => (
            Severity::Warn,
            format!("orphaned, up {}", fmt_duration(i.age_secs)),
        ),
        (false, false) => (
            Severity::Info,
            format!("orphaned, up {}", fmt_duration(i.age_secs)),
        ),
    };

    out.push(Flag {
        severity,
        code: FlagCode::Orphan,
        reason,
    });
}

/// ### `FlagCode::LeakedWatcher`
/// - **Problem detected**: Log followers and file pollers (`tail -F`, `Get-Content -Wait`,
///   `watch`) abandoned after a debugging session — directly catching incidents like 36 orphaned
///   `tail -F worker.log` processes piling up.
/// - **Thresholds**: `class.tool == ToolKind::Watcher` and any of:
///   - `orphaned == true` (parent gone),
///   - `owner_alive == false` (owning agent exited),
///   - `age_secs >= t.watcher_max_age_secs` (default 6 h), or
///   - `same_label_count >= 3` (duplicate watchers on the same target) → [`Severity::Warn`].
///     Returns `true` when emitted so [`process_flags`] suppresses a redundant `Orphan` flag.
/// - **Known false positives**: An intentional multi-day `tail -F` kept open in a dedicated
///   monitoring terminal pane.
fn check_leaked_watcher(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) -> bool {
    if i.class.tool != ToolKind::Watcher {
        return false;
    }

    let dup = i.same_label_count >= LEAKED_WATCHER_DUP_COUNT;
    let dead_owner = !i.owner_alive;
    let old = i.age_secs >= t.watcher_max_age_secs;
    if !(i.orphaned || dead_owner || old || dup) {
        return false;
    }

    let mut reason = String::new();
    if i.orphaned {
        push_comma_part(&mut reason, "orphaned");
    }
    if dead_owner {
        push_comma_part(&mut reason, "owner exited");
    }
    if old {
        if !reason.is_empty() {
            reason.push_str(", ");
        }
        let _ = write!(reason, "up {}", fmt_duration(i.age_secs));
    }
    if dup {
        if !reason.is_empty() {
            reason.push_str(", ");
        }
        let _ = write!(reason, "{} copies", i.same_label_count);
    }

    out.push(Flag {
        severity: Severity::Warn,
        code: FlagCode::LeakedWatcher,
        reason,
    });
    true
}

/// ### `FlagCode::TempDirExe`
/// - **Problem detected**: An executable running directly from a temporary or downloads folder
///   (`\AppData\Local\Temp\`, `\Windows\Temp\`, `\Downloads\`), which is unusual for installed
///   software and common for ad-hoc binaries, installers, or droppers.
/// - **Thresholds**: Case-insensitive, slash-normalized path match on `facts.exe_path` →
///   [`Severity::Info`]. Never exceeds `Info` on its own because AI agents and build tools
///   legitimately compile and run scratch binaries in temp directories.
/// - **Known false positives**: Self-extracting updaters/installers, Rust/Python test runners
///   executing temporary scratch binaries, and downloaded portable utilities.
fn check_temp_dir_exe(facts: &ProcFacts<'_>, out: &mut Vec<Flag>) {
    let Some(path) = facts.exe_path else {
        return;
    };

    let reason = if contains_path_icase(path, r"\appdata\local\temp\") {
        "from AppData Temp"
    } else if contains_path_icase(path, r"\windows\temp\") {
        "from Windows Temp"
    } else if contains_path_icase(path, r"\downloads\") {
        "from Downloads"
    } else {
        return;
    };

    out.push(Flag {
        severity: Severity::Info,
        code: FlagCode::TempDirExe,
        reason: reason.to_string(),
    });
}

/// ### `FlagCode::KnownBadName`
/// - **Problem detected**: Process image matches a known cryptocurrency miner binary name.
/// - **Thresholds**: Zero-allocation ASCII case-insensitive match of the image stem (without
///   `.exe`) against known miners (`xmrig`/`xmrig-*`, `nheqminer`, `t-rex`, `lolminer`,
///   `nbminer`, `phoenixminer`, `ccminer`, `nicehash`, `nicehashminer`, `ethminer`, `gminer`,
///   `teamredminer`, `srbminer-multi`, `bzminer`, `nanominer`, `minerd`) → [`Severity::Critical`].
/// - **Known false positives**: Intentional local mining/benchmarking by the owner, or an
///   unrelated custom binary that happens to share one of those exact names (e.g. `t-rex.exe`).
fn check_known_bad_name(facts: &ProcFacts<'_>, out: &mut Vec<Flag>) {
    let stem = strip_exe_suffix(facts.image.trim());
    if !is_known_bad_stem(stem) {
        return;
    }

    out.push(Flag {
        severity: Severity::Critical,
        code: FlagCode::KnownBadName,
        reason: "known miner image".to_string(),
    });
}

fn is_known_bad_stem(stem: &str) -> bool {
    const BAD_NAMES: &[&str] = &[
        "xmrig",
        "nheqminer",
        "t-rex",
        "lolminer",
        "nbminer",
        "phoenixminer",
        "ccminer",
        "nicehash",
        "nicehashminer",
        "ethminer",
        "gminer",
        "teamredminer",
        "srbminer-multi",
        "bzminer",
        "nanominer",
        "minerd",
    ];
    if BAD_NAMES.iter().any(|name| stem.eq_ignore_ascii_case(name)) {
        return true;
    }
    stem.len() > 6 && stem.is_char_boundary(6) && stem[..6].eq_ignore_ascii_case("xmrig-")
}

/// ### `FlagCode::UnexpectedGpu`
/// - **Problem detected**: Heavy GPU engine utilization on a process that is not expected to use
///   the GPU heavily (e.g. stealth GPU miner, runaway compute script, or misbehaving background
///   service).
/// - **Thresholds**: `gpu_pct >= t.gpu_heavy_pct` (default 30%) → [`Severity::Warn`], exempting
///   Games (and game-owned helpers), Browsers, Content tools (`blender`, `Unity`, `ffmpeg`, OBS),
///   Agents / Agent-owned processes (including `LocalModel`), and System processes (`dwm.exe`).
/// - **Known false positives**: Hardware-accelerated Electron desktop apps (Discord video calls,
///   Slack, VS Code) or VR runtimes (`OVRServer_x64`) when rendering heavily.
fn check_unexpected_gpu(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if i.gpu_pct.is_nan() || t.gpu_heavy_pct.is_nan() || i.gpu_pct < t.gpu_heavy_pct {
        return;
    }
    if matches!(i.class.role, Role::Game | Role::System | Role::Agent(_))
        || matches!(
            i.owner,
            OwnerKind::Game | OwnerKind::System | OwnerKind::Agent
        )
        || matches!(i.class.tool, ToolKind::Browser | ToolKind::Content)
    {
        return;
    }

    out.push(Flag {
        severity: Severity::Warn,
        code: FlagCode::UnexpectedGpu,
        reason: format!("{:.0}% GPU unexpected", i.gpu_pct),
    });
}

/// ### `FlagCode::HandleLeak`
/// - **Problem detected**: Unbounded kernel handle accumulation or sustained handle leak over 10 minutes
///   (e.g. a daemon or script leaking file/socket/event handles until the process or desktop stalls).
/// - **Thresholds**: Exempts `Role::System` / `OwnerKind::System` (kernel PID 4 legitimately holds 10k+
///   handles). Doubles absolute caps for heavy multi-process apps (Games, Browsers, Content, Agents).
///   - Absolute: `handle_count >= crit` → [`Severity::Critical`], `>= warn` → [`Severity::Warn`].
///   - Growth: `handle_delta_10m >= t.handle_growth_warn` (1,500) AND `handle_count >= 2_500` → [`Severity::Warn`].
fn check_handle_leak(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if i.class.role == Role::System || i.owner == OwnerKind::System {
        return;
    }
    let heavy = matches!(i.class.role, Role::Game | Role::Agent(_))
        || i.owner == OwnerKind::Game
        || matches!(i.class.tool, ToolKind::Browser | ToolKind::Content);
    let warn = if heavy {
        t.handle_warn.saturating_mul(2)
    } else {
        t.handle_warn
    };
    let crit = if heavy {
        t.handle_critical.saturating_mul(2)
    } else {
        t.handle_critical
    };
    let growing = i.handle_delta_10m >= t.handle_growth_warn && i.handle_count >= 2_500;

    if i.handle_count >= crit {
        out.push(Flag {
            severity: Severity::Critical,
            code: FlagCode::HandleLeak,
            reason: if growing {
                format!(
                    "{} handles (+{} in 10 min)",
                    fmt_u64_commas(i.handle_count as u64),
                    fmt_u64_commas(i.handle_delta_10m as u64)
                )
            } else {
                format!("{} open handles", fmt_u64_commas(i.handle_count as u64))
            },
        });
    } else if i.handle_count >= warn {
        out.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::HandleLeak,
            reason: if growing {
                format!(
                    "{} handles (+{} in 10 min)",
                    fmt_u64_commas(i.handle_count as u64),
                    fmt_u64_commas(i.handle_delta_10m as u64)
                )
            } else {
                format!("{} open handles", fmt_u64_commas(i.handle_count as u64))
            },
        });
    } else if growing {
        out.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::HandleLeak,
            reason: format!(
                "+{} handles in 10 min ({} total)",
                fmt_u64_commas(i.handle_delta_10m as u64),
                fmt_u64_commas(i.handle_count as u64)
            ),
        });
    }
}

/// ### `FlagCode::ThreadLeak`
/// - **Problem detected**: Unbounded OS thread spawning or leaked worker pools.
/// - **Thresholds**: Exempts `Role::System` / `OwnerKind::System`. Doubles absolute caps for heavy apps.
///   - Absolute: `thread_count >= crit` → [`Severity::Critical`], `>= warn` → [`Severity::Warn`].
///   - Growth: `thread_delta_10m >= t.thread_growth_warn` (100) AND `thread_count >= 200` → [`Severity::Warn`].
fn check_thread_leak(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if i.class.role == Role::System || i.owner == OwnerKind::System {
        return;
    }
    let heavy = matches!(i.class.role, Role::Game | Role::Agent(_))
        || i.owner == OwnerKind::Game
        || matches!(i.class.tool, ToolKind::Browser | ToolKind::Content);
    let warn = if heavy {
        t.thread_warn.saturating_mul(2)
    } else {
        t.thread_warn
    };
    let crit = if heavy {
        t.thread_critical.saturating_mul(2)
    } else {
        t.thread_critical
    };
    let growing = i.thread_delta_10m >= t.thread_growth_warn && i.thread_count >= 200;

    if i.thread_count >= crit {
        out.push(Flag {
            severity: Severity::Critical,
            code: FlagCode::ThreadLeak,
            reason: if growing {
                format!(
                    "{} threads (+{} in 10 min)",
                    i.thread_count, i.thread_delta_10m
                )
            } else {
                format!("{} threads", i.thread_count)
            },
        });
    } else if i.thread_count >= warn {
        out.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::ThreadLeak,
            reason: if growing {
                format!(
                    "{} threads (+{} in 10 min)",
                    i.thread_count, i.thread_delta_10m
                )
            } else {
                format!("{} threads", i.thread_count)
            },
        });
    } else if growing {
        out.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::ThreadLeak,
            reason: format!(
                "+{} threads in 10 min ({} total)",
                i.thread_delta_10m, i.thread_count
            ),
        });
    }
}

/// ### `FlagCode::Hung`
/// - **Problem detected**:
///   1. A desktop application whose visible top-level window has stopped pumping messages
///      (`IsHungAppWindow`) for at least `t.hung_window_secs` (10 s → `Warn`, 60 s → `Critical`).
///   2. An older shell, runtime or build averaging high CPU without observed I/O. Legitimate
///      computation can also produce this pattern, so the warning asks for a progress check.
fn check_hung(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>) {
    if i.hung_secs >= t.hung_window_secs && t.hung_window_secs > 0 {
        let severity = if i.hung_secs >= t.hung_window_secs.saturating_mul(6) {
            Severity::Critical
        } else {
            Severity::Warn
        };
        out.push(Flag {
            severity,
            code: FlagCode::Hung,
            reason: format!("window unresponsive for {}", fmt_duration(i.hung_secs)),
        });
        return;
    }

    if matches!(i.class.role, Role::Plain)
        && i.owner != OwnerKind::Game
        && matches!(
            i.class.tool,
            ToolKind::Shell | ToolKind::Runtime | ToolKind::Build
        )
        && i.age_secs >= t.stuck_io_min_age_secs
        && !i.cpu_cores_avg_10m.is_nan()
        && !t.stuck_io_min_cores.is_nan()
        && i.cpu_cores_avg_10m >= t.stuck_io_min_cores
        && i.io_delta_10m == Some(0)
    {
        out.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::Hung,
            reason: format!(
                "{:.1} cores, 0 B I/O in 10 min (check compute progress)",
                i.cpu_cores_avg_10m
            ),
        });
    }
}

/// ### `FlagCode::SuspiciousSpawn`
/// Pure structural security heuristics evaluated once per process lifetime (zero signature DB bloat).
/// The first two need Windows paths, so they are skipped on Linux and macOS:
/// 1. **System image masquerade (`Critical`):** Core Windows binary name (`svchost`, `csrss`, `lsass`,
///    `services`, `winlogon`, `smss`, `dwm`, `dllhost`, `conhost`, `explorer`, `msmpeng`, etc.)
///    executing from outside `%SystemRoot%` / Windows Defender folders.
/// 2. **Unverifiable protected image (`Warn`):** A core Windows binary or terminal name whose
///    executable path cannot be read at all. The sampler's `SystemProcessIdInformation` fallback
///    resolves genuine system processes, so a still-unknown path fails closed instead of being
///    silently trusted. Kernel pseudo-processes (`System`, `Registry`, `Memory Compression`,
///    `Secure System`) never match these name lists and stay unflagged.
/// 3. **Suspicious LOLBin / obfuscated invocation (`Warn`):** Encoded hidden PowerShell, `mshta`
///    fetching URLs/scripts, `certutil -urlcache`, `regsvr32 /i:http`, `rundll32 javascript:`, or
///    `wscript`/`cscript` executing directly from Temp/Downloads.
fn check_suspicious_spawn(facts: &ProcFacts<'_>, out: &mut Vec<Flag>) {
    let stem = strip_exe_suffix(facts.image.trim());

    const PROTECTED_OS_IMAGES: &[&str] = &[
        "svchost",
        "csrss",
        "lsass",
        "services",
        "winlogon",
        "wininit",
        "smss",
        "dwm",
        "dllhost",
        "conhost",
        "taskhostw",
        "taskeng",
        "spoolsv",
        "explorer",
        "sihost",
        "runtimebroker",
        "msmpeng",
        "securityhealthservice",
        "ctfmon",
        "searchindexer",
        "fontdrvhost",
        "msdtc",
        "dashost",
        "smartscreen",
    ];
    const PROTECTED_TERMINAL_IMAGES: &[&str] = &["windowsterminal", "wt", "openconsole"];

    // 1 & 2. OS binary masquerade and unverifiable-path checks.
    let os_image = facts.windows
        && PROTECTED_OS_IMAGES
            .iter()
            .any(|name| stem.eq_ignore_ascii_case(name));
    let terminal_image = facts.windows
        && PROTECTED_TERMINAL_IMAGES
            .iter()
            .any(|name| stem.eq_ignore_ascii_case(name));
    let identity_flag = match facts.exe_path {
        Some(path)
            if os_image && !crate::classify::is_trusted_system_path(path, facts.system_root) =>
        {
            Some((
                Severity::Critical,
                "system image name running outside Windows",
            ))
        }
        Some(path)
            if terminal_image
                && !crate::classify::is_trusted_terminal_path(path, facts.system_root) =>
        {
            Some((
                Severity::Critical,
                "Windows Terminal image name outside Program Files",
            ))
        }
        // Fail closed: a protected name with no verifiable path is not silently
        // trusted. Kernel pseudo-processes never match these lists.
        None if os_image => Some((Severity::Warn, "system image name with unverifiable path")),
        None if terminal_image => {
            Some((Severity::Warn, "terminal image name with unverifiable path"))
        }
        _ => None,
    };
    if let Some((severity, reason)) = identity_flag {
        out.push(Flag {
            severity,
            code: FlagCode::SuspiciousSpawn,
            reason: reason.to_string(),
        });
        return;
    }

    // 3. High-signal LOLBin & encoded hidden script heuristics.
    let Some(cmd) = facts.cmdline else {
        return;
    };
    let lolbin_reason: Option<&'static str> =
        if stem.eq_ignore_ascii_case("powershell") || stem.eq_ignore_ascii_case("pwsh") {
            let encoded = has_ps_encoded_flag(cmd) || contains_ascii_icase(cmd, "frombase64string");
            let stealth_or_fetch = contains_ascii_icase(cmd, "windowstyle hidden")
                || contains_ascii_icase(cmd, " -w hidden")
                || contains_ascii_icase(cmd, "downloadstring")
                || contains_ascii_icase(cmd, "downloadfile")
                || contains_ascii_icase(cmd, "invoke-expression")
                || has_ascii_word_icase(cmd, "iex");
            (encoded && stealth_or_fetch).then_some("obfuscated hidden/download PowerShell")
        } else if stem.eq_ignore_ascii_case("mshta") {
            (contains_ascii_icase(cmd, "http://")
                || contains_ascii_icase(cmd, "https://")
                || contains_ascii_icase(cmd, "javascript:")
                || contains_ascii_icase(cmd, "vbscript:"))
            .then_some("mshta remote or inline script")
        } else if stem.eq_ignore_ascii_case("certutil") {
            (contains_ascii_icase(cmd, "urlcache") && contains_ascii_icase(cmd, "http"))
                .then_some("certutil remote download")
        } else if stem.eq_ignore_ascii_case("regsvr32") {
            (contains_ascii_icase(cmd, "/i:http") || contains_ascii_icase(cmd, "scrobj.dll"))
                .then_some("regsvr32 scriptlet execution")
        } else if stem.eq_ignore_ascii_case("rundll32") {
            (contains_ascii_icase(cmd, "javascript:")
                || contains_ascii_icase(cmd, "http://")
                || contains_ascii_icase(cmd, "https://"))
            .then_some("rundll32 inline/remote execution")
        } else if stem.eq_ignore_ascii_case("wscript") || stem.eq_ignore_ascii_case("cscript") {
            (contains_path_icase(cmd, r"\appdata\local\temp\")
                || contains_path_icase(cmd, r"\windows\temp\")
                || contains_path_icase(cmd, r"\downloads\"))
            .then_some("script host running from Temp/Downloads")
        } else {
            None
        };

    if let Some(reason) = lolbin_reason {
        out.push(Flag {
            severity: Severity::Warn,
            code: FlagCode::SuspiciousSpawn,
            reason: reason.to_string(),
        });
    }
}

// -------------------------------------------------------------------------------------------------
// Zero-allocation matching helpers & formatting utilities (only called when emitting a Flag)
// -------------------------------------------------------------------------------------------------

fn strip_exe_suffix(s: &str) -> &str {
    if s.len() >= 4
        && s.is_char_boundary(s.len() - 4)
        && s[s.len() - 4..].eq_ignore_ascii_case(".exe")
    {
        &s[..s.len() - 4]
    } else {
        s
    }
}

fn path_byte_eq_icase(a: u8, b: u8) -> bool {
    let na = if a == b'/' {
        b'\\'
    } else {
        a.to_ascii_lowercase()
    };
    let nb = if b == b'/' {
        b'\\'
    } else {
        b.to_ascii_lowercase()
    };
    na == nb
}

fn contains_path_icase(path: &str, needle: &str) -> bool {
    let h = path.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| {
        w.iter()
            .zip(n.iter())
            .all(|(&a, &b)| path_byte_eq_icase(a, b))
    })
}

/// Matches PowerShell's `-e`, `-ec`, `-en`, `-enc`, `-enco`, ... `-encodedcommand` parameter forms
/// as standalone whitespace-delimited tokens.
fn has_ps_encoded_flag(cmd: &str) -> bool {
    cmd.split_ascii_whitespace().any(|tok| {
        let Some(rest) = tok.strip_prefix('-').or_else(|| tok.strip_prefix('/')) else {
            return false;
        };
        if rest.eq_ignore_ascii_case("ec") {
            return true;
        }
        const FULL: &str = "encodedcommand";
        !rest.is_empty()
            && rest.len() <= FULL.len()
            && FULL.as_bytes()[..rest.len()].eq_ignore_ascii_case(rest.as_bytes())
    })
}

/// Checks for an ASCII word token `word` bounded by non-alphanumeric chars (so `iex` does not match `iexplore`).
fn has_ascii_word_icase(haystack: &str, word: &str) -> bool {
    let h = haystack.as_bytes();
    let w = word.as_bytes();
    if w.is_empty() || w.len() > h.len() {
        return false;
    }
    for i in 0..=h.len() - w.len() {
        if h[i..i + w.len()].eq_ignore_ascii_case(w) {
            let left_ok = i == 0 || !h[i - 1].is_ascii_alphanumeric();
            let right_ok = i + w.len() == h.len() || !h[i + w.len()].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return true;
            }
        }
    }
    false
}

fn contains_ascii_icase(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn fmt_u64_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        let rem = s.len() - i;
        if i > 0 && rem.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn push_comma_part(buf: &mut String, part: &str) {
    if !buf.is_empty() {
        buf.push_str(", ");
    }
    buf.push_str(part);
}

fn fmt_duration(secs: u64) -> String {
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

fn fmt_bytes(bytes: u64) -> String {
    const GIB: f64 = 1_073_741_824.0;
    const MIB: f64 = 1_048_576.0;
    if bytes >= (1 << 30) {
        format!("{:.1} GB", bytes as f64 / GIB)
    } else {
        format!("{:.0} MB", bytes as f64 / MIB)
    }
}

// -------------------------------------------------------------------------------------------------
// Unit tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::classify;
    use crate::types::ProcFacts;

    const GIB: u64 = 1 << 30;
    const HOUR: u64 = 3600;

    fn base_facts<'a>(
        image: &'a str,
        exe_path: Option<&'a str>,
        cmdline: Option<&'a str>,
    ) -> ProcFacts<'a> {
        ProcFacts {
            pid: 4242,
            parent_pid: 1000,
            image,
            exe_path,
            cmdline,
            session_id: 1,
            system_root: None,
            windows: true,
        }
    }

    fn base_input<'a>(facts: ProcFacts<'a>, class: &'a crate::types::Class) -> FlagInput<'a> {
        FlagInput {
            facts,
            class,
            owner: OwnerKind::App,
            owner_alive: true,
            orphaned: false,
            age_secs: 60,
            cpu_cores_now: 0.0,
            cpu_cores_avg_1m: 0.0,
            cpu_cores_avg_10m: 0.0,
            private_bytes: 50 * (1 << 20),
            private_delta_10m: 0,
            gpu_pct: 0.0,
            same_label_count: 1,
            logical_cpus: 32,
            handle_count: 120,
            handle_delta_10m: 0,
            thread_count: 8,
            thread_delta_10m: 0,
            io_delta_10m: None,
            hung_secs: 0,
        }
    }

    // -- Real-world incidents ---------------------------------------------------------------------

    #[test]
    fn runaway_pwsh_triggers_runaway_critical_memory_hog_warn_and_growth() {
        let facts = base_facts(
            "pwsh.exe",
            Some(r"C:\Users\me\scoop\apps\pwsh\current\pwsh.exe"),
            Some("pwsh.exe -NoProfile -File scripts/diff.ps1 a.dll b.dll"),
        );
        let class = classify(&facts);
        let mut input = base_input(facts, &class);
        input.owner = OwnerKind::Agent;
        input.age_secs = 30 * HOUR;
        input.cpu_cores_avg_10m = 1.6;
        input.private_bytes = (7.3 * GIB as f64) as u64;
        input.private_delta_10m = (1.5 * GIB as f64) as i64;

        let mut flags = Vec::new();
        process_flags(&input, &Thresholds::default(), &mut flags);

        assert!(flags.iter().any(|f| {
            f.code == FlagCode::Runaway
                && f.severity == Severity::Critical
                && f.reason == "1.6 cores avg (up to 10 min), up 30 h"
        }));
        assert!(flags.iter().any(|f| {
            f.code == FlagCode::MemoryHog
                && f.severity == Severity::Warn
                && f.reason == "7.3 GB commit"
        }));
        assert!(
            flags
                .iter()
                .any(|f| { f.code == FlagCode::MemoryGrowth && f.severity == Severity::Warn })
        );
    }

    #[test]
    fn three_hour_cargo_build_under_agent_triggers_runaway_while_twenty_min_build_is_clean() {
        let facts = base_facts(
            "cargo.exe",
            Some(r"C:\Users\me\.cargo\bin\cargo.exe"),
            Some("cargo.exe build --release"),
        );
        let class = classify(&facts);
        let t = Thresholds::default();

        // 3-hour build at 4 cores under an agent -> Runaway Critical (intended).
        let mut long_build = base_input(facts, &class);
        long_build.owner = OwnerKind::Agent;
        long_build.age_secs = 3 * HOUR;
        long_build.cpu_cores_avg_10m = 4.0;
        let mut out = Vec::new();
        process_flags(&long_build, &t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, FlagCode::Runaway);
        assert_eq!(out[0].severity, Severity::Critical);

        // 20-minute build at 4 cores -> nothing.
        let mut short_build = base_input(facts, &class);
        short_build.owner = OwnerKind::Agent;
        short_build.age_secs = 20 * 60;
        short_build.cpu_cores_avg_10m = 4.0;
        let mut out_short = Vec::new();
        process_flags(&short_build, &t, &mut out_short);
        assert!(out_short.is_empty());
    }

    #[test]
    fn tail_swarm_triggers_leaked_watcher_and_group_swarm_warn() {
        let facts = base_facts(
            "tail.exe",
            Some(r"C:\Users\me\scoop\apps\git\2.56.0.2\usr\bin\tail.exe"),
            Some("tail.exe -n0 -F /c/Users/me/logs/worker.log"),
        );
        let class = classify(&facts);
        let mut input = base_input(facts, &class);
        input.orphaned = true;
        input.owner = OwnerKind::Agent;
        input.owner_alive = false;
        input.same_label_count = 36;
        input.age_secs = 10 * HOUR;

        let t = Thresholds::default();
        let mut flags = Vec::new();
        process_flags(&input, &t, &mut flags);

        assert_eq!(
            flags.len(),
            1,
            "LeakedWatcher must suppress duplicate Orphan"
        );
        assert_eq!(flags[0].code, FlagCode::LeakedWatcher);
        assert_eq!(flags[0].severity, Severity::Warn);
        assert_eq!(
            flags[0].reason,
            "orphaned, owner exited, up 10 h, 36 copies"
        );

        let group = GroupFlagInput {
            owner: OwnerKind::App,
            name: "tail -F worker.log",
            process_count: 49,
            watcher_count: 49,
            cpu_cores_avg_10m: 0.0,
            private_bytes: 100 * (1 << 20),
            logical_cpus: 32,
        };
        let mut gflags = Vec::new();
        group_flags(&group, &t, &mut gflags);
        assert_eq!(gflags.len(), 1);
        assert_eq!(gflags[0].code, FlagCode::Swarm);
        assert_eq!(gflags[0].severity, Severity::Warn);
        assert_eq!(gflags[0].reason, "49 watchers");
    }

    // -- MemoryHog exemptions (browser, game, content, local model) -------------------------------

    #[test]
    fn browser_at_6gb_is_clean_and_game_at_20gb_is_info_while_growth_warns() {
        let t = Thresholds::default();

        let ff_facts = base_facts("firefox.exe", None, None);
        let ff_class = classify(&ff_facts);
        let mut ff_input = base_input(ff_facts, &ff_class);
        ff_input.private_bytes = 6 * GIB;
        let mut ff_flags = Vec::new();
        process_flags(&ff_input, &t, &mut ff_flags);
        assert!(ff_flags.is_empty(), "browser at 6 GB should not flag");

        let game_facts = base_facts(
            "NuclearOption.exe",
            Some(r"D:\SteamLibrary\steamapps\common\Nuclear Option\NuclearOption.exe"),
            None,
        );
        let game_class = classify(&game_facts);

        // 15 GiB (< 2x critical = 16 GiB) -> nothing.
        let mut game_15 = base_input(game_facts, &game_class);
        game_15.owner = OwnerKind::Game;
        game_15.private_bytes = 15 * GIB;
        let mut out_15 = Vec::new();
        process_flags(&game_15, &t, &mut out_15);
        assert!(out_15.is_empty(), "game below 2x critical should not flag");

        // 20 GiB (>= 2x critical = 16 GiB) -> Info only (games are large by nature).
        let mut game_20 = base_input(game_facts, &game_class);
        game_20.owner = OwnerKind::Game;
        game_20.private_bytes = 20 * GIB;
        let mut out_20 = Vec::new();
        process_flags(&game_20, &t, &mut out_20);
        assert_eq!(out_20.len(), 1);
        assert_eq!(out_20[0].code, FlagCode::MemoryHog);
        assert_eq!(out_20[0].severity, Severity::Info);
        assert_eq!(out_20[0].reason, "20.0 GB commit");

        // Active memory leak in a game still triggers MemoryGrowth at Warn.
        let mut game_leaking = base_input(game_facts, &game_class);
        game_leaking.owner = OwnerKind::Game;
        game_leaking.private_bytes = (18.9 * GIB as f64) as u64;
        game_leaking.private_delta_10m = (1.5 * GIB as f64) as i64;
        let mut out_leak = Vec::new();
        process_flags(&game_leaking, &t, &mut out_leak);
        assert!(out_leak.iter().any(|f| {
            f.code == FlagCode::MemoryHog
                && f.severity == Severity::Info
                && f.reason == "18.9 GB commit"
        }));
        assert!(
            out_leak
                .iter()
                .any(|f| { f.code == FlagCode::MemoryGrowth && f.severity == Severity::Warn })
        );
    }

    // -- Threshold boundary precision (at threshold -> flagged, just below -> not) ----------------

    #[test]
    fn threshold_boundaries_are_inclusive_across_all_numeric_rules() {
        let t = Thresholds::default();
        let facts = base_facts("python.exe", None, Some("python.exe worker.py"));
        let class = classify(&facts);

        // Runaway age & CPU boundaries.
        let mut just_below_age = base_input(facts, &class);
        just_below_age.age_secs = t.runaway_min_age_secs - 1;
        just_below_age.cpu_cores_avg_10m = t.runaway_min_cores;
        let mut out = Vec::new();
        process_flags(&just_below_age, &t, &mut out);
        assert!(out.is_empty());

        let mut just_below_cpu = base_input(facts, &class);
        just_below_cpu.age_secs = t.runaway_min_age_secs;
        just_below_cpu.cpu_cores_avg_10m = t.runaway_min_cores - 0.001;
        process_flags(&just_below_cpu, &t, &mut out);
        assert!(out.is_empty());

        let mut at_warn = base_input(facts, &class);
        at_warn.age_secs = t.runaway_min_age_secs;
        at_warn.cpu_cores_avg_10m = t.runaway_min_cores;
        process_flags(&at_warn, &t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, FlagCode::Runaway);
        assert_eq!(out[0].severity, Severity::Warn);

        out.clear();
        let mut at_crit = base_input(facts, &class);
        at_crit.age_secs = t.runaway_min_age_secs;
        at_crit.cpu_cores_avg_10m = t.runaway_critical_cores;
        process_flags(&at_crit, &t, &mut out);
        assert_eq!(out[0].severity, Severity::Critical);

        // MemoryHog boundaries.
        out.clear();
        let mut mem_below = base_input(facts, &class);
        mem_below.private_bytes = t.memory_warn_bytes - 1;
        process_flags(&mem_below, &t, &mut out);
        assert!(out.is_empty());

        let mut mem_warn = base_input(facts, &class);
        mem_warn.private_bytes = t.memory_warn_bytes;
        process_flags(&mem_warn, &t, &mut out);
        assert_eq!(out[0].code, FlagCode::MemoryHog);
        assert_eq!(out[0].severity, Severity::Warn);

        out.clear();
        let mut mem_crit = base_input(facts, &class);
        mem_crit.private_bytes = t.memory_critical_bytes;
        process_flags(&mem_crit, &t, &mut out);
        assert_eq!(out[0].code, FlagCode::MemoryHog);
        assert_eq!(out[0].severity, Severity::Critical);

        // MemoryGrowth boundary.
        out.clear();
        let mut grow_below = base_input(facts, &class);
        grow_below.private_delta_10m = t.growth_warn_bytes - 1;
        process_flags(&grow_below, &t, &mut out);
        assert!(out.is_empty());

        let mut grow_at = base_input(facts, &class);
        grow_at.private_delta_10m = t.growth_warn_bytes;
        process_flags(&grow_at, &t, &mut out);
        assert_eq!(out[0].code, FlagCode::MemoryGrowth);

        // UnexpectedGpu boundary.
        out.clear();
        let mut gpu_below = base_input(facts, &class);
        gpu_below.gpu_pct = t.gpu_heavy_pct - 0.1;
        process_flags(&gpu_below, &t, &mut out);
        assert!(out.is_empty());

        let mut gpu_at = base_input(facts, &class);
        gpu_at.gpu_pct = t.gpu_heavy_pct;
        process_flags(&gpu_at, &t, &mut out);
        assert_eq!(out[0].code, FlagCode::UnexpectedGpu);

        // LeakedWatcher age and duplicate count boundaries.
        let w_facts = base_facts("tail.exe", None, Some("tail.exe -F app.log"));
        let w_class = classify(&w_facts);
        out.clear();
        let mut w_below = base_input(w_facts, &w_class);
        w_below.age_secs = t.watcher_max_age_secs - 1;
        w_below.same_label_count = 2;
        process_flags(&w_below, &t, &mut out);
        assert!(out.is_empty());

        let mut w_at_age = base_input(w_facts, &w_class);
        w_at_age.age_secs = t.watcher_max_age_secs;
        process_flags(&w_at_age, &t, &mut out);
        assert_eq!(out[0].code, FlagCode::LeakedWatcher);

        out.clear();
        let mut w_at_dup = base_input(w_facts, &w_class);
        w_at_dup.same_label_count = 3;
        process_flags(&w_at_dup, &t, &mut out);
        assert_eq!(out[0].code, FlagCode::LeakedWatcher);

        // Group Swarm boundaries.
        out.clear();
        let g_below = GroupFlagInput {
            owner: OwnerKind::App,
            name: "app",
            process_count: 5 * t.swarm_count - 1,
            watcher_count: t.swarm_count - 1,
            cpu_cores_avg_10m: 0.0,
            private_bytes: 0,
            logical_cpus: 32,
        };
        group_flags(&g_below, &t, &mut out);
        assert!(out.is_empty());

        let g_at_proc = GroupFlagInput {
            process_count: 5 * t.swarm_count,
            ..g_below
        };
        group_flags(&g_at_proc, &t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, FlagCode::Swarm);
        assert_eq!(out[0].severity, Severity::Info);

        out.clear();
        let g_at_watch = GroupFlagInput {
            watcher_count: t.swarm_count,
            ..g_below
        };
        group_flags(&g_at_watch, &t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, FlagCode::Swarm);
        assert_eq!(out[0].severity, Severity::Warn);
    }

    // -- TempDirExe, KnownBadName, UnexpectedGpu exemptions, Orphan severity, append semantics ----

    #[test]
    fn temp_dir_exe_is_info_only_and_matches_all_three_folders_case_insensitively() {
        let t = Thresholds::default();
        for path in [
            r"C:\Users\me\AppData\Local\Temp\scratch\tool.exe",
            r"C:/WINDOWS/TEMP/helper.exe",
            r"D:\Users\me\Downloads\installer.exe",
        ] {
            let facts = base_facts("tool.exe", Some(path), None);
            let class = classify(&facts);
            let input = base_input(facts, &class);
            let mut out = Vec::new();
            process_flags(&input, &t, &mut out);
            assert_eq!(out.len(), 1, "expected TempDirExe for {path}");
            assert_eq!(out[0].code, FlagCode::TempDirExe);
            assert_eq!(out[0].severity, Severity::Info);
        }

        // Sibling prefix folder like `\Downloads_old\` must not false-match.
        let safe = base_facts(
            "tool.exe",
            Some(r"C:\Users\me\Downloads_old\tool.exe"),
            None,
        );
        let class = classify(&safe);
        let mut out = Vec::new();
        process_flags(&base_input(safe, &class), &t, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn known_bad_miner_names_are_critical() {
        let t = Thresholds::default();
        for exe in [
            "xmrig.exe",
            "XMRIG-CUDA.EXE",
            "nheqminer.exe",
            "t-rex.exe",
            "lolMiner.exe",
            "nbminer.exe",
            "PhoenixMiner.exe",
            "ccminer.exe",
            "NiceHash.exe",
        ] {
            let facts = base_facts(exe, None, None);
            let class = classify(&facts);
            let mut out = Vec::new();
            process_flags(&base_input(facts, &class), &t, &mut out);
            assert!(
                out.iter()
                    .any(|f| f.code == FlagCode::KnownBadName && f.severity == Severity::Critical),
                "expected KnownBadName Critical for {exe}"
            );
        }
    }

    #[test]
    fn unexpected_gpu_exempts_games_browsers_content_agents_local_models_and_system() {
        let t = Thresholds::default();

        let exempt_cases: &[(&str, Option<&str>, OwnerKind)] = &[
            (
                "NuclearOption.exe",
                Some(r"D:\steamapps\common\Nuclear Option\NuclearOption.exe"),
                OwnerKind::Game,
            ),
            ("firefox.exe", None, OwnerKind::App),
            ("blender.exe", None, OwnerKind::App),
            ("ollama.exe", None, OwnerKind::Agent),
            ("python.exe", None, OwnerKind::Agent), // agent-owned
            ("dwm.exe", None, OwnerKind::System),
        ];

        for &(img, path, owner) in exempt_cases {
            let facts = base_facts(img, path, None);
            let class = classify(&facts);
            let mut input = base_input(facts, &class);
            input.owner = owner;
            input.gpu_pct = 90.0;
            let mut out = Vec::new();
            process_flags(&input, &t, &mut out);
            assert!(
                !out.iter().any(|f| f.code == FlagCode::UnexpectedGpu),
                "{img} ({owner:?}) should be exempt from UnexpectedGpu"
            );
        }

        // Plain non-graphics tool running standalone at 60% GPU -> Warn.
        let facts = base_facts("python.exe", None, Some("python.exe train.py"));
        let class = classify(&facts);
        let mut input = base_input(facts, &class);
        input.owner = OwnerKind::App;
        input.gpu_pct = 60.0;
        let mut out = Vec::new();
        process_flags(&input, &t, &mut out);
        assert!(
            out.iter()
                .any(|f| f.code == FlagCode::UnexpectedGpu && f.severity == Severity::Warn)
        );
    }

    #[test]
    fn orphan_is_info_when_idle_and_young_and_warn_when_busy_or_old() {
        let t = Thresholds::default();
        let facts = base_facts("bash.exe", None, Some("bash.exe -c sleep"));
        let class = classify(&facts);

        let mut idle_young = base_input(facts, &class);
        idle_young.orphaned = true;
        idle_young.age_secs = 300;
        idle_young.cpu_cores_avg_10m = 0.01;
        let mut out = Vec::new();
        process_flags(&idle_young, &t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, FlagCode::Orphan);
        assert_eq!(out[0].severity, Severity::Info);

        out.clear();
        let mut busy = base_input(facts, &class);
        busy.orphaned = true;
        busy.cpu_cores_avg_10m = 0.05;
        process_flags(&busy, &t, &mut out);
        assert_eq!(out[0].severity, Severity::Warn);

        out.clear();
        let mut old = base_input(facts, &class);
        old.orphaned = true;
        old.age_secs = t.watcher_max_age_secs;
        process_flags(&old, &t, &mut out);
        assert_eq!(out[0].severity, Severity::Warn);
    }

    #[test]
    fn process_flags_and_group_flags_append_without_clearing_out() {
        let sentinel = Flag {
            severity: Severity::Info,
            code: FlagCode::TempDirExe,
            reason: "pre-existing".to_string(),
        };
        let t = Thresholds::default();

        let facts = base_facts("xmrig.exe", None, None);
        let class = classify(&facts);
        let mut out = vec![sentinel.clone()];
        process_flags(&base_input(facts, &class), &t, &mut out);
        assert_eq!(out[0], sentinel);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].code, FlagCode::KnownBadName);

        let group = GroupFlagInput {
            owner: OwnerKind::App,
            name: "tail -F worker.log",
            process_count: 12,
            watcher_count: 12,
            cpu_cores_avg_10m: 0.0,
            private_bytes: 0,
            logical_cpus: 32,
        };
        group_flags(&group, &t, &mut out);
        assert_eq!(out[0], sentinel);
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].code, FlagCode::Swarm);
    }

    #[test]
    fn orphaned_watcher_emits_only_leaked_watcher_without_duplicate_orphan() {
        let t = Thresholds::default();
        let facts = base_facts("tail.exe", None, Some("tail.exe -F worker.log"));
        let class = classify(&facts);
        let mut input = base_input(facts, &class);
        input.orphaned = true;
        input.age_secs = 172 * HOUR;
        input.same_label_count = 36;

        let mut out = Vec::new();
        process_flags(&input, &t, &mut out);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, FlagCode::LeakedWatcher);
        assert_eq!(out[0].severity, Severity::Warn);
        assert_eq!(out[0].reason, "orphaned, up 172 h, 36 copies");
        assert!(!out.iter().any(|f| f.code == FlagCode::Orphan));
    }

    #[test]
    fn orphaned_pipeline_utilities_are_flagged_while_gui_apps_are_not() {
        let t = Thresholds::default();

        // 172 h orphaned `grep` from a dead `tail -F | grep` pipeline -> Orphan Warn.
        let grep_facts = base_facts("grep.exe", None, Some("grep.exe --line-buffered -E FAIL"));
        let grep_class = classify(&grep_facts);
        let mut grep_in = base_input(grep_facts, &grep_class);
        grep_in.orphaned = true;
        grep_in.age_secs = 172 * HOUR;
        let mut out = Vec::new();
        process_flags(&grep_in, &t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, FlagCode::Orphan);
        assert_eq!(out[0].severity, Severity::Warn);
        assert_eq!(out[0].reason, "orphaned, up 172 h");

        // Young, idle orphaned pipeline / CLI utilities -> Orphan Info.
        for (img, cmd) in [
            ("cut.exe", Some("cut.exe -d: -f1")),
            ("sed.exe", Some("sed.exe -n 1p")),
            ("sleep.exe", Some("sleep.exe 60")),
            ("curl.exe", Some("curl.exe https://example.com")),
            ("git.exe", Some("git.exe fetch")),
        ] {
            let facts = base_facts(img, None, cmd);
            let class = classify(&facts);
            let mut input = base_input(facts, &class);
            input.orphaned = true;
            input.age_secs = 300;
            out.clear();
            process_flags(&input, &t, &mut out);
            assert_eq!(out.len(), 1, "expected Orphan Info for {img}");
            assert_eq!(out[0].code, FlagCode::Orphan, "{img}");
            assert_eq!(out[0].severity, Severity::Info, "{img}");
        }

        // Detached `git fsmonitor--daemon` is intentionally orphaned -> nothing.
        let fsm_facts = base_facts(
            "git.exe",
            None,
            Some("git fsmonitor--daemon run --detach --ipc-threads=8"),
        );
        let fsm_class = classify(&fsm_facts);
        let mut fsm_in = base_input(fsm_facts, &fsm_class);
        fsm_in.orphaned = true;
        fsm_in.age_secs = 200 * HOUR;
        out.clear();
        process_flags(&fsm_in, &t, &mut out);
        assert!(
            out.is_empty(),
            "git fsmonitor--daemon must not flag as Orphan"
        );

        // Orphaned GUI apps and launchers must NOT trigger Orphan even when very old.
        for img in [
            "Discord.exe",
            "SpotifyLauncher.exe",
            "firefox.exe",
            "Code.exe",
            "explorer.exe",
        ] {
            let facts = base_facts(img, None, None);
            let class = classify(&facts);
            let mut input = base_input(facts, &class);
            input.orphaned = true;
            input.age_secs = 200 * HOUR;
            out.clear();
            process_flags(&input, &t, &mut out);
            assert!(
                !out.iter().any(|f| f.code == FlagCode::Orphan),
                "GUI app / launcher {img} must not flag as Orphan"
            );
        }
    }

    #[test]
    fn nan_metrics_never_trigger_runaway_or_unexpected_gpu() {
        let t = Thresholds::default();
        let facts = base_facts("python.exe", None, Some("python.exe worker.py"));
        let class = classify(&facts);
        let mut input = base_input(facts, &class);
        input.age_secs = 10 * HOUR;
        input.cpu_cores_avg_10m = f32::NAN;
        input.gpu_pct = f32::NAN;

        let mut out = Vec::new();
        process_flags(&input, &t, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn handle_and_thread_leaks_flag_growth_and_caps_while_exempting_system() {
        let t = Thresholds::default();
        let facts = base_facts("worker.exe", Some(r"C:\Apps\worker.exe"), None);
        let class = classify(&facts);

        // Monotonic handle growth leak (below absolute cap).
        let mut input = base_input(facts, &class);
        input.handle_count = 3_200;
        input.handle_delta_10m = 1_600;
        let mut out = Vec::new();
        process_flags(&input, &t, &mut out);
        assert!(
            out.iter()
                .any(|f| f.code == FlagCode::HandleLeak && f.severity == Severity::Warn)
        );

        // Critical handle count.
        input.handle_count = 26_000;
        out.clear();
        process_flags(&input, &t, &mut out);
        assert!(
            out.iter()
                .any(|f| f.code == FlagCode::HandleLeak && f.severity == Severity::Critical)
        );

        // Monotonic thread growth leak.
        let mut t_in = base_input(facts, &class);
        t_in.thread_count = 250;
        t_in.thread_delta_10m = 120;
        out.clear();
        process_flags(&t_in, &t, &mut out);
        assert!(
            out.iter()
                .any(|f| f.code == FlagCode::ThreadLeak && f.severity == Severity::Warn)
        );

        // System PID 4 with 20k handles & 600 threads stays clean.
        let sys_facts = base_facts("System", None, None);
        let sys_class = classify(&sys_facts);
        let mut sys_in = base_input(sys_facts, &sys_class);
        sys_in.owner = OwnerKind::System;
        sys_in.handle_count = 25_000;
        sys_in.thread_count = 600;
        out.clear();
        process_flags(&sys_in, &t, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn hung_detects_unresponsive_gui_windows_and_zero_io_stuck_loops() {
        let t = Thresholds::default();
        let gui_facts = base_facts("editor.exe", Some(r"C:\Apps\editor.exe"), None);
        let gui_class = classify(&gui_facts);
        let mut input = base_input(gui_facts, &gui_class);
        input.hung_secs = 9;
        let mut out = Vec::new();
        process_flags(&input, &t, &mut out);
        assert!(out.is_empty());

        input.hung_secs = 15;
        process_flags(&input, &t, &mut out);
        assert!(
            out.iter()
                .any(|f| f.code == FlagCode::Hung && f.severity == Severity::Warn)
        );

        input.hung_secs = 75;
        out.clear();
        process_flags(&input, &t, &mut out);
        assert!(
            out.iter()
                .any(|f| f.code == FlagCode::Hung && f.severity == Severity::Critical)
        );

        // Zero-I/O hot script loop after 40 min.
        let ps_facts = base_facts(
            "pwsh.exe",
            Some(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Some("pwsh.exe -File loop.ps1"),
        );
        let ps_class = classify(&ps_facts);
        let mut ps_in = base_input(ps_facts, &ps_class);
        ps_in.age_secs = 40 * 60;
        ps_in.cpu_cores_avg_10m = 0.85;
        ps_in.io_delta_10m = None; // no 10m baseline yet -> clean
        out.clear();
        process_flags(&ps_in, &t, &mut out);
        assert!(!out.iter().any(|f| f.code == FlagCode::Hung));

        ps_in.io_delta_10m = Some(0); // observed 0 B I/O over full window -> flagged!
        process_flags(&ps_in, &t, &mut out);
        assert!(
            out.iter()
                .any(|f| f.code == FlagCode::Hung && f.severity == Severity::Warn)
        );
    }

    #[test]
    fn suspicious_spawn_warns_on_unverifiable_protected_names_but_not_pseudo_processes() {
        const SYSTEM: &str = "system image name with unverifiable path";
        const TERMINAL: &str = "terminal image name with unverifiable path";
        for (exe, reason) in [
            ("svchost.exe", SYSTEM),
            ("csrss.exe", SYSTEM),
            ("lsass.exe", SYSTEM),
            ("dwm.exe", SYSTEM),
            ("explorer.exe", SYSTEM),
            ("conhost.exe", SYSTEM),
            ("spoolsv.exe", SYSTEM),
            ("MsMpEng.exe", SYSTEM),
            ("wt.exe", TERMINAL),
            ("WindowsTerminal.exe", TERMINAL),
            ("OpenConsole.exe", TERMINAL),
        ] {
            let facts = base_facts(exe, None, None);
            let mut out = Vec::new();
            static_process_flags(&facts, &mut out);
            assert_eq!(
                out,
                vec![Flag {
                    severity: Severity::Warn,
                    code: FlagCode::SuspiciousSpawn,
                    reason: reason.to_string(),
                }],
                "unknown-path {exe}"
            );
        }

        // Pseudo-processes and ordinary names with unknown paths stay unflagged.
        for exe in [
            "System",
            "Registry",
            "Memory Compression",
            "Secure System",
            "System Idle Process",
            "myapp.exe",
        ] {
            let facts = base_facts(exe, None, None);
            let mut out = Vec::new();
            static_process_flags(&facts, &mut out);
            assert!(out.is_empty(), "{exe} must not flag, got {out:?}");
        }
    }

    #[test]
    fn windows_names_are_ordinary_programs_on_other_systems() {
        let flags = |facts: &ProcFacts<'_>| {
            let mut out = Vec::new();
            static_process_flags(facts, &mut out);
            out
        };
        // Wine runs its own copies, and `wt` and `services` are ordinary Linux program names.
        for (image, exe) in [
            ("services.exe", Some("/usr/lib/wine/x86_64-unix/wine64")),
            ("explorer.exe", Some("/usr/lib/wine/x86_64-unix/wine64")),
            ("svchost.exe", None),
            ("wt", Some("/usr/bin/wt")),
            ("wt", None),
        ] {
            let mut facts = base_facts(image, exe, None);
            assert!(!flags(&facts).is_empty(), "{image} on Windows");
            facts.windows = false;
            assert_eq!(flags(&facts), [], "{image} on Linux or macOS");
        }
        // What a command line does is judged on every system.
        let mut facts = base_facts(
            "pwsh",
            Some("/usr/bin/pwsh"),
            Some("pwsh -WindowStyle Hidden -EncodedCommand SQBFAFgA"),
        );
        facts.windows = false;
        assert_eq!(flags(&facts).len(), 1);
    }

    #[test]
    fn suspicious_spawn_catches_os_masquerade_and_lolbins_without_false_positives() {
        let t = Thresholds::default();
        let mut out = Vec::new();

        // Spoofed OS & terminal images on other drives, writable Windows subfolders, and user dirs -> Critical.
        for (exe, spoof_path) in [
            (
                "svchost.exe",
                r"C:\Users\dev\AppData\Local\Temp\svchost.exe",
            ),
            ("svchost.exe", r"D:\x\windows\svchost.exe"),
            ("svchost.exe", r"D:\Windows\svchost.exe"),
            ("svchost.exe", r"C:\Windows\Temp\svchost.exe"),
            ("svchost.exe", r"C:\Windows\Tasks\svchost.exe"),
            ("ctfmon.exe", r"C:\Users\dev\Downloads\ctfmon.exe"),
            ("wt.exe", r"C:\Users\dev\AppData\Roaming\wt.exe"),
        ] {
            out.clear();
            let fake = base_facts(exe, Some(spoof_path), None);
            static_process_flags(&fake, &mut out);
            assert!(
                out.iter().any(|f| {
                    f.code == FlagCode::SuspiciousSpawn && f.severity == Severity::Critical
                }),
                "expected Critical SuspiciousSpawn for {exe} at {spoof_path}"
            );
        }

        // Real svchost.exe in System32 -> clean.
        out.clear();
        let real = base_facts(
            "svchost.exe",
            Some(r"C:\Windows\System32\svchost.exe"),
            Some("svchost.exe -k netsvcs"),
        );
        static_process_flags(&real, &mut out);
        assert!(out.is_empty());

        // Encoded hidden PowerShell (including short `-e` / `-en` forms) -> Warn SuspiciousSpawn.
        for cmd in [
            "powershell.exe -WindowStyle Hidden -EncodedCommand SQBFAFgA",
            "powershell.exe -w hidden -e SQBFAFgA",
            "pwsh.exe -en SQBFAFgA -Command iex",
        ] {
            out.clear();
            let enc_ps = base_facts(
                "powershell.exe",
                Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
                Some(cmd),
            );
            static_process_flags(&enc_ps, &mut out);
            assert!(
                out.iter().any(|f| {
                    f.code == FlagCode::SuspiciousSpawn && f.severity == Severity::Warn
                }),
                "expected Warn SuspiciousSpawn for {cmd}"
            );
        }

        // Normal interactive PowerShell mentioning `iexplore` must stay clean.
        out.clear();
        let normal_ps = base_facts(
            "pwsh.exe",
            Some(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Some("pwsh.exe -e SQBFAFgA iexplore.exe"),
        );
        static_process_flags(&normal_ps, &mut out);
        assert!(out.is_empty());
        let _ = t;
    }
}
