//! Shared data model between the platform collector (`hogwatch-engine`) and the pure rules in `hogwatch-core`.
//!
//! Nothing in this crate may call an OS API, read a clock, touch the file system, or use randomness:
//! every input arrives as an argument, so every classification and flag rule is deterministic and unit-testable.

/// Facts about one live process, exactly as the collector observed them. Borrowed so the collector can
/// pass them without allocating. `classify` is called once per process lifetime (keyed by pid +
/// creation time), never per tick.
#[derive(Debug, Clone, Copy)]
pub struct ProcFacts<'a> {
    pub pid: u32,
    /// Parent pid recorded at creation. 0 = none. The parent may have exited and the pid may have been
    /// reused; the collector checks that, the rules must not assume the parent exists.
    pub parent_pid: u32,
    /// Kernel image name, e.g. "pwsh.exe", "System", "Registry", "Memory Compression". Case as reported.
    pub image: &'a str,
    /// Full Win32 path of the executable, when the process could be opened (same-user processes).
    /// `None` for protected / other-user / system processes.
    pub exe_path: Option<&'a str>,
    /// Full command line when readable, else `None`. May contain quotes, `\\?\` prefixes, odd spacing.
    pub cmdline: Option<&'a str>,
    /// Windows session id. 0 = the services session.
    pub session_id: u32,
    /// Actual OS `%SystemRoot%` directory (e.g. `C:\Windows`) supplied by the collector; defaults to
    /// `C:\Windows` when `None` in pure unit tests.
    pub system_root: Option<&'a str>,
    /// The process runs on Windows. False on Linux and macOS, where a program can share a Windows
    /// image name, for example under Wine, and never has a Windows system path.
    pub windows: bool,
}

/// What a process *is*, judged only from its own facts. The collector walks the parent chain and uses
/// the roles to decide which group ("owner") each process's cost is charged to:
/// the nearest `Agent` or `Game` ancestor-or-self owns it; otherwise the topmost non-`Launcher`
/// ancestor below a launcher (the "app root") owns it; `System` processes are charged to Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// An AI agent harness. Owns everything it spawns (unless a nearer agent/game sits in between).
    Agent(AgentKind),
    /// A game. Owns everything it spawns.
    Game,
    /// Plumbing that starts other programs but must never be charged for them:
    /// explorer, svchost, services, wininit, winlogon, conhost, OpenConsole, WindowsTerminal,
    /// sihost, RuntimeBroker, the "System Idle Process" (pid 0) and similar.
    Launcher,
    /// Core OS / driver / security processes charged to the "Windows" group:
    /// System, Registry, smss, csrss, lsass, dwm, Memory Compression, MsMpEng, audiodg, fontdrvhost ...
    System,
    /// Everything else: user apps, shells, tools, runtimes.
    Plain,
}

/// Which agent harness a process is the root of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    /// Anthropic Claude Code CLI (`claude.exe`; or `node.exe` running a `claude-code` / `@anthropic-ai` script).
    ClaudeCode,
    /// Google Antigravity CLI (`agy.exe`).
    Antigravity,
    /// OpenAI Codex CLI (`codex.exe`, including its `app-server` daemon).
    Codex,
    /// Mistral Vibe CLI.
    MistralVibe,
    /// Google Gemini CLI (`node.exe` running `@google/gemini-cli`, or `gemini.exe`).
    GeminiCli,
    /// Cursor agent / Cursor app helper processes acting as an agent.
    Cursor,
    /// A local model server (ollama, llama-server, lmstudio ...). Not an agent, but owns its runners.
    LocalModel,
    /// Recognisably an AI agent but none of the above (aider, opencode, goose, kimi ...).
    OtherAi,
}

/// Coarse kind of a non-agent process, used for the row glyph and by the suspicion rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolKind {
    /// Interactive or scripted shell: pwsh, powershell, cmd, bash, sh, zsh, nu, wsl.
    Shell,
    /// Language runtime / interpreter running a script: node, python, uv, deno, bun, java, dotnet (run).
    Runtime,
    /// Compilers / build drivers: cargo, rustc, link, cl, msbuild, dotnet build, cmake, ninja, make, clang.
    Build,
    /// Search / file tools: rg, fd, grep, find, fzf, bat, ...
    Search,
    /// Version control: git, jj, gh, lazygit, delta.
    Vcs,
    /// Log followers and pollers: `tail -f/-F`, `Get-Content -Wait`, watchers.
    Watcher,
    /// Network / transfer: curl, wget, ssh, rclone, aws, http servers.
    Network,
    /// Heavy content tools: blender, Unity, Unreal, ffmpeg, tesseract, magick.
    Content,
    /// Backup / sync: restic, robocopy, rsync, OneDrive.
    Backup,
    /// Web browsers and webviews: firefox, chrome, msedge, msedgewebview2, brave.
    Browser,
    /// Editors / IDEs: Code, Cursor (when not acting as agent), nvim, devenv, rider.
    Editor,
    /// Anything else.
    Other,
}

/// The classification of one process. Produced once per process lifetime, so `String` fields are fine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    pub role: Role,
    pub tool: ToolKind,
    /// Short, human label for this process's row. Prefer what the process is *doing* over its image:
    /// "pwsh · diff.ps1", "python · http.server", "tail -F worker.log", "cargo build", "rg", "firefox".
    /// At most ~48 chars; never empty (fall back to the image name without ".exe").
    pub label: String,
    /// Display name for the group this process heads when it ends up as an app root, e.g. "Firefox",
    /// "Windows Terminal", "Discord", "pwsh · backup.ps1". Processes with equal `app_name` that are each
    /// app roots are merged into one group, so name families consistently ("firefox.exe" -> "Firefox").
    pub app_name: String,
    /// Agent-only detail parsed from the command line, e.g. Antigravity "conv 1a2b3c4d",
    /// Codex "app-server daemon", "headless -p", a model name. `None` for non-agents.
    pub agent_detail: Option<String>,
    /// Game-only title, e.g. the folder under `steamapps\common` ("Nuclear Option"). `None` for non-games.
    pub game_title: Option<String>,
}

/// How a group was formed; passed to the suspicion rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OwnerKind {
    Agent,
    Game,
    /// An ordinary user app (browser, chat app, editor, terminal shells ...).
    App,
    /// Started by a service host / scheduled task (svchost, services) rather than by the user.
    Background,
    /// The Windows group.
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Worth knowing, no action needed (e.g. runs from a temp folder).
    Info,
    /// Probably wasteful; look at it (e.g. orphaned watcher, 5 GB private memory).
    Warn,
    /// Almost certainly a problem now (e.g. a script at 1.6 cores for 30 hours).
    Critical,
}

/// Stable identifier of a rule, so the UI can filter and the tests can assert on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlagCode {
    /// A tool/script/shell burning CPU for a long time.
    Runaway,
    /// Very large private memory for its kind.
    MemoryHog,
    /// Private memory grew a lot recently (possible leak).
    MemoryGrowth,
    /// Its parent exited; nothing will ever reap it.
    Orphan,
    /// A log follower / poller left running (old, orphaned, or one of many on the same file).
    LeakedWatcher,
    /// Executable runs from a temp / downloads folder.
    TempDirExe,
    /// Matches a known crypto-miner or similar unwanted program.
    KnownBadName,
    /// Uses the GPU heavily while not being a game, browser, content tool or agent.
    UnexpectedGpu,
    /// A group-level oddity (e.g. dozens of identical processes).
    Swarm,
    /// Abnormal handle accumulation or sustained handle leak over 10 minutes.
    HandleLeak,
    /// Abnormal thread count or sustained thread leak over 10 minutes.
    ThreadLeak,
    /// GUI window unresponsive to messages, or hot script spinning with zero I/O progress.
    Hung,
    /// Structural security anomaly (Windows system image masquerading outside SystemRoot, or suspicious LOLBin/encoded command).
    SuspiciousSpawn,
}

/// One finding. `reason` is a complete, specific sentence fragment with the numbers that triggered it,
/// e.g. "1.6 cores avg for 30 h", "7.3 GB commit", "36 copies of tail -F worker.log".
#[derive(Debug, Clone, PartialEq)]
pub struct Flag {
    pub severity: Severity,
    pub code: FlagCode,
    pub reason: String,
}

/// Everything the per-process suspicion rules may look at. CPU is in **cores** (1.0 = one logical CPU
/// fully busy; the machine has `logical_cpus` of them). Averages are over min(age, window).
#[derive(Debug, Clone, Copy)]
pub struct FlagInput<'a> {
    pub facts: ProcFacts<'a>,
    pub class: &'a Class,
    /// Kind of the group this process is charged to.
    pub owner: OwnerKind,
    /// The owning agent process is still alive (always `true` when `owner != Agent`).
    pub owner_alive: bool,
    /// The recorded parent no longer exists (or its pid was reused by a younger process).
    pub orphaned: bool,
    pub age_secs: u64,
    pub cpu_cores_now: f32,
    pub cpu_cores_avg_1m: f32,
    pub cpu_cores_avg_10m: f32,
    /// Private committed bytes (what the process alone is charged for).
    pub private_bytes: u64,
    /// Change of `private_bytes` over the last 10 minutes (or since birth if younger). Negative = shrank.
    pub private_delta_10m: i64,
    /// Busiest GPU engine use by this process, 0..=100.
    pub gpu_pct: f32,
    /// Number of live processes whose `Class::label` equals this one's (including itself).
    pub same_label_count: u32,
    pub logical_cpus: u32,
    /// Current open kernel handle count.
    pub handle_count: u32,
    /// Change in `handle_count` over the last 10 minutes (negative = closed).
    pub handle_delta_10m: i64,
    /// Current OS thread count.
    pub thread_count: u32,
    /// Change in `thread_count` over the last 10 minutes (negative = exited).
    pub thread_delta_10m: i64,
    /// Total read+write I/O bytes observed over the last 10 minutes once a full 10-minute baseline exists.
    pub io_delta_10m: Option<u64>,
    /// Consecutive seconds a visible top-level window of this process has been unresponsive.
    pub hung_secs: u64,
}

/// Group-level inputs for `group_flags`.
#[derive(Debug, Clone, Copy)]
pub struct GroupFlagInput<'a> {
    pub owner: OwnerKind,
    pub name: &'a str,
    pub process_count: u32,
    /// Of those, how many are `ToolKind::Watcher`.
    pub watcher_count: u32,
    pub cpu_cores_avg_10m: f32,
    pub private_bytes: u64,
    pub logical_cpus: u32,
}

/// Tunable thresholds. `Default` holds the shipped values; every rule reads them from here so the UI can
/// show them and tests can vary them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// Runaway: minimum age before a busy tool counts as runaway (seconds).
    pub runaway_min_age_secs: u64,
    /// Runaway: minimum 10-minute average CPU (cores).
    pub runaway_min_cores: f32,
    /// Runaway escalates to Critical at this many cores.
    pub runaway_critical_cores: f32,
    /// MemoryHog for non-game, non-browser processes: Warn above this many private bytes.
    pub memory_warn_bytes: u64,
    /// MemoryHog: Critical above this many private bytes.
    pub memory_critical_bytes: u64,
    /// MemoryGrowth: private growth over 10 min that is suspicious (bytes).
    pub growth_warn_bytes: i64,
    /// LeakedWatcher: watchers older than this are leaked (seconds).
    pub watcher_max_age_secs: u64,
    /// Swarm: a group with at least this many processes of one label is flagged.
    pub swarm_count: u32,
    /// UnexpectedGpu: busiest-engine percent that counts as heavy.
    pub gpu_heavy_pct: f32,
    /// HandleLeak: Warn above this many open handles (non-system; doubled for heavy apps/browsers/games).
    pub handle_warn: u32,
    /// HandleLeak: Critical above this many open handles (non-system; doubled for heavy apps).
    pub handle_critical: u32,
    /// HandleLeak: 10-minute handle growth that signals a leak (requires `handle_count >= 2_500`).
    pub handle_growth_warn: i64,
    /// ThreadLeak: Warn above this many live threads (non-system; doubled for heavy apps).
    pub thread_warn: u32,
    /// ThreadLeak: Critical above this many live threads (non-system; doubled for heavy apps).
    pub thread_critical: u32,
    /// ThreadLeak: 10-minute thread growth that signals a leak (requires `thread_count >= 200`).
    pub thread_growth_warn: i64,
    /// Hung: consecutive seconds a visible GUI window must be unresponsive before flagging.
    pub hung_window_secs: u64,
    /// Hung: minimum process age (seconds) for zero-I/O hot-loop detection.
    pub stuck_io_min_age_secs: u64,
    /// Hung: minimum 10-minute average CPU (cores) for zero-I/O hot-loop detection.
    pub stuck_io_min_cores: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        const GIB: u64 = 1 << 30;
        Self {
            runaway_min_age_secs: 2 * 3600,
            runaway_min_cores: 0.5,
            runaway_critical_cores: 1.0,
            memory_warn_bytes: 4 * GIB,
            memory_critical_bytes: 8 * GIB,
            growth_warn_bytes: GIB as i64,
            watcher_max_age_secs: 6 * 3600,
            swarm_count: 10,
            gpu_heavy_pct: 30.0,
            handle_warn: 10_000,
            handle_critical: 25_000,
            handle_growth_warn: 1_500,
            thread_warn: 500,
            thread_critical: 1_500,
            thread_growth_warn: 100,
            hung_window_secs: 10,
            stuck_io_min_age_secs: 1_800,
            stuck_io_min_cores: 0.40,
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// Functions the rule modules provide (signatures are part of the contract; implemented in
// classify.rs and flags.rs and re-exported from lib.rs):
//
//   pub fn classify(f: &ProcFacts<'_>) -> Class;
//   pub fn process_flags(i: &FlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>);   // append, never clear
//   pub fn group_flags(g: &GroupFlagInput<'_>, t: &Thresholds, out: &mut Vec<Flag>); // append, never clear
// ---------------------------------------------------------------------------------------------------
